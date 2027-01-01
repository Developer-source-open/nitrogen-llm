use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::{self};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::{CoreError, FailureKind};
use crate::registry::BUILTIN_ID;
use crate::runtime::Nitrogen;
use crate::types::{ChatMessage, ChatRequest, Role, Sampling, StreamEvent};

pub struct ServerHandle {
    pub addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    join: JoinHandle<()>,
}

impl ServerHandle {
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), self.join).await;
    }
}

struct ServerState {
    nitrogen: Arc<Nitrogen>,
    /// When a server key is set (NITROGEN_SERVER_KEY or `<app-data>/server.key`), /v1 routes
    /// require `Authorization: Bearer <key>`.
    api_key: Option<String>,
}

// The key file lets a GUI-launched app protect the endpoint without env vars. It must hold one
// visible-ASCII key of 16–256 characters; anything else is ignored so a short key cannot protect
// a tunneled endpoint.
fn server_key_from_file(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let key = text.trim();
    if key.len() < 16 || key.len() > 256 || !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return None;
    }
    Some(key.to_string())
}

// NITROGEN_SERVER_KEY wins over the app-data `server.key` file. The key is never logged.
fn resolve_server_key(nitrogen: &Nitrogen) -> Option<String> {
    let from_env = std::env::var("NITROGEN_SERVER_KEY")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    from_env.or_else(|| server_key_from_file(&nitrogen.store().root().join("server.key")))
}

pub async fn bind(addr: SocketAddr, nitrogen: Arc<Nitrogen>) -> Result<ServerHandle, CoreError> {
    if !addr.ip().is_loopback() {
        return Err(CoreError::InvalidInput("the local endpoint must bind to 127.0.0.1".to_string()));
    }
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| CoreError::Local(format!("cannot listen on {addr}: {e}")))?;
    let addr = listener.local_addr().map_err(|e| CoreError::Local(format!("cannot read socket address: {e}")))?;
    let api_key = resolve_server_key(&nitrogen);
    let state = Arc::new(ServerState { nitrogen, api_key });
    let app = Router::new()
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(chat_completions))
        // No app-side request size cap: large histories go straight to the provider.
        .layer(DefaultBodyLimit::disable())
        .with_state(state);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let join = tokio::spawn(async move {
        let served = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        });
        if let Err(err) = served.await {
            tracing::warn!("local OpenAI endpoint stopped: {err}");
        }
    });
    Ok(ServerHandle { addr, shutdown: Some(shutdown_tx), join })
}

