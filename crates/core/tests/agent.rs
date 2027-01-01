mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use common::collect_events;
use futures::stream;
use nitrogen_core::agent::AgentOptions;
use nitrogen_core::error::CoreError;
use nitrogen_core::providers::openai_compat::http_client;
use nitrogen_core::providers::{NitrogenCloudProvider, Provider};
use nitrogen_core::types::{
    default_agent_roles, AgentMode, ChatMessage, ChatRequest, ModelInfo, Role, Sampling, Skill, StreamEvent, Target, ToolCall,
    Usage,
};
use nitrogen_core::Nitrogen;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

enum Step {
    Call { name: &'static str, args: Value },
    Calls(Vec<(&'static str, Value)>),
    Final(&'static str),
}

struct ScriptedProvider {
    steps: Mutex<VecDeque<Step>>,
    requests: Mutex<Vec<ChatRequest>>,
    models: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

impl ScriptedProvider {
    fn new(steps: Vec<Step>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
            requests: Mutex::new(Vec::new()),
            models: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        })
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn models(&self) -> Vec<String> {
        self.models.lock().unwrap().clone()
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn id(&self) -> &'static str {
        "scripted"
    }

    fn name(&self) -> &'static str {
        "Scripted Route"
    }

    fn default_model(&self) -> &'static str {
        "scripted-model"
    }

    fn note(&self) -> &'static str {
        "Test route. No network is used."
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError> {
        Ok(Vec::new())
    }

    async fn chat(
        &self,
        model: &str,
        request: &ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        _cancel: CancellationToken,
    ) -> Result<(), CoreError> {
        self.requests.lock().unwrap().push(request.clone());
        self.models.lock().unwrap().push(model.to_string());
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let step = self.steps.lock().unwrap().pop_front().ok_or_else(|| CoreError::Provider {
            provider: "Scripted Route".into(),
            message: "script ended".into(),
        })?;
        match step {
            Step::Call { name, args } => {
                tx.send(StreamEvent::ToolCalls {
                    calls: vec![ToolCall { id: format!("call-{n}"), name: name.to_string(), arguments: args.to_string() }],
                })
                .await
                .map_err(|_| CoreError::Cancelled)?;
                tx.send(StreamEvent::Done {
                    provider: self.id().to_string(),
                    provider_name: self.name().to_string(),
                    model: model.to_string(),
                    finish_reason: Some("tool_calls".to_string()),
                    usage: Some(Usage { prompt_tokens: Some(10), completion_tokens: Some(2), total_tokens: Some(12) }),
                    output_tokens_est: 2,
                })
                .await
                .map_err(|_| CoreError::Cancelled)?;
            }
            Step::Calls(items) => {
                let calls = items
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, args))| ToolCall {
                        id: format!("call-{n}-{i}"),
                        name: name.to_string(),
                        arguments: args.to_string(),
                    })
                    .collect();
                tx.send(StreamEvent::ToolCalls { calls }).await.map_err(|_| CoreError::Cancelled)?;
                tx.send(StreamEvent::Done {
                    provider: self.id().to_string(),
                    provider_name: self.name().to_string(),
                    model: model.to_string(),
                    finish_reason: Some("tool_calls".to_string()),
                    usage: Some(Usage { prompt_tokens: Some(10), completion_tokens: Some(2), total_tokens: Some(12) }),
                    output_tokens_est: 2,
                })
                .await
                .map_err(|_| CoreError::Cancelled)?;
            }
            Step::Final(text) => {
                tx.send(StreamEvent::Delta { text: text.to_string() })
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                tx.send(StreamEvent::Done {
                    provider: self.id().to_string(),
                    provider_name: self.name().to_string(),
                    model: model.to_string(),
                    finish_reason: Some("stop".to_string()),
                    usage: Some(Usage { prompt_tokens: Some(20), completion_tokens: Some(3), total_tokens: Some(23) }),
                    output_tokens_est: 3,
                })
                .await
                .map_err(|_| CoreError::Cancelled)?;
            }
        }
        Ok(())
    }
}

fn request(text: &str) -> ChatRequest {
    ChatRequest { messages: vec![ChatMessage::new(Role::User, text)], sampling: Sampling::default(), tools: Vec::new() }
}

