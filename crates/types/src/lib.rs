//! Pure serializable types shared by the core engine, the Tauri shell and the WASM UI.
//! Keep this crate free of network, filesystem and inference dependencies so it compiles to wasm32.

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    RateLimited,
    Busy,
    Timeout,
    Network,
    ModelNotFound,
    Auth,
    ProviderError,
    Unsupported,
    Cancelled,
    Local,
    InvalidInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Role::System),
            "user" => Some(Role::User),
            "assistant" => Some(Role::Assistant),
            "tool" => Some(Role::Tool),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MessageMeta {
    pub provider: String,
    pub provider_name: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u32>,
    #[serde(default)]
    pub tokens_estimated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<MessageMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into(), meta: None, tool_calls: Vec::new(), tool_call_id: None }
    }

    pub fn with_tool_calls(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self { tool_calls, ..Self::new(Role::Assistant, content) }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { tool_call_id: Some(tool_call_id.into()), ..Self::new(Role::Tool, content) }
    }
}

/// JSON-schema function tool advertised to an OpenAI-compatible model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sampling {
    pub temperature: f32,
    pub top_p: f32,
    pub max_tokens: u32,
}

impl Default for Sampling {
    fn default() -> Self {
        // 0 means "no limit from Nitrogen": cloud requests omit max_tokens and the model decides.
        Self { temperature: 0.7, top_p: 0.9, max_tokens: 0 }
    }
}

impl Sampling {
    pub fn clamped(&self) -> Self {
        Self {
            temperature: if self.temperature.is_finite() { self.temperature.clamp(0.0, 2.0) } else { 0.7 },
            top_p: if self.top_p.is_finite() { self.top_p.clamp(0.05, 1.0) } else { 0.9 },
            max_tokens: if self.max_tokens == 0 { 0 } else { self.max_tokens.max(1) },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub sampling: Sampling,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
}

impl ChatRequest {
    pub fn wire_messages(&self) -> Vec<WireMessage> {
        self.messages
            .iter()
            .filter(|m| {
                !m.content.is_empty()
                    || m.role == Role::System
                    || m.role == Role::Tool
                    || !m.tool_calls.is_empty()
            })
            .map(|m| WireMessage { role: m.role, content: m.content.clone() })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireMessage {
    pub role: Role,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Auto,
    Cloud { provider: String, model: String },
    Local { model: String },
}

impl Default for Target {
    fn default() -> Self {
        Target::Auto
    }
}

impl Target {
    pub fn is_local(&self) -> bool {
        matches!(self, Target::Local { .. })
    }
}

/// Fixed provider presets mirrored in `cloud/src/cloud.mjs`. The gateway owns the base URL
/// for each preset; the app stores only the preset id and the local API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub requires_key: bool,
    pub note: &'static str,
}

/// Keep ids and order in sync with `PROVIDER_PRESETS` in `cloud/src/cloud.mjs`.
pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "openrouter",
        name: "OpenRouter",
        requires_key: true,
        note: "Routes many models, including some with a free tier.",
    },
    ProviderPreset {
        id: "groq",
        name: "Groq",
        requires_key: true,
        note: "Serves open models with a free tier and paid usage.",
    },
    ProviderPreset {
        id: "gemini",
        name: "Google Gemini",
        requires_key: true,
        note: "Google AI Studio keys use Gemini models, including a free tier.",
    },
    ProviderPreset {
        id: "together",
        name: "Together AI",
        requires_key: true,
        note: "Serves open models.",
    },
    ProviderPreset {
        id: "deepseek",
        name: "DeepSeek",
        requires_key: true,
        note: "Serves its own chat models.",
    },
    ProviderPreset {
        id: "mistral",
        name: "Mistral AI",
        requires_key: true,
        note: "Serves Mistral and other models.",
    },
    ProviderPreset {
        id: "xai",
        name: "xAI",
        requires_key: true,
        note: "Serves Grok models.",
    },
    ProviderPreset {
        id: "openai",
        name: "OpenAI",
        requires_key: true,
        note: "Serves GPT models.",
    },
    ProviderPreset {
        id: "fireworks",
        name: "Fireworks AI",
        requires_key: true,
        note: "Serves open models.",
    },
    ProviderPreset {
        id: "pollinations",
        name: "Pollinations (free)",
        requires_key: false,
        note: "Free anonymous tier: no key, one reply at a time, about 100 replies a day per IP, best effort.",
    },
];

pub fn provider_preset(id: &str) -> Option<&'static ProviderPreset> {
    let clean = id.trim().to_ascii_lowercase();
    PROVIDER_PRESETS.iter().find(|preset| preset.id == clean)
}

