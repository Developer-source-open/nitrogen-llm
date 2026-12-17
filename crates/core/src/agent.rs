use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::composio::{tool_is_read_only, ComposioClient};
use crate::error::{CoreError, FailureKind};
use crate::providers::Provider;
use crate::types::{
    AgentMode, AgentRole, ChatError, ChatMessage, ChatRequest, Role, RouteFailure, Skill, StreamEvent, Target, ToolCall,
    ToolSpec, Usage,
};

pub struct AgentOptions {
    pub workspace: Option<PathBuf>,
    /// Individual uses one agent; Workforce lets the same model use role subagents.
    pub mode: AgentMode,
    pub roles: Vec<AgentRole>,
    pub allow_writes: bool,
    /// When false, Composio tools that may change external data are refused.
    pub allow_external_actions: bool,
    /// Nitrogen's own app-data folder; workspace tools must never read or write inside it.
    pub denied_root: Option<PathBuf>,
    pub skills: Vec<Skill>,
    pub composio: Option<Arc<ComposioClient>>,
    pub composio_toolkits: Vec<String>,
}

impl Default for AgentOptions {
    fn default() -> Self {
        Self {
            workspace: None,
            mode: AgentMode::Individual,
            roles: Vec::new(),
            allow_writes: false,
            allow_external_actions: false,
            denied_root: None,
            skills: Vec::new(),
            composio: None,
            composio_toolkits: Vec::new(),
        }
    }
}

fn cancelled_error(attempts: Vec<RouteFailure>) -> ChatError {
    ChatError { kind: FailureKind::Cancelled, message: "Generation cancelled.".into(), attempts, can_run_local: false }
}

fn invalid_error(message: impl Into<String>) -> ChatError {
    ChatError { kind: FailureKind::InvalidInput, message: message.into(), attempts: Vec::new(), can_run_local: false }
}

async fn emit(tx: &mpsc::Sender<StreamEvent>, cancel: &CancellationToken, event: StreamEvent) -> Result<(), ChatError> {
    if cancel.is_cancelled() {
        return Err(cancelled_error(Vec::new()));
    }
    tx.send(event).await.map_err(|_| cancelled_error(Vec::new()))
}

// ---------------------------------------------------------------- tool definitions

fn local_tools() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "list_files".into(),
            description: "List files and folders inside the agent workspace. Paths are relative to the workspace root; use \".\" or omit path for the root.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative folder path inside the workspace." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "read_file".into(),
            description: "Read a UTF-8 text file inside the agent workspace. Returns the whole file, or the line range selected by start_line and end_line (1-based).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative file path inside the workspace." },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "write_file".into(),
            description: "Create or overwrite a UTF-8 text file inside the agent workspace. Only works when the user enabled Allow file writes. Parent folders must already exist.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative file path inside the workspace." },
                    "content": { "type": "string", "description": "Full file contents to write." }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        },
    ]
}

fn composio_tools() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "composio_search_tools".into(),
            description: "Search Composio integration tools (for example Gmail, GitHub, Slack or Notion) in the toolkits the user enabled. Returns slugs, descriptions, toolkits, input schemas and whether each tool is read-only. Call this before composio_execute_tool.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What you want to do, e.g. \"send an email\" or \"list open issues\"." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "composio_execute_tool".into(),
            description: "Run one Composio tool using the user's connected account. tool_slug must come from composio_search_tools. arguments is the JSON object matching that tool's input schema. Only call tools from enabled toolkits. Tools that can change external data are refused unless the user enabled Allow external actions in Agent settings; ask the user first if a tool is refused.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tool_slug": { "type": "string", "description": "Composio tool slug, e.g. GMAIL_SEND_EMAIL." },
                    "arguments": { "type": "object", "description": "Arguments for the tool.", "additionalProperties": true }
                },
                "required": ["tool_slug", "arguments"],
                "additionalProperties": false
            }),
        },
    ]
}

// ---------------------------------------------------------------- local workspace tools

fn relative_path(raw: &str) -> Result<PathBuf, String> {
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err("Path must be relative to the workspace.".into());
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => return Err("Path cannot leave the workspace.".into()),
        }
    }
    Ok(clean)
}

fn is_denied(path: &Path, denied: Option<&Path>) -> bool {
    denied.map(|root| path.starts_with(root)).unwrap_or(false)
}

fn resolve_existing(root: &Path, raw: &str, denied: Option<&Path>) -> Result<PathBuf, String> {
    let clean = relative_path(raw)?;
    let candidate = root.join(&clean);
    let canonical = std::fs::canonicalize(&candidate).map_err(|_| "Path not found in the workspace.".to_string())?;
    if !canonical.starts_with(root) {
        return Err("Path resolves outside the workspace, so it was refused.".into());
    }
    if is_denied(&canonical, denied) {
        return Err("Path is inside Nitrogen's app data folder, which workspace tools cannot access.".into());
    }
    Ok(canonical)
}