fn host_allowed(headers: &HeaderMap, uri: &Uri) -> bool {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| uri.host().map(str::to_string))
        .unwrap_or_default();
    let lower = host.trim().to_ascii_lowercase();
    let name = if lower.starts_with('[') {
        lower.split(']').next().map(|s| format!("{s}]")).unwrap_or_default()
    } else {
        lower.split(':').next().unwrap_or("").to_string()
    };
    matches!(name.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

fn authorized(headers: &HeaderMap, expected: &Option<String>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    let header = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .trim();
    let Some(token) = header.strip_prefix("Bearer ").or_else(|| header.strip_prefix("bearer ")) else {
        return false;
    };
    let given = token.as_bytes();
    let want = expected.as_bytes();
    given.len() == want.len() && given.iter().zip(want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

// A loopback Host header is required only when no API key is set. With NITROGEN_SERVER_KEY
// set, a tunnel or reverse proxy can forward its public Host header and auth still applies.
fn host_gate(headers: &HeaderMap, uri: &Uri, api_key: &Option<String>) -> Result<(), Response> {
    if api_key.is_none() && !host_allowed(headers, uri) {
        Err(forbidden_host())
    } else {
        Ok(())
    }
}

fn unauthorized() -> Response {
    error_response(
        StatusCode::UNAUTHORIZED,
        "Unauthorized: send Authorization: Bearer <NITROGEN_SERVER_KEY>.",
        FailureKind::Auth,
    )
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

fn error_response(status: StatusCode, message: impl Into<String>, kind: FailureKind) -> Response {
    let kind_str = format!("{kind:?}").to_ascii_lowercase();
    (
        status,
        Json(json!({
            "error": {
                "message": message.into(),
                "type": kind_str,
                "code": kind_str,
                "param": null,
            }
        })),
    )
        .into_response()
}

fn forbidden_host() -> Response {
    error_response(
        StatusCode::FORBIDDEN,
        "This endpoint only accepts requests addressed to 127.0.0.1 or localhost.",
        FailureKind::Auth,
    )
}

async fn list_models(State(state): State<Arc<ServerState>>, headers: HeaderMap, uri: Uri) -> Response {
    if let Err(response) = host_gate(&headers, &uri, &state.api_key) {
        return response;
    }
    if !authorized(&headers, &state.api_key) {
        return unauthorized();
    }
    // The gateway asks pool hosts for `/v1/models?local=1`. Skip the cloud catalog for that
    // request, so a pool host that also uses Nitrogen Cloud cannot recurse back through the
    // gateway's own pool catalog fetch.
    let local_only = uri
        .query()
        .map(|query| query.split('&').any(|pair| pair == "local=1"))
        .unwrap_or(false);
    let catalog = if local_only {
        None
    } else {
        Some(state.nitrogen.catalog().await)
    };
    let local_models = state.nitrogen.local_models().await;
    let mut data = vec![json!({
        "id": "nitrogen-auto",
        "object": "model",
        "created": 0,
        "owned_by": "nitrogen",
        "description": "Try Nitrogen Cloud in order: Hugging Face models, the free Hugging Face Spaces quota, imported providers, then shared self-imported models."
    })];
    let mut seen = std::collections::HashSet::new();
    if let Some(catalog) = catalog {
        for model in catalog.models {
            if seen.insert(model.id.clone()) {
                data.push(json!({
                    "id": model.id,
                    "object": "model",
                    "created": 0,
                    "owned_by": model.provider,
                    "context_length": model.context_length,
                }));
            }
        }
    }
    data.push(json!({
        "id": "local",
        "object": "model",
        "created": 0,
        "owned_by": "nitrogen",
        "description": "Run the built-in SmolLM2 fallback in-process with candle."
    }));
    for entry in local_models {
        if entry.id == BUILTIN_ID {
            continue;
        }
        // Advertise the readable name: pool hosts match imported files across apps by name.
        data.push(json!({
            "id": format!("local:{}", entry.name),
            "object": "model",
            "created": 0,
            "owned_by": "nitrogen",
            "description": entry.name,
        }));
    }
    Json(json!({ "object": "list", "data": data })).into_response()
}

#[derive(Debug, Deserialize)]
struct ChatBody {
    #[serde(default)]
    model: Option<String>,
    messages: Vec<Value>,
    #[serde(default)]
    stream: Option<bool>,
    #[serde(default)]
    temperature: Option<f32>,
    #[serde(default)]
    top_p: Option<f32>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    max_completion_tokens: Option<u32>,
}

fn parse_messages(values: &[Value]) -> Result<Vec<ChatMessage>, String> {
    let mut messages = Vec::new();
    for (index, value) in values.iter().enumerate() {
        let role_raw = value
            .get("role")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("messages[{index}] has no role"))?;
        if role_raw.eq_ignore_ascii_case("tool") {
            return Err(format!("messages[{index}].role “tool” is not supported; use system, user or assistant"));
        }
        let role = Role::parse(role_raw)
            .ok_or_else(|| format!("messages[{index}].role “{role_raw}” is not supported; use system, user or assistant"))?;
        let content = match value.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| {
                    if part.get("type").and_then(Value::as_str).unwrap_or("text") == "text" {
                        part.get("text").and_then(Value::as_str).map(str::to_string)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(""),
            Some(Value::Null) | None => String::new(),
            _ => return Err(format!("messages[{index}].content must be a string or an array of text parts")),
        };
        messages.push(ChatMessage::new(role, content));
    }
    Ok(messages)
}

fn chunk_json(id: &str, created: i64, model: &str, delta: Value, finish_reason: Option<&str>) -> String {
    json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }]
    })
    .to_string()
}