fn cloud_target() -> Target {
    Target::Cloud { provider: "scripted".into(), model: "scripted-model".into() }
}

#[tokio::test]
async fn agent_reads_a_workspace_file_and_returns_the_final_answer() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("note.txt"), "hello from disk\n").unwrap();
    let provider = ScriptedProvider::new(vec![
        Step::Call { name: "read_file", args: json!({"path": "note.txt"}) },
        Step::Final("The note says hello."),
    ]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions {
        workspace: Some(workspace.path().to_path_buf()),
        allow_writes: false,
        skills: vec![Skill {
            id: "demo".into(),
            name: "Demo skill".into(),
            description: "Used for demo tasks.".into(),
            instructions: "Follow the demo steps.".into(),
            builtin: false,
        }],
        composio: None,
        composio_toolkits: Vec::new(),
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel(64);
    nitrogen
        .stream_agent(&cloud_target(), request("Read note.txt"), options, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;

    let tool_event = events.iter().find_map(|e| match e {
        StreamEvent::Tool { name, ok, output, .. } => Some((name.clone(), *ok, output.clone())),
        _ => None,
    });
    let (name, ok, output) = tool_event.expect("tool event");
    assert_eq!(name, "read_file");
    assert!(ok);
    assert!(output.contains("Read lines"), "unexpected tool summary: {output}");

    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "The note says hello.");

    let done = events.iter().find_map(|e| match e {
        StreamEvent::Done { usage, output_tokens_est, finish_reason, .. } => {
            Some((usage.clone(), *output_tokens_est, finish_reason.clone()))
        }
        _ => None,
    });
    let (usage, est, finish) = done.expect("done event");
    assert_eq!(usage.and_then(|u| u.completion_tokens), Some(5));
    assert_eq!(est, 5);
    assert_eq!(finish.as_deref(), Some("stop"));

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let first = &requests[0];
    assert_eq!(first.messages[0].role, Role::System);
    assert!(first.messages[0].content.contains("Demo skill"));
    assert!(first.messages[0].content.contains("Follow the demo steps."));
    let tool_names: Vec<&str> = first.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(tool_names.contains(&"list_files"));
    assert!(tool_names.contains(&"read_file"));
    assert!(!tool_names.contains(&"write_file"), "writes must not be offered when disabled");
    assert!(!tool_names.contains(&"composio_execute_tool"));

    let second = &requests[1];
    let tool_message = second.messages.iter().find(|m| m.role == Role::Tool).expect("tool result message");
    assert_eq!(tool_message.tool_call_id.as_deref(), Some("call-0"));
    assert!(tool_message.content.contains("hello from disk"));
    assert!(second.messages.iter().any(|m| m.role == Role::Assistant && !m.tool_calls.is_empty()));
    assert!(second.tools.iter().any(|t| t.name == "read_file"));
}

#[tokio::test]
async fn agent_write_tool_is_refused_until_the_user_allows_writes() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(vec![
        Step::Call { name: "write_file", args: json!({"path": "new.txt", "content": "nope"}) },
        Step::Final("I could not write the file."),
    ]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions {
        workspace: Some(workspace.path().to_path_buf()),
        allow_writes: false,
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel(64);
    nitrogen
        .stream_agent(&cloud_target(), request("Write new.txt"), options, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;
    let (ok, output) = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::Tool { ok, output, .. } => Some((*ok, output.clone())),
            _ => None,
        })
        .expect("tool event");
    assert!(!ok);
    assert!(output.to_lowercase().contains("disabled"), "unexpected output: {output}");
    assert!(!workspace.path().join("new.txt").exists());
    let requests = provider.requests();
    let tool_message = requests[1].messages.iter().find(|m| m.role == Role::Tool).expect("tool result");
    assert!(tool_message.content.contains("writes are disabled"));
}

#[tokio::test]
async fn agent_mode_rejects_local_targets_without_touching_weights() {
    let data = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(vec![Step::Final("should not run")]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let (tx, _rx) = mpsc::channel(16);
    let err = nitrogen
        .stream_agent(
            &Target::Local { model: "builtin".into() },
            request("Hello"),
            AgentOptions::default(),
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("cloud model"), "unexpected error: {}", err.message);
    assert!(!err.can_run_local);
    assert!(provider.requests().is_empty());
    let weights = data.path().join("models");
    let has_weights = std::fs::read_dir(&weights).map(|mut d| d.next().is_some()).unwrap_or(false);
    assert!(!has_weights, "agent mode must not download or create local weights");
}

#[tokio::test]
async fn agent_has_no_round_or_tool_call_cap() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let mut steps = vec![Step::Calls((0..20).map(|_| ("list_files", json!({}))).collect())];
    for _ in 0..13 {
        steps.push(Step::Call { name: "list_files", args: json!({}) });
    }
    steps.push(Step::Final("All 33 tool calls ran."));
    let provider = ScriptedProvider::new(steps);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions { workspace: Some(workspace.path().to_path_buf()), ..Default::default() };
    let (tx, rx) = mpsc::channel(128);
    nitrogen
        .stream_agent(&cloud_target(), request("Run every tool call"), options, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;
    let tool_count = events.iter().filter(|e| matches!(e, StreamEvent::Tool { .. })).count();
    assert_eq!(tool_count, 33);
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "All 33 tool calls ran.");
    assert_eq!(provider.requests().len(), 15);
    let second = &provider.requests()[1];
    let tool_messages: Vec<&ChatMessage> = second.messages.iter().filter(|m| m.role == Role::Tool).collect();
    assert_eq!(tool_messages.len(), 20);
    assert!(
        tool_messages.iter().any(|m| m.content.contains("Self-check: this is the same tool call")),
        "repeated identical calls must carry a self-check reminder"
    );
}

#[tokio::test]
async fn agent_rejects_a_workspace_inside_app_data() {
    let data = tempfile::tempdir().unwrap();
    let inside = data.path().join("chats");
    std::fs::create_dir_all(&inside).unwrap();
    let provider = ScriptedProvider::new(vec![Step::Final("should not run")]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions {
        workspace: Some(inside),
        denied_root: Some(data.path().to_path_buf()),
        ..Default::default()
    };
    let (tx, _rx) = mpsc::channel(16);
    let err = nitrogen
        .stream_agent(&cloud_target(), request("Hello"), options, tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(err.message.contains("app data"), "unexpected error: {}", err.message);
    assert!(provider.requests().is_empty());
}

#[tokio::test]
async fn workforce_lead_delegates_to_a_role_and_the_worker_reports_back() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("note.txt"), "facts from disk\n").unwrap();
    let provider = ScriptedProvider::new(vec![
        Step::Call {
            name: "delegate_task",
            args: json!({"role": "researcher", "task": "Read note.txt and report the fact."}),
        },
        Step::Call { name: "read_file", args: json!({"path": "note.txt"}) },
        Step::Final("Worker report: the note says facts from disk. Question for lead model: none."),
        Step::Final("The researcher reported: facts from disk."),
    ]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions {
        workspace: Some(workspace.path().to_path_buf()),
        mode: AgentMode::Workforce,
        roles: default_agent_roles(),
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel(64);
    nitrogen
        .stream_agent(&cloud_target(), request("Find the fact in note.txt"), options, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;

    let tool_names: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Tool { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_names,
        vec!["delegate_task".to_string(), "Researcher: read_file".to_string()],
        "the lead delegation step must come before the worker steps it caused"
    );

    let text: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "The researcher reported: facts from disk.");
    let (usage, estimated) = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Done { usage, output_tokens_est, .. } => Some((*usage, *output_tokens_est)),
            _ => None,
        })
        .expect("done event");
    assert_eq!(usage.and_then(|usage| usage.completion_tokens), Some(10));
    assert_eq!(estimated, 10);

    let requests = provider.requests();
    assert_eq!(requests.len(), 4, "lead delegate, worker tool round, worker report, lead answer");
    assert_eq!(provider.models(), vec!["scripted-model"; 4], "every role must use the selected model");

    let lead_prompt = &requests[0].messages[0].content;
    assert!(lead_prompt.contains("Workforce mode"));
    assert!(lead_prompt.contains("`researcher`"));
    assert!(lead_prompt.contains("Self-awareness and progress"));
    assert!(requests[0].tools.iter().any(|tool| tool.name == "delegate_task"));

    let worker_prompt = &requests[1].messages[0].content;
    assert!(worker_prompt.contains("Workforce role: Researcher"));
    assert!(worker_prompt.contains("same selected cloud model"));
    assert!(worker_prompt.contains("lead model"));
    assert!(worker_prompt.contains("ask_lead"));
    assert!(worker_prompt.contains("You are the Researcher role."));
    assert!(!requests[1].tools.iter().any(|tool| tool.name == "delegate_task"), "workers must not delegate");
    assert!(requests[1].tools.iter().any(|tool| tool.name == "ask_lead"));
    assert!(requests[1].tools.iter().any(|tool| tool.name == "read_file"));
    assert!(requests[1]
        .messages
        .iter()
        .any(|message| message.role == Role::User && message.content == "Read note.txt and report the fact."));

    let worker_tool_result = requests[2]
        .messages
        .iter()
        .find(|message| message.role == Role::Tool)
        .expect("worker tool result");
    assert!(worker_tool_result.content.contains("facts from disk"));

    let lead_after_report = requests[3]
        .messages
        .iter()
        .find(|message| message.role == Role::Tool)
        .expect("lead receives worker report as a tool result");
    assert!(lead_after_report.content.contains("Report from role Researcher (researcher):"));
    assert!(lead_after_report.content.contains("Worker report: the note says facts from disk."));
}

#[tokio::test]
async fn workforce_workers_can_ask_the_lead_model_and_multiple_delegations_run() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("note.txt"), "facts from disk\n").unwrap();
    let provider = ScriptedProvider::new(vec![
        Step::Calls(vec![
            ("delegate_task", json!({"role": "researcher", "task": "Find the note fact."})),
            ("delegate_task", json!({"role": "reviewer", "task": "Review the plan."})),
        ]),
        Step::Call { name: "ask_lead", args: json!({"question": "Which file should I read?"}) },
        Step::Final("Read note.txt."),
        Step::Call { name: "read_file", args: json!({"path": "note.txt"}) },
        Step::Final("Researcher report: facts from disk."),
        Step::Final("Reviewer report: no issues."),
        Step::Final("Combined: facts from disk, no issues."),
    ]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions {
        workspace: Some(workspace.path().to_path_buf()),
        mode: AgentMode::Workforce,
        roles: default_agent_roles(),
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel(64);
    nitrogen
        .stream_agent(&Target::Auto, request("Find the fact and review the plan"), options, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;

    let tool_names: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Tool { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_names,
        vec![
            "delegate_task".to_string(),
            "Researcher: ask_lead".to_string(),
            "Researcher: read_file".to_string(),
            "delegate_task".to_string(),
        ]
    );
    let ask_event = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Tool { name, ok, output, .. } if name == "Researcher: ask_lead" => Some((*ok, output.clone())),
            _ => None,
        })
        .expect("worker ask_lead step");
    assert!(ask_event.0);
    assert!(ask_event.1.contains("Lead model answered"));

    let requests = provider.requests();
    assert_eq!(requests.len(), 7, "lead, worker ask, lead answer, worker read, worker report, reviewer report, lead answer");
    assert_eq!(provider.models(), vec!["scripted-model"; 7], "Auto route and every role must use one model");

    let ask_request = &requests[2];
    assert!(ask_request.tools.is_empty(), "ask_lead must not give the lead model tools");
    assert!(ask_request.messages[0].content.contains("lead model in Nitrogen Workforce mode"));
    assert!(ask_request.messages[0].content.contains("Researcher"));
    assert!(ask_request.messages[0].content.contains("Find the note fact."));
    assert!(ask_request.messages.iter().any(|message| message.role == Role::User && message.content == "Which file should I read?"));

    let worker_after_answer = requests[3]
        .messages
        .iter()
        .find(|message| message.role == Role::Tool)
        .expect("worker receives the lead model answer");
    assert!(worker_after_answer.content.contains("Lead model answer:\nRead note.txt."));

    let reviewer_request = &requests[5];
    assert!(reviewer_request.messages[0].content.contains("Workforce role: Reviewer"));
    assert!(!reviewer_request.tools.iter().any(|tool| tool.name == "delegate_task"));
    assert!(reviewer_request.tools.iter().any(|tool| tool.name == "ask_lead"));

    let lead_final_messages: Vec<&ChatMessage> = requests[6]
        .messages
        .iter()
        .filter(|message| message.role == Role::Tool)
        .collect();
    assert_eq!(lead_final_messages.len(), 2);
    assert!(lead_final_messages.iter().any(|message| message.content.contains("Researcher report: facts from disk.")));
    assert!(lead_final_messages.iter().any(|message| message.content.contains("Reviewer report: no issues.")));
}