fn resolve_for_write(root: &Path, raw: &str, denied: Option<&Path>) -> Result<(PathBuf, String), String> {
    let clean = relative_path(raw)?;
    if clean.as_os_str().is_empty() {
        return Err("Write needs a file path inside the workspace.".into());
    }
    let label = clean.to_string_lossy().replace('\\', "/");
    let candidate = root.join(&clean);
    match std::fs::symlink_metadata(&candidate) {
        Ok(_) => {
            // canonicalize also rejects dangling symlinks, which could otherwise point outside the workspace.
            let canonical = std::fs::canonicalize(&candidate)
                .map_err(|_| "Path is a broken symlink or cannot be resolved; refusing to write.".to_string())?;
            if !canonical.starts_with(root) {
                return Err("Path resolves outside the workspace, so it was refused.".into());
            }
            if is_denied(&canonical, denied) {
                return Err("Path is inside Nitrogen's app data folder, which workspace tools cannot access.".into());
            }
            if !canonical.is_file() {
                return Err("Write target is not a file.".into());
            }
            return Ok((canonical, label));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("Cannot inspect that path.".into()),
    }
    let parent = candidate.parent().ok_or_else(|| "Write target has no parent folder.".to_string())?;
    let parent = std::fs::canonicalize(parent).map_err(|_| "Parent folder does not exist in the workspace.".to_string())?;
    if !parent.starts_with(root) {
        return Err("Path resolves outside the workspace, so it was refused.".into());
    }
    if is_denied(&parent, denied) {
        return Err("Path is inside Nitrogen's app data folder, which workspace tools cannot access.".into());
    }
    let name = clean.file_name().ok_or_else(|| "Write needs a file name.".to_string())?;
    Ok((parent.join(name), label))
}

fn list_dir(root: &Path, args: &Value, denied: Option<&Path>) -> Result<(String, String), String> {
    let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let dir = if rel.trim().is_empty() || rel.trim() == "." {
        root.to_path_buf()
    } else {
        resolve_existing(root, rel, denied)?
    };
    if !dir.is_dir() {
        return Err("That path is not a folder.".into());
    }
    let mut entries: Vec<(bool, String, u64)> = Vec::new();
    let read = std::fs::read_dir(&dir).map_err(|e| format!("Could not list folder: {e}"))?;
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        entries.push((is_dir, name, size));
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    let lines: Vec<String> = entries
        .iter()
        .map(|(is_dir, name, size)| if *is_dir { format!("{name}/") } else { format!("{name} ({size} bytes)") })
        .collect();
    let shown = entries.len();
    let body = if lines.is_empty() { "(empty folder)".to_string() } else { lines.join("\n") };
    Ok((body, format!("Listed {shown} entries in {rel}")))
}

fn read_file(root: &Path, args: &Value, denied: Option<&Path>) -> Result<(String, String), String> {
    let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
    if rel.trim().is_empty() {
        return Err("read_file needs a path.".into());
    }
    let path = resolve_existing(root, rel, denied)?;
    let meta = std::fs::metadata(&path).map_err(|_| "Could not read that file.".to_string())?;
    if !meta.is_file() {
        return Err("That path is not a file.".into());
    }
    let text = std::fs::read_to_string(&path).map_err(|_| "File is not UTF-8 text or could not be read.".to_string())?;
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total == 0 {
        return Ok((String::new(), format!("Read empty file {rel}")));
    }
    let start = args.get("start_line").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
    if start > total {
        return Err(format!("start_line {start} is past the end of the file ({total} lines)."));
    }
    let requested_end = args.get("end_line").and_then(Value::as_u64).map(|v| v as usize);
    let end = match requested_end {
        Some(end) => end.max(start).min(total),
        None => total,
    };
    let body = lines[start - 1..end].join("\n");
    let header = format!("[lines {start}-{end} of {total}]\n");
    Ok((format!("{header}{body}"), format!("Read lines {start}-{end} of {total} from {rel}")))
}

fn write_file(root: &Path, args: &Value, allow_writes: bool, denied: Option<&Path>) -> Result<(String, String), String> {
    if !allow_writes {
        return Err("File writes are disabled. Ask the user to turn on Allow file writes in Agent settings.".into());
    }
    let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
    let content = args.get("content").and_then(Value::as_str).ok_or_else(|| "write_file needs string content.".to_string())?;
    if rel.trim().is_empty() {
        return Err("write_file needs a path.".into());
    }
    let (path, label) = resolve_for_write(root, rel, denied)?;
    std::fs::write(&path, content.as_bytes()).map_err(|e| format!("Could not write file: {e}"))?;
    let n = content.len();
    Ok((format!("Wrote {n} bytes to {label}."), format!("Wrote {n} bytes to {label}")))
}

// ---------------------------------------------------------------- tool dispatch

struct ToolContext<'a> {
    workspace: Option<&'a Path>,
    allow_writes: bool,
    denied_root: Option<&'a Path>,
    options: &'a AgentOptions,
}

async fn execute_tool(
    name: &str,
    arguments: &str,
    ctx: &ToolContext<'_>,
    cancel: &CancellationToken,
) -> (bool, String, String) {
    let args = if arguments.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str::<Value>(arguments) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return (false, "Error: tool arguments must be a JSON object.".into(), "Invalid arguments".into()),
            Err(err) => return (false, format!("Error: tool arguments were not valid JSON: {err}"), "Invalid arguments".into()),
        }
    };
    let result: Result<(bool, String, String), String> = match name {
        "list_files" => match ctx.workspace {
            Some(root) => list_dir(root, &args, ctx.denied_root).map(|(body, summary)| (true, body, summary)),
            None => Err("No workspace is configured. Ask the user to set one in Agent settings.".into()),
        },
        "read_file" => match ctx.workspace {
            Some(root) => read_file(root, &args, ctx.denied_root).map(|(body, summary)| (true, body, summary)),
            None => Err("No workspace is configured. Ask the user to set one in Agent settings.".into()),
        },
        "write_file" => match ctx.workspace {
            Some(root) => write_file(root, &args, ctx.allow_writes, ctx.denied_root).map(|(body, summary)| (true, body, summary)),
            None => Err("No workspace is configured. Ask the user to set one in Agent settings.".into()),
        },
        "composio_search_tools" => match &ctx.options.composio {
            Some(client) if !ctx.options.composio_toolkits.is_empty() => {
                let query = args.get("query").and_then(Value::as_str).unwrap_or("");
                let search = client.search_tools(query, &ctx.options.composio_toolkits);
                let outcome = tokio::select! {
                    _ = cancel.cancelled() => Err("Cancelled.".to_string()),
                    result = search => result.map_err(|err| format!("Composio search failed: {err}")),
                };
                match outcome {
                    Ok(tools) => {
                        let count = tools.len();
                        let rows: Vec<Value> = tools
                            .into_iter()
                            .map(|tool| {
                                json!({
                                    "tool_slug": tool.slug,
                                    "name": tool.name,
                                    "toolkit": tool.toolkit,
                                    "toolkit_name": tool.toolkit_name,
                                    "description": tool.description,
                                    "parameters": tool.parameters,
                                    "read_only": tool_is_read_only(&tool.slug),
                                })
                            })
                            .collect();
                        let body = if rows.is_empty() {
                            format!(
                                "No tools matched in the enabled toolkits ({}). Ask the user to enable the right toolkit in Integrations or try another query.",
                                ctx.options.composio_toolkits.join(", ")
                            )
                        } else {
                            serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string())
                        };
                        Ok((true, body, format!("Found {count} Composio tools")))
                    }
                    Err(message) => Err(message),
                }
            }
            _ => Err("Composio integrations are not configured. Ask the user to add a Composio API key in Integrations.".into()),
        },
        "composio_execute_tool" => match &ctx.options.composio {
            Some(client) => {
                let tool_slug = args.get("tool_slug").and_then(Value::as_str).unwrap_or("");
                if !ctx.options.allow_external_actions && !tool_is_read_only(tool_slug) {
                    Err(format!(
                        "Tool “{tool_slug}” can change external data. Ask the user to turn on Allow external actions in Agent settings before running it."
                    ))
                } else {
                    let tool_args = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    let call = client.execute_tool(tool_slug, tool_args, &ctx.options.composio_toolkits);
                    let outcome = tokio::select! {
                        _ = cancel.cancelled() => Err("Cancelled.".to_string()),
                        result = call => result.map_err(|err| format!("Composio tool call failed: {err}")),
                    };
                    match outcome {
                        Ok(outcome) => {
                            let summary = if outcome.ok {
                                format!("Ran {tool_slug}")
                            } else {
                                format!("{tool_slug} failed: {}", outcome.content)
                            };
                            Ok((outcome.ok, outcome.content, summary))
                        }
                        Err(message) => Err(message),
                    }
                }
            }
            None => Err("Composio integrations are not configured. Ask the user to add a Composio API key in Integrations.".into()),
        },
        other => Err(format!("Unknown tool “{other}”.")),
    };
    match result {
        Ok((ok, body, summary)) => (ok, body, summary),
        Err(message) => (false, format!("Error: {message}"), message),
    }
}