/// A provider imported into Nitrogen. The API key stays in the local app data folder and
/// is sent only to Nitrogen Cloud on requests for this provider's models.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedProvider {
    pub preset: String,
    pub name: String,
    #[serde(default)]
    pub api_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub provider: String,
    pub provider_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online_workers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<u32>,
    pub free: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub id: String,
    pub name: String,
    pub default_model: String,
    pub note: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub model_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub providers: Vec<ProviderStatus>,
    pub models: Vec<ModelInfo>,
    pub fetched_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudMatch {
    pub provider: String,
    pub provider_name: String,
    pub model: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Meta {
        provider: String,
        provider_name: String,
        model: String,
    },
    Queue {
        position: u32,
        eta_secs: Option<u32>,
    },
    Status {
        stage: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<f32>,
    },
    Delta {
        text: String,
    },
    /// Complete tool calls accumulated from one model response.
    ToolCalls {
        calls: Vec<ToolCall>,
    },
    /// One executed agent tool step, for live activity and the saved turn metadata.
    Tool {
        name: String,
        arguments: String,
        output: String,
        ok: bool,
    },
    Done {
        provider: String,
        provider_name: String,
        model: String,
        finish_reason: Option<String>,
        usage: Option<Usage>,
        output_tokens_est: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfModelSummary {
    pub id: String,
    pub downloads: u64,
    pub likes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_tag: Option<String>,
    pub gated: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfSearchPage {
    pub items: Vec<HfModelSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Hugging Face pipeline tags that turn text into vectors or scores (embeddings), not chat.
pub const EMBEDDING_PIPELINES: &[&str] = &["sentence-similarity", "feature-extraction", "image-feature-extraction"];

/// Hugging Face pipeline tags for encoders, classifiers, rerankers, speech and image models
/// that cannot hold a chat conversation. Keep in sync with `NON_CHAT_PIPELINE_TAGS` in
/// `cloud/src/cloud.mjs`; a cloud test checks parity.
pub const NON_CHAT_PIPELINES: &[&str] = &[
    "sentence-similarity",
    "feature-extraction",
    "image-feature-extraction",
    "text-ranking",
    "text-classification",
    "token-classification",
    "fill-mask",
    "zero-shot-classification",
    "question-answering",
    "table-question-answering",
    "translation",
    "summarization",
    "text-to-speech",
    "automatic-speech-recognition",
    "audio-classification",
    "image-classification",
    "image-segmentation",
    "object-detection",
    "depth-estimation",
    "mask-generation",
    "video-classification",
    "text-to-image",
    "image-to-image",
    "unconditional-image-generation",
    "image-to-video",
    "text-to-video",
    "visual-question-answering",
    "text-to-3d",
    "image-to-3d",
];

pub fn is_non_chat_pipeline(pipeline_tag: &str) -> bool {
    let tag = pipeline_tag.trim().to_ascii_lowercase();
    NON_CHAT_PIPELINES.iter().any(|known| *known == tag)
}

/// True for pipelines that turn text into vectors or scores (embeddings), not chat replies.
pub fn is_embedding_pipeline(pipeline_tag: &str) -> bool {
    let tag = pipeline_tag.trim().to_ascii_lowercase();
    EMBEDDING_PIPELINES.iter().any(|known| *known == tag)
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfFileInfo {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfResolution {
    pub repo_id: String,
    pub gated: bool,
    pub downloads: u64,
    pub likes: u64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_tag: Option<String>,
    /// False for embedding, classifier, speech and image repos that cannot hold a chat.
    #[serde(default = "default_true")]
    pub chat_capable: bool,
    #[serde(default)]
    pub embedding_model: bool,
    #[serde(default)]
    pub gguf_files: Vec<HfFileInfo>,
    #[serde(default)]
    pub safetensors_files: Vec<HfFileInfo>,
    pub has_tokenizer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_match: Option<CloudMatch>,
    pub can_run_local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_size_bytes: Option<u64>,
    pub local_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteFailure {
    pub provider: String,
    pub provider_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub kind: FailureKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatError {
    pub kind: FailureKind,
    pub message: String,
    pub attempts: Vec<RouteFailure>,
    pub can_run_local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

/// Individual uses one agent. Workforce lets the same selected cloud model act as a lead
/// and delegate tasks to role subagents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    #[default]
    Individual,
    Workforce,
}

/// One Workforce role. Roles only change the model's instructions; every role uses the
/// same selected model and the same tool permissions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRole {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub builtin: bool,
}

fn clean_role_line(raw: &str) -> String {
    raw.chars()
        .filter(|c| *c == '\n' || *c == '\r' || *c == '\t' || !c.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_role_instructions(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

fn clean_role_id(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in raw.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn unique_role_id(existing: &[AgentRole], base: &str) -> String {
    let base = if base.is_empty() { "custom-role".to_string() } else { base.to_string() };
    let mut id = base.clone();
    let mut suffix = 2;
    while existing.iter().any(|role| role.id.eq_ignore_ascii_case(&id)) {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

/// Build a validated custom role from user input. Names and descriptions are single-line
/// text because they appear in the lead prompt and tool schema; instructions may span lines.
pub fn build_custom_role(existing: &[AgentRole], name: &str, description: &str, instructions: &str) -> Result<AgentRole, String> {
    let name = clean_role_line(name);
    let description = clean_role_line(description);
    let instructions = clean_role_instructions(instructions);
    if name.is_empty() || instructions.is_empty() {
        return Err("A role needs a name and instructions.".to_string());
    }
    if existing.iter().any(|role| role.name.eq_ignore_ascii_case(&name)) {
        return Err(format!("A role named “{name}” already exists. Choose another name."));
    }
    let slug = clean_role_id(&name);
    let base = if slug.is_empty() { "custom-role".to_string() } else { format!("custom-{slug}") };
    let id = unique_role_id(existing, &base);
    Ok(AgentRole { id, name, description, instructions, builtin: false })
}

/// Starter roles available in Workforce mode. Built-in roles cannot be deleted.
pub fn default_agent_roles() -> Vec<AgentRole> {
    vec![
        AgentRole {
            id: "researcher".into(),
            name: "Researcher".into(),
            description: "Finds facts in the workspace and connected apps and reports evidence.".into(),
            instructions: "You are the Researcher role. Inspect the workspace files and enabled integrations to gather the facts the task needs. Read relevant files fully before you conclude. Do not edit files unless the task explicitly asks you to. Return a clear report with findings, exact file paths or tool results that support them, uncertainties, and open questions for the lead model.".into(),
            builtin: true,
        },
        AgentRole {
            id: "builder".into(),
            name: "Builder".into(),
            description: "Changes code, documents or workspace files and checks the result.".into(),
            instructions: "You are the Builder role. Carry out the assigned change inside the workspace. Read before you edit, make focused changes, and check the result with the tools you have. Respect file-write and external-action settings. Return what you changed, which files you touched, what you checked, and anything left undone. State any question for the lead model clearly.".into(),
            builtin: true,
        },
        AgentRole {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            description: "Checks work for bugs, security problems and missing requirements.".into(),
            instructions: "You are the Reviewer role. Inspect the assigned work and the surrounding files. Look for correctness, security, data-loss and requirement gaps first. Do not change files unless the task explicitly asks for fixes. Report each finding with its location, risk and a concrete fix. Say what you checked and what you could not check, and list any question for the lead model.".into(),
            builtin: true,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemePref,
    pub target: Target,
    pub sampling: Sampling,
    pub endpoint_enabled: bool,
    pub endpoint_port: u16,
    pub last_chat_id: Option<String>,
    /// Agent mode is always on. Cloud models use local workspace tools, skills and Composio integrations;
    /// local targets run plain chat because the local engine has no tools.
    pub agent_enabled: bool,
    /// Individual uses one agent; Workforce lets the same cloud model use role subagents.
    pub agent_mode: AgentMode,
    /// Built-in and custom roles available to the lead agent in Workforce mode.
    pub workforce_roles: Vec<AgentRole>,
    pub agent_workspace: Option<String>,
    /// File writes are off until the user explicitly enables them; reads stay inside the workspace.
    pub agent_allow_writes: bool,
    /// When false, Composio tools that can change external data are refused.
    pub agent_allow_external_actions: bool,
    pub enabled_skills: Vec<String>,
    pub composio_enabled: bool,
    pub composio_toolkits: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            target: Target::Auto,
            sampling: Sampling::default(),
            endpoint_enabled: false,
            endpoint_port: 11435,
            last_chat_id: None,
            agent_enabled: true,
            agent_mode: AgentMode::Individual,
            workforce_roles: default_agent_roles(),
            agent_workspace: None,
            agent_allow_writes: false,
            agent_allow_external_actions: false,
            enabled_skills: Vec::new(),
            composio_enabled: false,
            composio_toolkits: Vec::new(),
        }
    }
}

impl Settings {
    pub fn sanitized(&self) -> Self {
        let mut next = self.clone();
        next.sampling = self.sampling.clamped();
        // Nitrogen never applies an app-side output token cap; ignore any saved limit.
        next.sampling.max_tokens = 0;
        if next.endpoint_port < 1024 {
            next.endpoint_port = 11435;
        }
        // Agent mode is always on; local targets run plain chat without tools.
        next.agent_enabled = true;
        // Old saved targets can name a provider that no longer exists; fall back to Auto.
        if let Target::Cloud { provider, .. } = &next.target {
            if provider != "nitrogen-cloud" {
                next.target = Target::Auto;
            }
        }
        next.agent_workspace = next
            .agent_workspace
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty());
        let clean_list = |items: Vec<String>| {
            let mut out = Vec::new();
            for item in items {
                let item = item.trim().to_string();
                if !item.is_empty() && !out.contains(&item) {
                    out.push(item);
                }
            }
            out
        };
        next.enabled_skills = clean_list(next.enabled_skills);
        next.composio_toolkits = clean_list(next.composio_toolkits);
        // Built-in roles always stay available; keep clean, valid custom roles after them.
        let mut roles = default_agent_roles();
        let builtin_ids: Vec<String> = roles.iter().map(|role| role.id.to_lowercase()).collect();
        for role in next.workforce_roles.iter() {
            if role.builtin {
                continue;
            }
            let name = clean_role_line(&role.name);
            let instructions = clean_role_instructions(&role.instructions);
            if name.is_empty() || instructions.is_empty() {
                continue;
            }
            if roles.iter().any(|existing| existing.name.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let raw_id = clean_role_id(&role.id);
            if builtin_ids.iter().any(|id| id == &raw_id) {
                continue;
            }
            let base = if raw_id.is_empty() {
                let slug = clean_role_id(&name);
                if slug.is_empty() { "custom-role".to_string() } else { format!("custom-{slug}") }
            } else {
                raw_id
            };
            let id = unique_role_id(&roles, &base);
            roles.push(AgentRole {
                id,
                name,
                description: clean_role_line(&role.description),
                instructions,
                builtin: false,
            });
        }
        next.workforce_roles = roles;
        next
    }
}

/// A SKILL.md-compatible instruction set stored in the app data folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    #[serde(default)]
    pub builtin: bool,
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn title_from_prompt(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "New session".to_string();
    }
    let mut title: String = collapsed.chars().take(60).collect();
    if collapsed.chars().count() > 60 {
        title = title.trim_end().to_string();
        title.push('…');
    }
    title
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<ChatMessage>,
}

impl Chat {
    pub fn new(title: impl Into<String>) -> Self {
        let now = now_iso();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.into(),
            created_at: now.clone(),
            updated_at: now,
            messages: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_sanitizer_keeps_builtin_roles_and_valid_custom_roles() {
        let mut settings = Settings::default();
        assert_eq!(settings.agent_mode, AgentMode::Individual);
        assert_eq!(settings.workforce_roles.len(), 3);
        settings.agent_mode = AgentMode::Workforce;
        settings.workforce_roles = vec![
            AgentRole {
                id: "custom-auditor".into(),
                name: "  Auditor  ".into(),
                description: "  Checks access rules.  ".into(),
                instructions: "  Verify every permission boundary.  ".into(),
                builtin: false,
            },
            AgentRole {
                id: "researcher".into(),
                name: "Fake builtin".into(),
                description: String::new(),
                instructions: "Override attempt".into(),
                builtin: false,
            },
            AgentRole {
                id: "custom-empty".into(),
                name: "Empty".into(),
                description: String::new(),
                instructions: "   ".into(),
                builtin: false,
            },
        ];
        let clean = settings.sanitized();
        assert_eq!(clean.agent_mode, AgentMode::Workforce);
        assert_eq!(clean.workforce_roles.len(), 4);
        assert_eq!(clean.workforce_roles[0].id, "researcher");
        assert_eq!(clean.workforce_roles[0].name, "Researcher");
        assert_eq!(clean.workforce_roles[3].id, "custom-auditor");
        assert_eq!(clean.workforce_roles[3].name, "Auditor");
        assert_eq!(clean.workforce_roles[3].description, "Checks access rules.");
        assert_eq!(clean.workforce_roles[3].instructions, "Verify every permission boundary.");
    }

    #[test]
    fn custom_role_builder_cleans_control_characters_and_keeps_unique_ids() {
        let existing = default_agent_roles();
        let role = build_custom_role(&existing, "  Security\nAuditor  ", "Checks\taccess\u{0007} rules", "Line one\r\nLine two\u{0007}").unwrap();
        assert_eq!(role.id, "custom-security-auditor");
        assert_eq!(role.name, "Security Auditor");
        assert_eq!(role.description, "Checks access rules");
        assert_eq!(role.instructions, "Line one\nLine two");
        assert!(build_custom_role(&existing, "researcher", "", "Check things").is_err());
        assert!(build_custom_role(&existing, "Empty", "", "   ").is_err());
        let mut with_custom = existing;
        with_custom.push(role);
        let second = build_custom_role(&with_custom, "Security Auditor 2", "", "Check again").unwrap();
        assert_eq!(second.id, "custom-security-auditor-2");
        let duplicate_name = build_custom_role(&with_custom, "security auditor", "", "Check again").unwrap_err();
        assert!(duplicate_name.contains("already exists"));
    }

    #[test]
    fn settings_sanitizer_clears_saved_token_limit() {
        let mut settings = Settings::default();
        settings.sampling.max_tokens = 512;
        let clean = settings.sanitized();
        assert_eq!(clean.sampling.max_tokens, 0);
    }

    #[test]
    fn agent_mode_is_always_on_even_after_loading_a_saved_off_value() {
        let mut settings = Settings::default();
        assert!(settings.agent_enabled);
        settings.agent_enabled = false;
        settings.target = Target::Local { model: "builtin".into() };
        let clean = settings.sanitized();
        assert!(clean.agent_enabled);
    }

    #[test]
    fn retired_provider_targets_fall_back_to_auto() {
        let mut settings = Settings::default();
        settings.target = Target::Cloud { provider: "kilo".into(), model: "kilo-auto/free".into() };
        assert_eq!(settings.sanitized().target, Target::Auto);
        settings.target = Target::Cloud { provider: "nitrogen-cloud".into(), model: "Qwen/Qwen3-8B".into() };
        assert_eq!(
            settings.sanitized().target,
            Target::Cloud { provider: "nitrogen-cloud".into(), model: "Qwen/Qwen3-8B".into() }
        );
    }

    #[test]
    fn non_chat_pipeline_tags_are_classified() {
        assert!(is_non_chat_pipeline("sentence-similarity"));
        assert!(is_non_chat_pipeline(" Feature-Extraction "));
        assert!(is_non_chat_pipeline("text-to-speech"));
        assert!(is_non_chat_pipeline("text-ranking"));
        assert!(!is_non_chat_pipeline("text-generation"));
        assert!(is_embedding_pipeline("sentence-similarity"));
        assert!(is_embedding_pipeline("feature-extraction"));
        assert!(!is_embedding_pipeline("text-to-speech"));
        assert!(!is_embedding_pipeline("text-ranking"));
        assert!(!is_embedding_pipeline("text-generation"));
    }
}