#[tokio::test]
async fn workforce_worker_permissions_and_invalid_delegations_are_enforced() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let app_data = workspace.path().join("app-data");
    std::fs::create_dir_all(&app_data).unwrap();
    std::fs::write(app_data.join("secret.txt"), "secret").unwrap();
    let app_data_root = std::fs::canonicalize(&app_data).unwrap();
    let provider = ScriptedProvider::new(vec![
        Step::Calls(vec![
            ("delegate_task", json!({"role": "ghost", "task": "x"})),
            ("delegate_task", json!({"role": "builder", "task": "   "})),
            ("delegate_task", json!({"role": "builder", "task": "Write new.txt and read outside."})),
        ]),
        Step::Calls(vec![
            ("write_file", json!({"path": "new.txt", "content": "nope"})),
            ("read_file", json!({"path": "../outside.txt"})),
            ("read_file", json!({"path": "app-data/secret.txt"})),
        ]),
        Step::Final("Builder report: writing is disabled and both reads were refused."),
        Step::Final("I could not write the file or read blocked paths."),
    ]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions {
        workspace: Some(workspace.path().to_path_buf()),
        denied_root: Some(app_data_root),
        mode: AgentMode::Workforce,
        roles: default_agent_roles(),
        allow_writes: false,
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel(128);
    nitrogen
        .stream_agent(&cloud_target(), request("Try restricted actions"), options, tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;

    let tool_events: Vec<(String, bool, String)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Tool { name, ok, output, .. } => Some((name.clone(), *ok, output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(tool_events.len(), 6, "three delegate calls and three worker tool calls");
    assert_eq!(tool_events[0].0, "delegate_task");
    assert!(!tool_events[0].1);
    assert!(tool_events[0].2.contains("Unknown workforce role"));
    assert_eq!(tool_events[1].0, "delegate_task");
    assert!(!tool_events[1].1);
    assert!(tool_events[1].2.contains("non-empty task"));
    assert_eq!(tool_events[2].0, "delegate_task");
    assert!(tool_events[2].1);
    assert_eq!(tool_events[3].0, "Builder: write_file");
    assert!(!tool_events[3].1);
    assert!(tool_events[3].2.to_lowercase().contains("disabled"));
    assert_eq!(tool_events[4].0, "Builder: read_file");
    assert!(!tool_events[4].1);
    assert_eq!(tool_events[5].0, "Builder: read_file");
    assert!(!tool_events[5].1);
    assert!(tool_events[5].2.contains("app data"));
    assert!(!workspace.path().join("new.txt").exists(), "worker must not write when Allow file writes is off");

    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    let builder_tools: Vec<&str> = requests[1].tools.iter().map(|tool| tool.name.as_str()).collect();
    assert!(!builder_tools.contains(&"write_file"));
    assert!(!builder_tools.contains(&"delegate_task"));
    assert!(builder_tools.contains(&"ask_lead"));
    let worker_tool_results: Vec<&ChatMessage> = requests[2]
        .messages
        .iter()
        .filter(|message| message.role == Role::Tool)
        .collect();
    assert_eq!(worker_tool_results.len(), 3);
    assert!(worker_tool_results.iter().any(|message| message.content.to_lowercase().contains("disabled")));
    assert!(worker_tool_results.iter().any(|message| message.content.contains("Path cannot leave the workspace")));
    assert!(worker_tool_results.iter().any(|message| message.content.contains("app data")));
    let lead_tool_results: Vec<&ChatMessage> = requests[3]
        .messages
        .iter()
        .filter(|message| message.role == Role::Tool)
        .collect();
    assert_eq!(lead_tool_results.len(), 3);
    assert!(lead_tool_results.iter().any(|message| message.content.contains("Unknown workforce role")));
    assert!(lead_tool_results.iter().any(|message| message.content.contains("Report from role Builder (builder):")));
}

#[tokio::test]
async fn workforce_worker_failure_emits_a_failed_delegation_step() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(vec![Step::Call {
        name: "delegate_task",
        args: json!({"role": "researcher", "task": "Find the fact."}),
    }]);
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider.clone()]).unwrap();
    let options = AgentOptions {
        workspace: Some(workspace.path().to_path_buf()),
        mode: AgentMode::Workforce,
        roles: default_agent_roles(),
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel(64);
    let err = nitrogen
        .stream_agent(&cloud_target(), request("Find the fact"), options, tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(err.message.contains("script ended"), "unexpected error: {}", err.message);
    let events = collect_events(rx).await;
    let failed_step = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Tool { name, ok, output, .. } if name == "delegate_task" => Some((*ok, output.clone())),
            _ => None,
        })
        .expect("failed delegate step must be recorded");
    assert!(!failed_step.0);
    assert!(failed_step.1.contains("Researcher failed"));
}

async fn mock_agent_chat(State(bodies): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>) -> Response {
    bodies.lock().unwrap().push(body.clone());
    let has_tool_result = body
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| messages.iter().any(|m| m.get("role").and_then(Value::as_str) == Some("tool")))
        .unwrap_or(false);
    let chunks: Vec<Result<String, std::io::Error>> = if has_tool_result {
        vec![
            Ok("data: {\"model\":\"served-http\",\"choices\":[{\"delta\":{\"content\":\"The streamed file says hello.\"}}]}\n\n".to_string()),
            Ok("data: {\"model\":\"served-http\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\ndata: [DONE]\n\n".to_string()),
        ]
    } else {
        vec![
            Ok("data: {\"model\":\"served-http\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_http\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n".to_string()),
            Ok("data: {\"model\":\"served-http\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":\\\"hello.txt\\\"}\"}}]}}]}\n\n".to_string()),
            Ok("data: {\"model\":\"served-http\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n".to_string()),
        ]
    };
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream::iter(chunks.into_iter().map(|c| c.map(axum::body::Bytes::from)))))
        .unwrap()
}