// ---------------------------------------------------------------- system prompt and specs

fn base_system_prompt(options: &AgentOptions, has_workspace: bool, identity: &str) -> String {
    let mut prompt = format!(
        "{identity}\n\
         The language model runs on a cloud provider. Tools run either on the user's computer inside the configured workspace folder, or through the user's own connected Composio integrations.\n\n\
         How to work:\n\
         - Use tools when they help answer or act. Never invent file contents, search results or integration results. If a tool returns an error, explain it plainly or try a safe alternative.\n\
         - Self-awareness and progress: You are aware of your own loop and progress. Before each tool call, know what result you expect. After each result, check whether it answered the question, what is done and what remains. Do not repeat the same call with the same arguments unless something changed. If a tool fails twice, change your approach or explain the blocker. You decide when to stop; there is no fixed round limit. Stop calling tools and answer when you have enough. If you cannot make progress, stop and explain why.\n\
         - Workspace tools only reach files inside the workspace, using relative paths. Never try to escape the workspace. Nitrogen's own app data folder is always blocked.\n\
         - File writes only work when the user enabled them in Agent settings. If writing is needed and disabled, say what you would change and ask the user to enable it.\n\
         - For integrations: call composio_search_tools first, then composio_execute_tool with the matching slug and arguments from the returned schema. Only tools from toolkits the user enabled are available. By default only read-only tools are allowed; tools that change external data need the user to enable Allow external actions in Agent settings. Before sending, deleting or changing something external, state what you will do unless the user already asked for that action.\n\
         - Do not claim an action happened unless the tool result confirms it.\n\
         - Finish with a direct answer in the user's language, and state what you checked or changed.\n"
    );
    if !has_workspace {
        prompt.push_str("\nNo workspace folder is configured, so local file tools are not available.\n");
    }
    let composio_ready = options.composio.is_some() && !options.composio_toolkits.is_empty();
    if composio_ready {
        prompt.push_str(&format!(
            "\nEnabled Composio toolkits: {}. External actions are {}.\n",
            options.composio_toolkits.join(", "),
            if options.allow_external_actions { "allowed by the user" } else { "off: only read-only tools are allowed" }
        ));
    } else {
        prompt.push_str("\nNo Composio integrations are enabled.\n");
    }
    if !options.skills.is_empty() {
        prompt.push_str("\n## Enabled skills\n\nThe user enabled these instruction sets. Apply a skill when its description matches the task.\n");
        for skill in &options.skills {
            prompt.push_str(&format!(
                "\n### Skill: {}\n{}\n\n{}\n",
                skill.name,
                if skill.description.is_empty() { "" } else { &skill.description },
                skill.instructions.trim()
            ));
        }
    }
    prompt
}

fn workforce_lead_section(roles: &[AgentRole]) -> String {
    let mut section = String::from(
        "\n## Workforce mode\n\nYou are the lead agent. Every role uses the same selected cloud model as you. You can delegate focused tasks to role subagents with the delegate_task tool.\n",
    );
    if roles.is_empty() {
        section.push_str("No workforce roles are configured, so you have no subagents.\n");
        return section;
    }
    section.push_str("\nAvailable roles:\n");
    for role in roles {
        section.push_str(&format!(
            "- `{}` — {}: {}\n",
            role.id,
            role.name,
            if role.description.trim().is_empty() { "No description" } else { role.description.trim() }
        ));
    }
    section.push_str(
        "\nHow to delegate:\n\
         - Delegate when a role's focus helps: research, building, reviewing, or a custom role. Do not delegate trivial steps you can answer directly.\n\
         - Each subagent starts fresh and sees only the task you give it, not this chat. Put the goal, relevant files or facts, constraints, and what to report in the task.\n\
         - Subagents report back to you, the lead model, through the delegate_task tool result. Subagents cannot talk to the user and cannot delegate to other roles. If a subagent asks you a question in its report, answer it by delegating again with the missing decision or by doing that step yourself.\n\
         - You stay responsible for the final answer. Check important reports against the actual work when you can, then answer the user.\n",
    );
    section
}

fn build_system_prompt(options: &AgentOptions, has_workspace: bool) -> String {
    let mut prompt = base_system_prompt(options, has_workspace, "You are Nitrogen Agent, an AI agent inside the Nitrogen app.");
    if options.mode == AgentMode::Workforce {
        prompt.push_str(&workforce_lead_section(&options.roles));
    }
    prompt
}