async fn chat_completions(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<ChatBody>,
) -> Response {
    if let Err(response) = host_gate(&headers, &uri, &state.api_key) {
        return response;
    }
    if !authorized(&headers, &state.api_key) {
        return unauthorized();
    }
    let messages = match parse_messages(&body.messages) {
        Ok(messages) => messages,
        Err(message) => return error_response(StatusCode::BAD_REQUEST, message, FailureKind::InvalidInput),
    };
    let requested_model = body.model.unwrap_or_else(|| "nitrogen-auto".to_string());
    let target = match state.nitrogen.resolve_requested_model(&requested_model).await {
        Ok(target) => target,
        Err(err) => {
            return error_response(
                StatusCode::NOT_FOUND,
                err.to_string(),
                if matches!(err, CoreError::ModelUnavailable(_)) { FailureKind::ModelNotFound } else { err.kind() },
            )
        }
    };
    let sampling = Sampling {
        temperature: body.temperature.unwrap_or(0.7),
        top_p: body.top_p.unwrap_or(0.9),
        max_tokens: body.max_completion_tokens.or(body.max_tokens).unwrap_or(0),
    }
    .clamped();
    let request = ChatRequest { messages, sampling, tools: Vec::new() };
    let stream = body.stream.unwrap_or(false);
    let id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
    let created = now_unix();
    let nitrogen = state.nitrogen.clone();
    let cancel = CancellationToken::new();
    let cancel_task = cancel.clone();
    let (tx, mut rx) = mpsc::channel::<StreamEvent>(64);
    let target_for_task = target.clone();
    let task = tokio::spawn(async move {
        nitrogen.stream_chat(&target_for_task, request, tx, cancel_task).await
    });

    if !stream {
        let mut text = String::new();
        let mut served_model = requested_model.clone();
        let mut finish_reason = "stop".to_string();
        let mut usage: Option<Value> = None;
        let mut prompt_tokens: Option<u32> = None;
        let mut completion_tokens: Option<u32> = None;
        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Delta { text: delta } => text.push_str(&delta),
                StreamEvent::Done { model, finish_reason: finish, usage: done_usage, output_tokens_est, .. } => {
                    if !model.is_empty() {
                        served_model = model;
                    }
                    if let Some(finish) = finish {
                        finish_reason = finish;
                    }
                    let tokens_out = done_usage.and_then(|u| u.completion_tokens).unwrap_or(output_tokens_est);
                    prompt_tokens = done_usage.and_then(|u| u.prompt_tokens);
                    completion_tokens = Some(tokens_out);
                    usage = Some(json!({
                        "prompt_tokens": prompt_tokens,
                        "completion_tokens": tokens_out,
                        "total_tokens": prompt_tokens.map(|p| p.saturating_add(tokens_out)),
                    }));
                }
                StreamEvent::Meta { .. }
                | StreamEvent::Queue { .. }
                | StreamEvent::Status { .. }
                | StreamEvent::ToolCalls { .. }
                | StreamEvent::Tool { .. } => {}
            }
        }
        match task.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let status = match err.kind {
                    FailureKind::InvalidInput => StatusCode::BAD_REQUEST,
                    FailureKind::Cancelled => StatusCode::REQUEST_TIMEOUT,
                    _ => StatusCode::BAD_GATEWAY,
                };
                return error_response(status, err.message, err.kind);
            }
            Err(join_err) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("local request task failed: {join_err}"),
                    FailureKind::ProviderError,
                )
            }
        }
        let payload = json!({
            "id": id,
            "object": "chat.completion",
            "created": created,
            "model": served_model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": text },
                "finish_reason": finish_reason,
            }],
            "usage": usage.unwrap_or_else(|| json!({ "prompt_tokens": prompt_tokens, "completion_tokens": completion_tokens, "total_tokens": Value::Null })),
        });
        let _ = cancel;
        return Json(payload).into_response();
    }

    let (sse_tx, sse_rx) = mpsc::channel::<Result<Event, Infallible>>(64);
    let sse_cancel = cancel.clone();
    tokio::spawn(async move {
        let mut role_sent = false;
        let mut served_model = requested_model.clone();
        let mut done_sent = false;
        let send_chunk = |tx: &mpsc::Sender<Result<Event, Infallible>>, data: String| {
            let tx = tx.clone();
            async move { tx.send(Ok(Event::default().data(data))).await.is_ok() }
        };
        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Meta { model, .. } => {
                    if !model.is_empty() {
                        served_model = model;
                    }
                }
                StreamEvent::Delta { text } => {
                    if !role_sent {
                        role_sent = true;
                        let first = chunk_json(&id, created, &served_model, json!({"role": "assistant", "content": ""}), None);
                        if !send_chunk(&sse_tx, first).await {
                            sse_cancel.cancel();
                            break;
                        }
                    }
                    let chunk = chunk_json(&id, created, &served_model, json!({"content": text}), None);
                    if !send_chunk(&sse_tx, chunk).await {
                        sse_cancel.cancel();
                        break;
                    }
                }
                StreamEvent::Done { model, finish_reason, usage, .. } => {
                    if !model.is_empty() {
                        served_model = model;
                    }
                    if !role_sent {
                        let first = chunk_json(&id, created, &served_model, json!({"role": "assistant", "content": ""}), None);
                        let _ = send_chunk(&sse_tx, first).await;
                    }
                    let finish = finish_reason.unwrap_or_else(|| "stop".to_string());
                    let chunk = chunk_json(&id, created, &served_model, json!({}), Some(&finish));
                    let _ = send_chunk(&sse_tx, chunk).await;
                    if let Some(u) = usage {
                        let tokens_out = u.completion_tokens.unwrap_or(0);
                        let usage_chunk = json!({
                            "id": id,
                            "object": "chat.completion.chunk",
                            "created": created,
                            "model": served_model,
                            "choices": [],
                            "usage": {
                                "prompt_tokens": u.prompt_tokens,
                                "completion_tokens": tokens_out,
                                "total_tokens": u.total_tokens.or_else(|| u.prompt_tokens.map(|p| p.saturating_add(tokens_out))),
                            }
                        })
                        .to_string();
                        let _ = send_chunk(&sse_tx, usage_chunk).await;
                    }
                    let _ = send_chunk(&sse_tx, "[DONE]".to_string()).await;
                    done_sent = true;
                }
                StreamEvent::Queue { .. }
                | StreamEvent::Status { .. }
                | StreamEvent::ToolCalls { .. }
                | StreamEvent::Tool { .. } => {}
            }
        }
        match task.await {
            Ok(Ok(())) => {
                if !done_sent {
                    let chunk = chunk_json(&id, created, &served_model, json!({}), Some("stop"));
                    let _ = send_chunk(&sse_tx, chunk).await;
                    let _ = send_chunk(&sse_tx, "[DONE]".to_string()).await;
                }
            }
            Ok(Err(err)) => {
                let payload = json!({
                    "error": {
                        "message": err.message,
                        "type": format!("{:?}", err.kind).to_ascii_lowercase(),
                        "code": format!("{:?}", err.kind).to_ascii_lowercase(),
                    }
                })
                .to_string();
                let _ = send_chunk(&sse_tx, payload).await;
                let _ = send_chunk(&sse_tx, "[DONE]".to_string()).await;
            }
            Err(join_err) => {
                let payload = json!({"error": {"message": format!("local request task failed: {join_err}"), "type": "provider_error"}}).to_string();
                let _ = send_chunk(&sse_tx, payload).await;
                let _ = send_chunk(&sse_tx, "[DONE]".to_string()).await;
            }
        }
    });

    let stream = stream::unfold(sse_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("nitrogen"))
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(value: Option<&str>) -> HeaderMap {
        let mut map = HeaderMap::new();
        if let Some(value) = value {
            map.insert(header::AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn external_host_is_allowed_only_when_a_key_is_set() {
        let uri: Uri = "/v1/models".parse().unwrap();
        let mut remote = HeaderMap::new();
        remote.insert(header::HOST, HeaderValue::from_static("pool.example.com"));
        assert!(host_gate(&remote, &uri, &None).is_err());
        assert!(host_gate(&remote, &uri, &Some("secret-key".to_string())).is_ok());
        let mut local = HeaderMap::new();
        local.insert(header::HOST, HeaderValue::from_static("127.0.0.1:11435"));
        assert!(host_gate(&local, &uri, &None).is_ok());
    }

    #[test]
    fn server_key_file_accepts_only_a_long_enough_visible_ascii_key() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(server_key_from_file(&dir.path().join("missing.key")), None);
        let path = dir.path().join("server.key");
        std::fs::write(&path, "  pool-secret-0123456789abcdef \n").unwrap();
        assert_eq!(server_key_from_file(&path).as_deref(), Some("pool-secret-0123456789abcdef"));
        std::fs::write(&path, "short-secret-15").unwrap();
        assert_eq!(server_key_from_file(&path), None);
        std::fs::write(&path, "   \n").unwrap();
        assert_eq!(server_key_from_file(&path), None);
        std::fs::write(&path, "has space key 0123456789").unwrap();
        assert_eq!(server_key_from_file(&path), None);
        std::fs::write(&path, "k".repeat(257)).unwrap();
        assert_eq!(server_key_from_file(&path), None);
        std::fs::write(&path, "k".repeat(16)).unwrap();
        assert_eq!(server_key_from_file(&path), Some("k".repeat(16)));
        std::fs::write(&path, "k".repeat(256)).unwrap();
        assert_eq!(server_key_from_file(&path), Some("k".repeat(256)));
    }

    #[test]
    fn server_key_is_optional_and_checked_in_constant_time() {
        assert!(authorized(&headers(None), &None));
        assert!(authorized(&headers(None), &Some("secret-key".to_string())) == false);
        assert!(authorized(&headers(Some("Bearer secret-key")), &Some("secret-key".to_string())));
        assert!(!authorized(&headers(Some("Bearer wrong-key")), &Some("secret-key".to_string())));
        assert!(!authorized(&headers(Some("secret-key")), &Some("secret-key".to_string())));
    }
}
