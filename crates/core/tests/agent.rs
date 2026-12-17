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
use nitrogen_core::providers::{KiloProvider, Provider};
use nitrogen_core::types::{
    ChatMessage, ChatRequest, ModelInfo, Role, Sampling, Skill, StreamEvent, Target, ToolCall, Usage,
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
    calls: AtomicUsize,
}

impl ScriptedProvider {
    fn new(steps: Vec<Step>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
            requests: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        })
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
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
    let tool_messages = second.messages.iter().filter(|m| m.role == Role::Tool).count();
    assert_eq!(tool_messages, 20);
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
    let provider = Arc::new(KiloProvider::with_base_url(http_client().unwrap(), format!("http://{addr}/v1")));
    let nitrogen = Nitrogen::with_providers(data.path().to_path_buf(), vec![provider]).unwrap();
    let options = AgentOptions { workspace: Some(workspace.path().to_path_buf()), ..Default::default() };
    let (tx, rx) = mpsc::channel(64);
    nitrogen
        .stream_agent(
            &Target::Cloud { provider: "kilo".into(), model: "test-model".into() },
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