fn build_worker_prompt(options: &AgentOptions, has_workspace: bool, role: &AgentRole) -> String {
    let mut prompt = base_system_prompt(
        options,
        has_workspace,
        "You are a Nitrogen Agent worker, a subagent inside the Nitrogen app's Workforce mode.",
    );
    prompt.push_str(&format!(
        "\n## Workforce role: {}\n\nYou are a Workforce subagent. Every role uses the same selected cloud model. You report to the lead model, which assigned your task and reads your final reply. Do not address the user directly.\n\nRole focus: {}\n\nRole instructions:\n{}\n\nHow to work with the lead model:\n- Complete the assigned task with your own tools. You cannot delegate to other roles.\n- You can call ask_lead to ask the lead model a question or request a decision during the task. Every role uses the same selected cloud model, and ask_lead returns the lead model's answer to you. Use it when you are blocked or need a decision, not for routine narration.\n- If you need something at the end, include a clear question for the lead model in your final report.\n- End with a concise report for the lead model: what you found or changed, evidence (paths and tool results), what you checked, and any blockers or questions.\n",
        role.name,
        if role.description.trim().is_empty() { "Follow the role instructions." } else { role.description.trim() },
        role.instructions.trim()
    ));
    prompt
}

fn delegate_tool(roles: &[AgentRole]) -> ToolSpec {
    let mut description = String::from(
        "Delegate a focused task to a Workforce role subagent. Every role uses the same selected cloud model. The subagent starts fresh, can use the workspace and integration tools allowed in Agent settings, cannot delegate to other roles, and reports its result back to you (the lead model). Roles:\n",
    );
    for role in roles {
        description.push_str(&format!(
            "- {} ({}): {}\n",
            role.id,
            role.name,
            if role.description.trim().is_empty() { "No description" } else { role.description.trim() }
        ));
    }
    let role_ids: Vec<String> = roles.iter().map(|role| role.id.clone()).collect();
    ToolSpec {
        name: "delegate_task".into(),
        description,
        parameters: json!({
            "type": "object",
            "properties": {
                "role": {
                    "type": "string",
                    "description": "Role id from the available roles list.",
                    "enum": role_ids
                },
                "task": {
                    "type": "string",
                    "description": "Complete task for the subagent. Include the goal, relevant context, constraints and what to report back."
                }
            },
            "required": ["role", "task"],
            "additionalProperties": false
        }),
    }
}

fn ask_lead_tool() -> ToolSpec {
    ToolSpec {
        name: "ask_lead".into(),
        description: "Ask the lead model a question or request a decision during your task. Every role uses the same selected cloud model; ask_lead sends one question to the lead model without tools and returns its answer to you. Use it when a missing decision or context blocks you. Do not use it for routine narration.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "question": { "type": "string", "description": "Clear, specific question for the lead model, with the context it needs to answer." }
            },
            "required": ["question"],
            "additionalProperties": false
        }),
    }
}

fn available_tools(workspace: bool, options: &AgentOptions, allow_delegate: bool) -> Vec<ToolSpec> {
    let mut tools = Vec::new();
    if workspace {
        tools.extend(local_tools().into_iter().filter(|tool| tool.name != "write_file" || options.allow_writes));
    }
    if options.composio.is_some() && !options.composio_toolkits.is_empty() {
        tools.extend(composio_tools());
    }
    if allow_delegate && options.mode == AgentMode::Workforce && !options.roles.is_empty() {
        tools.push(delegate_tool(&options.roles));
    }
    tools
}

// ---------------------------------------------------------------- model call and loop

struct ModelTurn {
    text: String,
    calls: Vec<ToolCall>,
    provider_id: String,
    provider_name: String,
    model: String,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    output_tokens_est: u32,
}

async fn call_provider(
    provider: Arc<dyn Provider>,
    model: &str,
    request: ChatRequest,
    cancel: CancellationToken,
) -> Result<ModelTurn, CoreError> {
    let (tx, mut rx) = mpsc::channel::<StreamEvent>(64);
    let model_for_task = model.to_string();
    let handle = tokio::spawn(async move { provider.chat(&model_for_task, &request, tx, cancel).await });
    let mut turn = ModelTurn {
        text: String::new(),
        calls: Vec::new(),
        provider_id: String::new(),
        provider_name: String::new(),
        model: model.to_string(),
        finish_reason: None,
        usage: None,
        output_tokens_est: 0,
    };
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Delta { text } => turn.text.push_str(&text),
            StreamEvent::ToolCalls { calls } => turn.calls = calls,
            StreamEvent::Done { provider, provider_name, model, finish_reason, usage, output_tokens_est } => {
                if !provider.is_empty() {
                    turn.provider_id = provider;
                }
                if !provider_name.is_empty() {
                    turn.provider_name = provider_name;
                }
                if !model.trim().is_empty() {
                    turn.model = model;
                }
                turn.finish_reason = finish_reason;
                turn.usage = usage;
                turn.output_tokens_est = turn.output_tokens_est.saturating_add(output_tokens_est);
            }
            StreamEvent::Meta { .. }
            | StreamEvent::Queue { .. }
            | StreamEvent::Status { .. }
            | StreamEvent::Tool { .. } => {}
        }
    }
    match handle.await {
        Ok(Ok(())) => Ok(turn),
        Ok(Err(err)) => Err(err),
        Err(join) => Err(CoreError::Provider { provider: "agent".into(), message: format!("model task failed: {join}") }),
    }
}

#[derive(Default)]
struct UsageTotals {
    prompt: Option<u32>,
    completion: Option<u32>,
    total: Option<u32>,
    estimated: u32,
}

impl UsageTotals {
    fn add(&mut self, turn: &ModelTurn) {
        self.estimated = self.estimated.saturating_add(turn.output_tokens_est);
        if let Some(usage) = turn.usage {
            fn add_opt(slot: &mut Option<u32>, value: Option<u32>) {
                if let Some(value) = value {
                    *slot = Some(slot.unwrap_or(0).saturating_add(value));
                }
            }
            add_opt(&mut self.prompt, usage.prompt_tokens);
            add_opt(&mut self.completion, usage.completion_tokens);
            add_opt(&mut self.total, usage.total_tokens);
        }
    }

    fn snapshot(&self) -> Option<Usage> {
        if self.prompt.is_none() && self.completion.is_none() && self.total.is_none() {
            None
        } else {
            Some(Usage { prompt_tokens: self.prompt, completion_tokens: self.completion, total_tokens: self.total })
        }
    }
}