#[tokio::test]
async fn agent_loop_parses_streamed_tool_calls_over_http() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("hello.txt"), "streamed hello\n").unwrap();
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().route("/v1/chat/completions", post(mock_agent_chat)).with_state(bodies.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let provider = Arc::new(NitrogenCloudProvider::with_base_url(http_client().unwrap(), format!("http://{addr}/v1")));
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider]).unwrap();
    let options = AgentOptions { workspace: Some(workspace.path().to_path_buf()), ..Default::default() };
    let (tx, rx) = mpsc::channel(64);
    nitrogen
        .stream_agent(
            &Target::Cloud { provider: "nitrogen-cloud".into(), model: "test-model".into() },
            request("Read hello.txt"),
            options,
            tx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let events = collect_events(rx).await;
    let (name, ok, output) = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::Tool { name, ok, output, .. } => Some((name.clone(), *ok, output.clone())),
            _ => None,
        })
        .expect("tool event");
    assert_eq!(name, "read_file");
    assert!(ok);
    assert!(output.contains("Read lines"), "unexpected tool summary: {output}");
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "The streamed file says hello.");
    let captured = bodies.lock().unwrap();
    assert_eq!(captured.len(), 2);
    assert!(captured[0]["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "read_file"));
    let messages = captured[1]["messages"].as_array().unwrap();
    let tool_message = messages.iter().find(|m| m["role"] == "tool").expect("tool result message");
    assert_eq!(tool_message["tool_call_id"], "call_http");
    assert!(tool_message["content"].as_str().unwrap().contains("streamed hello"));
    let assistant = messages
        .iter()
        .find(|m| m["role"] == "assistant" && m.get("tool_calls").is_some())
        .expect("assistant tool call message");
    assert_eq!(assistant["tool_calls"][0]["id"], "call_http");
    assert_eq!(assistant["tool_calls"][0]["function"]["name"], "read_file");
}