fn provider_failure(err: CoreError, provider: &dyn Provider, model: &str) -> RouteFailure {
    err.failure(provider.id(), provider.name(), Some(model))
}

pub async fn run_agent(
    providers: &[Arc<dyn Provider>],
    target: &Target,
    request: ChatRequest,
    options: AgentOptions,
    tx: mpsc::Sender<StreamEvent>,
    cancel: CancellationToken,
) -> Result<(), ChatError> {
    if matches!(target, Target::Local { .. }) {
        return Err(invalid_error(
            "Agent mode needs a cloud model. Pick Auto route or a cloud model, or turn Agent off to chat with a local model. No local model was loaded or downloaded.",
        ));
    }
    let has_user = request.messages.iter().any(|m| m.role == Role::User && !m.content.trim().is_empty());
    if !has_user {
        return Err(invalid_error("Write a message before sending."));
    }
    let workspace = match options.workspace.as_deref() {
        Some(path) if !path.as_os_str().is_empty() => {
            let canonical = std::fs::canonicalize(path)
                .map_err(|_| invalid_error("The agent workspace is not a readable folder. Set it again in Agent settings."))?;
            if !canonical.is_dir() {
                return Err(invalid_error("The agent workspace must be a folder. Set it in Agent settings."));
            }
            Some(canonical)
        }
        _ => None,
    };
    if options.workspace.is_some() && workspace.is_none() {
        return Err(invalid_error("The agent workspace path is empty. Set a folder in Agent settings."));
    }
    let denied_root = match options.denied_root.as_deref() {
        Some(path) if !path.as_os_str().is_empty() => {
            Some(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
        }
        _ => None,
    };
    if let (Some(ws), Some(denied)) = (&workspace, &denied_root) {
        if ws.starts_with(denied) {
            return Err(invalid_error(
                "The agent workspace cannot be inside Nitrogen's app data folder. Choose another folder in Agent settings.",
            ));
        }
    }

    let lead_delegate = options.mode == AgentMode::Workforce && !options.roles.is_empty();
    let tools = available_tools(workspace.is_some(), &options, lead_delegate);
    let system_prompt = build_system_prompt(&options, workspace.is_some());
    let mut messages = Vec::with_capacity(request.messages.len() + 8);
    messages.push(ChatMessage::new(Role::System, system_prompt));
    messages.extend(request.messages.iter().cloned());
    let sampling = request.sampling.clamped();

    let mut route: Option<(usize, String)> = match target {
        Target::Cloud { provider, model } => {
            if model.trim().is_empty() {
                return Err(invalid_error("No cloud model is selected."));
            }
            let Some(index) = providers.iter().position(|p| p.id() == provider) else {
                let names: Vec<&str> = providers.iter().map(|p| p.id()).collect();
                return Err(invalid_error(format!(
                    "Unknown provider “{provider}”. Available providers: {}.",
                    names.join(", ")
                )));
            };
            Some((index, model.clone()))
        }
        Target::Auto => None,
        Target::Local { .. } => unreachable!(),
    };
    let mut meta_sent = false;
    let mut last_tool: Option<(String, String)> = None;
    let mut totals = UsageTotals::default();
    let ctx = ToolContext {
        workspace: workspace.as_deref(),
        allow_writes: options.allow_writes,
        denied_root: denied_root.as_deref(),
        options: &options,
    };

    loop {
        if cancel.is_cancelled() {
            return Err(cancelled_error(Vec::new()));
        }
        let round_request = ChatRequest {
            messages: messages.clone(),
            sampling: sampling.clone(),
            tools: tools.clone(),
        };
        let turn = if let Some((index, model)) = route.clone() {
            let provider = providers[index].clone();
            if !meta_sent {
                let _ = emit(
                    &tx,
                    &cancel,
                    StreamEvent::Meta {
                        provider: provider.id().to_string(),
                        provider_name: provider.name().to_string(),
                        model: model.clone(),
                    },
                )
                .await?;
                meta_sent = true;
            }
            match call_provider(provider.clone(), &model, round_request, cancel.clone()).await {
                Ok(turn) => turn,
                Err(err) if cancel.is_cancelled() || matches!(err, CoreError::Cancelled) => {
                    return Err(cancelled_error(vec![err.failure(provider.id(), provider.name(), Some(&model))]));
                }
                Err(err) => {
                    let failure = provider_failure(err, provider.as_ref(), &model);
                    return Err(ChatError {
                        kind: failure.kind,
                        message: failure.message.clone(),
                        attempts: vec![failure],
                        can_run_local: false,
                    });
                }
            }
        } else {
            let mut attempts: Vec<RouteFailure> = Vec::new();
            let mut selected: Option<(usize, String, ModelTurn)> = None;
            for (index, provider) in providers.iter().enumerate() {
                if cancel.is_cancelled() {
                    return Err(cancelled_error(attempts));
                }
                let model = provider.default_model().to_string();
                let _ = emit(
                    &tx,
                    &cancel,
                    StreamEvent::Meta {
                        provider: provider.id().to_string(),
                        provider_name: provider.name().to_string(),
                        model: model.clone(),
                    },
                )
                .await?;
                match call_provider(provider.clone(), &model, round_request.clone(), cancel.clone()).await {
                    Ok(turn) => {
                        meta_sent = true;
                        selected = Some((index, model, turn));
                        break;
                    }
                    Err(err) if cancel.is_cancelled() || matches!(err, CoreError::Cancelled) => {
                        attempts.push(err.failure(provider.id(), provider.name(), Some(&model)));
                        return Err(cancelled_error(attempts));
                    }
                    Err(err) => {
                        tracing::warn!(provider = provider.id(), error = %err, "agent auto route attempt failed; trying next provider");
                        attempts.push(err.failure(provider.id(), provider.name(), Some(&model)));
                    }
                }
            }
            let Some((index, model, turn)) = selected else {
                let summary = attempts
                    .iter()
                    .map(|a| format!("{}: {}", a.provider_name, a.message))
                    .collect::<Vec<_>>()
                    .join(" | ");
                let kind = if attempts.iter().any(|a| matches!(a.kind, FailureKind::Busy | FailureKind::RateLimited)) {
                    FailureKind::Busy
                } else {
                    attempts.last().map(|a| a.kind).unwrap_or(FailureKind::ProviderError)
                };
                return Err(ChatError {
                    kind,
                    message: format!("All {} free cloud routes failed. {summary}", attempts.len()),
                    attempts,
                    can_run_local: false,
                });
            };
            route = Some((index, model));
            turn
        };

        totals.add(&turn);
        let provider = &providers[route.as_ref().map(|(index, _)| *index).unwrap_or(0)];
        let served_provider_id = if turn.provider_id.is_empty() { provider.id().to_string() } else { turn.provider_id.clone() };
        let served_provider_name =
            if turn.provider_name.is_empty() { provider.name().to_string() } else { turn.provider_name.clone() };
        let served_model = if turn.model.trim().is_empty() {
            route.as_ref().map(|(_, m)| m.clone()).unwrap_or_default()
        } else {
            turn.model.clone()
        };

        let calls = turn.calls;
        if !calls.is_empty() {
            messages.push(ChatMessage::with_tool_calls(turn.text.clone(), calls.clone()));
            for call in &calls {
                if cancel.is_cancelled() {
                    return Err(cancelled_error(Vec::new()));
                }
                let _ = emit(
                    &tx,
                    &cancel,
                    StreamEvent::Status {
                        stage: "tool".into(),
                        message: format!("Running {}", call.name),
                        progress: None,
                    },
                )
                .await?;
                let repeated = last_tool
                    .as_ref()
                    .map(|(name, arguments)| name == &call.name && arguments == &call.arguments)
                    .unwrap_or(false);
                last_tool = Some((call.name.clone(), call.arguments.clone()));
                let is_delegate = call.name == "delegate_task" && lead_delegate;
                let (ok, body, summary) = if is_delegate {
                    let (provider_index, model) = route
                        .clone()
                        .expect("the agent route is selected before a delegated tool can run");
                    delegate_task(
                        &providers[provider_index],
                        &model,
                        call,
                        &options,
                        workspace.as_deref(),
                        denied_root.as_deref(),
                        &sampling,
                        &tx,
                        &cancel,
                        &mut totals,
                    )
                    .await?
                } else {
                    execute_tool(&call.name, &call.arguments, &ctx, &cancel).await
                };
                if !is_delegate {
                    let _ = emit(
                        &tx,
                        &cancel,
                        StreamEvent::Tool {
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                            output: summary,
                            ok,
                        },
                    )
                    .await?;
                }
                let body = self_check_note(body, repeated);
                messages.push(ChatMessage::tool_result(call.id.clone(), body));
            }
            continue;
        }

        let finish_reason = turn.finish_reason.clone();
        let final_text = turn.text;
        if !final_text.is_empty() {
            let _ = emit(&tx, &cancel, StreamEvent::Delta { text: final_text }).await?;
        }
        let _ = emit(
            &tx,
            &cancel,
            StreamEvent::Done {
                provider: served_provider_id,
                provider_name: served_provider_name,
                model: served_model,
                finish_reason,
                usage: totals.snapshot(),
                output_tokens_est: totals.estimated,
            },
        )
        .await?;
        return Ok(());
    }
}

fn parse_tool_args(arguments: &str) -> Result<Value, String> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(_) => Err("tool arguments must be a JSON object.".into()),
        Err(err) => Err(format!("tool arguments were not valid JSON: {err}")),
    }
}

fn find_role<'a>(roles: &'a [AgentRole], raw: &str) -> Option<&'a AgentRole> {
    let wanted = raw.trim();
    roles
        .iter()
        .find(|role| role.id.eq_ignore_ascii_case(wanted) || role.name.eq_ignore_ascii_case(wanted))
}

fn self_check_note(body: String, repeated: bool) -> String {
    if repeated {
        format!(
            "{body}\n\nSelf-check: this is the same tool call with the same arguments as the previous step. If it did not add new information, change your approach or answer with what you already have."
        )
    } else {
        body
    }
}

async fn call_checked(
    provider: &Arc<dyn Provider>,
    model: &str,
    request: ChatRequest,
    cancel: &CancellationToken,
) -> Result<ModelTurn, ChatError> {
    match call_provider(provider.clone(), model, request, cancel.clone()).await {
        Ok(turn) => Ok(turn),
        Err(err) if cancel.is_cancelled() || matches!(err, CoreError::Cancelled) => {
            Err(cancelled_error(vec![err.failure(provider.id(), provider.name(), Some(model))]))
        }
        Err(err) => {
            let failure = provider_failure(err, provider.as_ref(), model);
            Err(ChatError {
                kind: failure.kind,
                message: failure.message.clone(),
                attempts: vec![failure],
                can_run_local: false,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn ask_lead(
    provider: &Arc<dyn Provider>,
    model: &str,
    role: &AgentRole,
    task: &str,
    call: &ToolCall,
    sampling: &crate::types::Sampling,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    totals: &mut UsageTotals,
) -> Result<(bool, String, String), ChatError> {
    let args = match parse_tool_args(&call.arguments) {
        Ok(value) => value,
        Err(message) => return Ok((false, format!("Error: {message}"), message)),
    };
    let question = args.get("question").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if question.is_empty() {
        let message = "ask_lead needs a non-empty question for the lead model.".to_string();
        return Ok((false, format!("Error: {message}"), message));
    }
    emit(
        tx,
        cancel,
        StreamEvent::Status {
            stage: "tool".into(),
            message: format!("{} asks the lead model", role.name),
            progress: None,
        },
    )
    .await?;
    let system = format!(
        "You are the lead model in Nitrogen Workforce mode. A subagent in the {} role ({}) is working on this task:\n{task}\n\nAnswer the subagent's question directly and briefly. You have no tools in this reply; if you need a tool result, say what the subagent should check. Every role uses the same selected cloud model. Do not address the user.",
        role.name, role.id
    );
    let request = ChatRequest {
        messages: vec![ChatMessage::new(Role::System, system), ChatMessage::new(Role::User, question)],
        sampling: sampling.clone(),
        tools: Vec::new(),
    };
    let turn = call_checked(provider, model, request, cancel).await?;
    totals.add(&turn);
    let answer = turn.text;
    let summary = format!("Lead model answered ({} characters).", answer.chars().count());
    let body = if answer.trim().is_empty() {
        "The lead model returned an empty answer. Continue with the information you have or report the blocker.".to_string()
    } else {
        format!("Lead model answer:\n{answer}")
    };
    Ok((true, body, summary))
}

#[allow(clippy::too_many_arguments)]
async fn delegate_task(
    provider: &Arc<dyn Provider>,
    model: &str,
    call: &ToolCall,
    options: &AgentOptions,
    workspace: Option<&Path>,
    denied_root: Option<&Path>,
    sampling: &crate::types::Sampling,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    totals: &mut UsageTotals,
) -> Result<(bool, String, String), ChatError> {
    let tool_event = |ok: bool, output: String| StreamEvent::Tool {
        name: "delegate_task".to_string(),
        arguments: call.arguments.clone(),
        output,
        ok,
    };
    let args = match parse_tool_args(&call.arguments) {
        Ok(value) => value,
        Err(message) => {
            emit(tx, cancel, tool_event(false, message.clone())).await?;
            return Ok((false, format!("Error: {message}"), message));
        }
    };
    let role_raw = args.get("role").and_then(Value::as_str).unwrap_or("");
    let task = args.get("task").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let Some(role) = find_role(&options.roles, role_raw) else {
        let available = options
            .roles
            .iter()
            .map(|role| format!("{} ({})", role.id, role.name))
            .collect::<Vec<_>>()
            .join(", ");
        let message = format!("Unknown workforce role “{}”. Available roles: {available}.", role_raw.trim());
        emit(tx, cancel, tool_event(false, message.clone())).await?;
        return Ok((false, format!("Error: {message}"), message));
    };
    if task.is_empty() {
        let message = "delegate_task needs a non-empty task for the role.".to_string();
        emit(tx, cancel, tool_event(false, message.clone())).await?;
        return Ok((false, format!("Error: {message}"), message));
    }
    emit(
        tx,
        cancel,
        StreamEvent::Status {
            stage: "tool".into(),
            message: format!("Delegating to {} ({})", role.name, role.id),
            progress: None,
        },
    )
    .await?;
    let mut worker_events: Vec<StreamEvent> = Vec::new();
    let result = run_worker(
        provider,
        model,
        role,
        &task,
        options,
        workspace,
        denied_root,
        sampling,
        tx,
        cancel,
        &mut worker_events,
        totals,
    )
    .await;
    match result {
        Ok(report) => {
            let summary = format!("{} returned a report ({} characters).", role.name, report.chars().count());
            emit(tx, cancel, tool_event(true, summary.clone())).await?;
            for event in worker_events {
                emit(tx, cancel, event).await?;
            }
            let body = if report.trim().is_empty() {
                format!("Role {} finished without a report. Ask it again or do the work yourself.", role.name)
            } else {
                format!("Report from role {} ({}):\n{report}", role.name, role.id)
            };
            Ok((true, body, summary))
        }
        Err(err) => {
            if err.kind == FailureKind::Cancelled {
                return Err(err);
            }
            let summary = format!("{} failed: {}", role.name, err.message);
            let _ = emit(tx, cancel, tool_event(false, summary.clone())).await;
            for event in worker_events {
                let _ = emit(tx, cancel, event).await;
            }
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_worker(
    provider: &Arc<dyn Provider>,
    model: &str,
    role: &AgentRole,
    task: &str,
    options: &AgentOptions,
    workspace: Option<&Path>,
    denied_root: Option<&Path>,
    sampling: &crate::types::Sampling,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    pending_events: &mut Vec<StreamEvent>,
    totals: &mut UsageTotals,
) -> Result<String, ChatError> {
    let mut worker_tools = available_tools(workspace.is_some(), options, false);
    worker_tools.push(ask_lead_tool());
    let ctx = ToolContext {
        workspace,
        allow_writes: options.allow_writes,
        denied_root,
        options,
    };
    let mut messages = vec![
        ChatMessage::new(Role::System, build_worker_prompt(options, workspace.is_some(), role)),
        ChatMessage::new(Role::User, task.to_string()),
    ];
    let mut last_tool: Option<(String, String)> = None;
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled_error(Vec::new()));
        }
        let round_request = ChatRequest {
            messages: messages.clone(),
            sampling: sampling.clone(),
            tools: worker_tools.clone(),
        };
        let turn = call_checked(provider, model, round_request, cancel).await?;
        totals.add(&turn);
        let calls = turn.calls;
        if !calls.is_empty() {
            messages.push(ChatMessage::with_tool_calls(turn.text.clone(), calls.clone()));
            for call in &calls {
                if cancel.is_cancelled() {
                    return Err(cancelled_error(Vec::new()));
                }
                let repeated = last_tool
                    .as_ref()
                    .map(|(name, arguments)| name == &call.name && arguments == &call.arguments)
                    .unwrap_or(false);
                last_tool = Some((call.name.clone(), call.arguments.clone()));
                emit(
                    tx,
                    cancel,
                    StreamEvent::Status {
                        stage: "tool".into(),
                        message: format!("{}: running {}", role.name, call.name),
                        progress: None,
                    },
                )
                .await?;
                let (ok, body, summary) = if call.name == "ask_lead" {
                    ask_lead(provider, model, role, task, call, sampling, tx, cancel, totals).await?
                } else {
                    execute_tool(&call.name, &call.arguments, &ctx, cancel).await
                };
                let body = self_check_note(body, repeated);
                pending_events.push(StreamEvent::Tool {
                    name: format!("{}: {}", role.name, call.name),
                    arguments: call.arguments.clone(),
                    output: summary,
                    ok,
                });
                messages.push(ChatMessage::tool_result(call.id.clone(), body));
            }
            continue;
        }
        return Ok(turn.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_workspace() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        (dir, root)
    }

    #[test]
    fn relative_paths_reject_traversal_and_absolute_paths() {
        assert!(relative_path("../outside.txt").is_err());
        assert!(relative_path("/etc/passwd").is_err());
        assert!(relative_path("a/../../b").is_err());
        assert_eq!(relative_path("src/main.rs").unwrap(), PathBuf::from("src").join("main.rs"));
        assert_eq!(relative_path("./notes.txt").unwrap(), PathBuf::from("notes.txt"));
    }

    #[test]
    fn write_is_off_by_default_and_paths_stay_inside_the_workspace() {
        let (_guard, root) = temp_workspace();
        let args = json!({"path": "note.txt", "content": "hello"});
        assert!(write_file(&root, &args, false, None).is_err());
        let (body, _) = write_file(&root, &args, true, None).unwrap();
        assert!(body.contains("5 bytes"));
        assert_eq!(std::fs::read_to_string(root.join("note.txt")).unwrap(), "hello");
        let escape = json!({"path": "../escape.txt", "content": "nope"});
        assert!(write_file(&root, &escape, true, None).is_err());
        let nested = json!({"path": "missing/sub/file.txt", "content": "nope"});
        assert!(write_file(&root, &nested, true, None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_the_workspace() {
        use std::os::unix::fs::symlink;
        let (guard, root) = temp_workspace();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        let link = root.join("link");
        symlink(outside.path(), &link).unwrap();
        assert!(resolve_existing(&root, "link/secret.txt", None).is_err());
        assert!(resolve_for_write(&root, "link/new.txt", None).is_err());
        // A dangling symlink inside the workspace must not let a write land outside it.
        let dangling = root.join("dangling.txt");
        let outside_target = outside.path().join("created.txt");
        symlink(&outside_target, &dangling).unwrap();
        assert!(write_file(&root, &json!({"path": "dangling.txt", "content": "escaped"}), true, None).is_err());
        assert!(!outside_target.exists());
        drop(guard);
    }

    #[test]
    fn read_file_pages_lines_and_lists_entries() {
        let (_guard, root) = temp_workspace();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        let (body, _) = read_file(&root, &json!({"path": "a.txt", "start_line": 2, "end_line": 3}), None).unwrap();
        assert!(body.contains("two\nthree"));
        assert!(!body.contains("four"));
        let (listing, _) = list_dir(&root, &json!({}), None).unwrap();
        assert!(listing.contains("a.txt"));
        assert!(std::fs::read_to_string(root.join("a.txt")).unwrap().contains("four"));
    }

    #[test]
    fn workspace_tools_have_no_size_line_or_entry_caps() {
        let (_guard, root) = temp_workspace();
        let content = "a".repeat(2 * 1024 * 1024 + 64 * 1024);
        write_file(&root, &json!({"path": "big.txt", "content": content}), true, None).unwrap();
        let (body, _) = read_file(&root, &json!({"path": "big.txt"}), None).unwrap();
        assert!(body.contains(content.as_str()));
        assert!(body.len() > 2 * 1024 * 1024);
        let lines = (1..=1200).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        write_file(&root, &json!({"path": "many.txt", "content": lines}), true, None).unwrap();
        let (body, _) = read_file(&root, &json!({"path": "many.txt"}), None).unwrap();
        assert!(body.contains("[lines 1-1200 of 1200]"));
        assert!(body.contains("line 1200"));
        for n in 0..250 {
            std::fs::write(root.join(format!("entry-{n}.txt")), "x").unwrap();
        }
        let (listing, _) = list_dir(&root, &json!({}), None).unwrap();
        assert!(listing.contains("entry-249.txt"));
    }

    #[test]
    fn app_data_folder_is_blocked_even_inside_a_parent_workspace() {
        let (_guard, root) = temp_workspace();
        let app_data = root.join("app-data");
        std::fs::create_dir_all(&app_data).unwrap();
        std::fs::write(app_data.join("composio.key"), "secret").unwrap();
        let denied = std::fs::canonicalize(&app_data).unwrap();
        assert!(read_file(&root, &json!({"path": "app-data/composio.key"}), Some(&denied)).is_err());
        assert!(write_file(&root, &json!({"path": "app-data/composio.key", "content": "x"}), true, Some(&denied)).is_err());
        assert!(list_dir(&root, &json!({"path": "app-data"}), Some(&denied)).is_err());
        std::fs::write(root.join("ok.txt"), "ok").unwrap();
        assert!(read_file(&root, &json!({"path": "ok.txt"}), Some(&denied)).is_ok());
    }

    #[test]
    fn system_prompt_includes_enabled_skills_only() {
        let skill = Skill {
            id: "s1".into(),
            name: "Demo".into(),
            description: "Does demo".into(),
            instructions: "Do the demo carefully.".into(),
            builtin: false,
        };
        let options = AgentOptions { skills: vec![skill], ..Default::default() };
        let prompt = build_system_prompt(&options, false);
        assert!(prompt.contains("Demo"));
        assert!(prompt.contains("Do the demo carefully."));
        assert!(prompt.contains("No workspace folder"));
        assert!(prompt.contains("Self-awareness and progress"));
        assert!(!prompt.contains("delegate_task"));
    }

    #[test]
    fn workforce_prompts_describe_roles_and_lead_reporting() {
        let options = AgentOptions {
            mode: AgentMode::Workforce,
            roles: crate::types::default_agent_roles(),
            ..Default::default()
        };
        let lead = build_system_prompt(&options, false);
        assert!(lead.contains("Workforce mode"));
        assert!(lead.contains("delegate_task"));
        assert!(lead.contains("`researcher`"));
        assert!(lead.contains("report back to you, the lead model"));
        let worker = build_worker_prompt(&options, false, &options.roles[0]);
        assert!(worker.contains("Workforce role: Researcher"));
        assert!(worker.contains("same selected cloud model"));
        assert!(worker.contains("ask_lead"));
        assert!(worker.contains("lead model"));
        assert!(worker.contains("cannot delegate to other roles"));
        assert!(worker.contains("Self-awareness and progress"));
        assert!(!available_tools(false, &options, false).iter().any(|tool| tool.name == "delegate_task"));
        assert!(available_tools(false, &options, true).iter().any(|tool| tool.name == "delegate_task"));
        let individual = AgentOptions { mode: AgentMode::Individual, roles: crate::types::default_agent_roles(), ..Default::default() };
        let prompt = build_system_prompt(&individual, false);
        assert!(!prompt.contains("Workforce mode"));
        assert!(!prompt.contains("delegate_task"));
        assert!(!available_tools(false, &individual, true).iter().any(|tool| tool.name == "delegate_task"));
    }
}
