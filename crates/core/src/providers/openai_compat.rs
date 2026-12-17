use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::CoreError;
use crate::types::{ChatMessage, ChatRequest, Role, StreamEvent, ToolCall, Usage};

const SEND_TIMEOUT: Duration = Duration::from_secs(75);
const IDLE_TIMEOUT: Duration = Duration::from_secs(180);
const NON_STREAM_TIMEOUT: Duration = Duration::from_secs(300);
const ERROR_BODY_CHARS: usize = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueComments {
    None,
    AiHorde,
}

pub fn http_client() -> Result<Client, CoreError> {
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .user_agent(concat!("NitrogenLLM/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::limited(8))
        .build()
        .map_err(|e| CoreError::Network(format!("cannot build HTTP client: {e}")))
}

pub fn estimate_tokens(chars: usize) -> u32 {
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4) as u32
    }
}

fn wire_message(message: &ChatMessage) -> Option<Value> {
    match message.role {
        Role::Tool => Some(json!({
            "role": "tool",
            "tool_call_id": message.tool_call_id.clone().unwrap_or_default(),
            "content": message.content,
        })),
        Role::Assistant if !message.tool_calls.is_empty() => {
            let calls: Vec<Value> = message
                .tool_calls
                .iter()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": { "name": call.name, "arguments": call.arguments },
                    })
                })
                .collect();
            Some(json!({
                "role": "assistant",
                "content": if message.content.is_empty() { Value::Null } else { json!(message.content) },
                "tool_calls": calls,
            }))
        }
        _ if message.content.is_empty() && message.role != Role::System => None,
        _ => Some(json!({ "role": message.role.as_str(), "content": message.content })),
    }
}

pub fn build_body(model: &str, req: &ChatRequest, extra: Option<Value>) -> Value {
    let sampling = req.sampling.clamped();
    let messages: Vec<Value> = req.messages.iter().filter_map(wire_message).collect();
    let mut body = json!({
        "model": model,
        "messages": messages,
        "temperature": sampling.temperature,
        "top_p": sampling.top_p,
        "stream": true,
    });
    // 0 = no app-side output cap; omit max_tokens so the provider's own limit applies.
    if sampling.max_tokens > 0 {
        body["max_tokens"] = json!(sampling.max_tokens);
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect();
        body["tools"] = json!(tools);
    }
    if let Some(Value::Object(extra)) = extra {
        if let Some(obj) = body.as_object_mut() {
            for (key, value) in extra {
                obj.insert(key, value);
            }
        }
    }
    body
}

pub fn truncate_text(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn reasoning_text(obj: &Value) -> String {
    for key in ["reasoning_content", "reasoning"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    String::new()
}

fn extract_error_message(value: &Value) -> Option<String> {
    if let Some(err) = value.get("error") {
        if let Some(s) = err.as_str() {
            return Some(s.to_string());
        }
        if let Some(m) = err.get("message").and_then(Value::as_str) {
            let code = err.get("code").and_then(Value::as_str).unwrap_or("");
            return Some(if code.is_empty() { m.to_string() } else { format!("{m} ({code})") });
        }
        if !err.is_null() {
            return Some(truncate_text(&err.to_string(), 300));
        }
    }
    if value.get("success").and_then(Value::as_bool) == Some(false) {
        return Some("provider reported success=false".to_string());
    }
    for key in ["message", "detail"] {
        if let Some(m) = value.get(key).and_then(Value::as_str) {
            return Some(m.to_string());
        }
    }
    None
}

fn body_error_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = extract_error_message(&value) {
            return msg;
        }
    }
    truncate_text(body.trim(), 300)
}

fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim().to_string();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(&raw) {
        let delta = dt.with_timezone(&chrono::Utc) - chrono::Utc::now();
        return Some(delta.num_seconds().max(0) as u64);
    }
    None
}

fn map_status(provider: &str, status: u16, retry_after_secs: Option<u64>, body: &str) -> CoreError {
    let message = body_error_message(body);
    match status {
        401 | 402 | 403 => CoreError::Auth(format!("{provider} (HTTP {status}): {message}")),
        404 => CoreError::ModelUnavailable(format!("{provider}: {message}")),
        408 | 409 | 425 | 502 | 503 | 504 => CoreError::Busy {
            provider: provider.to_string(),
            message: format!("HTTP {status}: {message}"),
            retry_after_secs,
        },
        429 => CoreError::RateLimited {
            provider: provider.to_string(),
            message,
            retry_after_secs,
        },
        _ => CoreError::Provider {
            provider: provider.to_string(),
            message: format!("HTTP {status}: {message}"),
        },
    }
}

fn network_error(provider: &str, err: reqwest::Error) -> CoreError {
    if err.is_timeout() {
        CoreError::Timeout { provider: provider.to_string(), message: "connection timed out".to_string() }
    } else {
        CoreError::Network(format!("{provider}: {err}"))
    }
}

async fn emit(tx: &mpsc::Sender<StreamEvent>, cancel: &CancellationToken, event: StreamEvent) -> Result<(), CoreError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(CoreError::Cancelled),
        result = tx.send(event) => result.map_err(|_| CoreError::Cancelled),
    }
}

#[derive(Default)]
struct Accum {
    served_model: Option<String>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    content_chars: usize,
    reasoning_chars: usize,
    reasoning_announced: bool,
    tool_calls: ToolCallAccum,
}

/// Stores streamed tool-call deltas by provider index. A map avoids allocating empty
/// slots for sparse or very large indices while accepting any number of tool calls.
#[derive(Default)]
struct ToolCallAccum {
    slots: std::collections::BTreeMap<u64, ToolCall>,
}

impl ToolCallAccum {
    fn merge(&mut self, part: &Value) {
        let Some(calls) = part.get("tool_calls").and_then(Value::as_array) else {
            return;
        };
        for (position, call) in calls.iter().enumerate() {
            let index = call.get("index").and_then(Value::as_u64).unwrap_or(position as u64);
            let slot = self
                .slots
                .entry(index)
                .or_insert_with(|| ToolCall { id: String::new(), name: String::new(), arguments: String::new() });
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                if !id.is_empty() && slot.id.is_empty() {
                    slot.id = id.to_string();
                }
            }
            let function = call.get("function");
            if let Some(name) = function.and_then(|f| f.get("name")).and_then(Value::as_str) {
                if !name.is_empty() && slot.name.is_empty() {
                    slot.name = name.to_string();
                }
            }
            if let Some(arguments) = function.and_then(|f| f.get("arguments")) {
                match arguments {
                    Value::String(fragment) => slot.arguments.push_str(fragment),
                    Value::Null => {}
                    other => slot.arguments.push_str(&other.to_string()),
                }
            }
        }
    }

    fn values(&self) -> impl Iterator<Item = &ToolCall> {
        self.slots.values()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.slots.len()
    }
}

fn parse_usage(value: &Value) -> Option<Usage> {
    let usage = value.get("usage")?;
    if !usage.is_object() {
        return None;
    }
    let prompt = usage.get("prompt_tokens").and_then(Value::as_u64).map(|v| v as u32);
    let completion = usage.get("completion_tokens").and_then(Value::as_u64).map(|v| v as u32);
    let total = usage.get("total_tokens").and_then(Value::as_u64).map(|v| v as u32);
    if prompt.is_none() && completion.is_none() && total.is_none() {
        return None;
    }
    Some(Usage { prompt_tokens: prompt, completion_tokens: completion, total_tokens: total })
}

async fn process_payload(
    value: &Value,
    provider_id: &str,
    provider_name: &str,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    acc: &mut Accum,
) -> Result<(), CoreError> {
    if value.get("error").map(|e| !e.is_null()).unwrap_or(false)
        || value.get("success").and_then(Value::as_bool) == Some(false)
    {
        let msg = extract_error_message(value).unwrap_or_else(|| "provider returned an error".to_string());
        return Err(CoreError::Provider { provider: provider_name.to_string(), message: msg });
    }
    if let Some(model) = value.get("model").and_then(Value::as_str) {
        if !model.trim().is_empty() {
            acc.served_model = Some(model.to_string());
        }
    }
    if let Some(usage) = parse_usage(value) {
        acc.usage = Some(usage);
    }
    if let Some(choices) = value.get("choices").and_then(Value::as_array) {
        for choice in choices {
            let part = choice.get("delta").or_else(|| choice.get("message"));
            if let Some(part) = part {
                acc.tool_calls.merge(part);
                let text = content_text(part.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() {
                    acc.content_chars += text.chars().count();
                    emit(tx, cancel, StreamEvent::Delta { text }).await?;
                }
                let reasoning = reasoning_text(part);
                if !reasoning.is_empty() {
                    acc.reasoning_chars += reasoning.chars().count();
                    if !acc.reasoning_announced {
                        acc.reasoning_announced = true;
                        emit(
                            tx,
                            cancel,
                            StreamEvent::Status {
                                stage: "reasoning".to_string(),
                                message: "Model is reasoning first; visible text will follow.".to_string(),
                                progress: None,
                            },
                        )
                        .await?;
                    }
                }
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                if !reason.is_empty() {
                    acc.finish_reason = Some(reason.to_string());
                }
            }
        }
    }
    let _ = provider_id;
    Ok(())
}

async fn handle_sse_line(
    line: &str,
    provider_id: &str,
    provider_name: &str,
    queue_comments: QueueComments,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    acc: &mut Accum,
) -> Result<bool, CoreError> {
    let line = line.trim_end_matches('\r');
    if line.is_empty() {
        return Ok(false);
    }
    if let Some(comment) = line.strip_prefix(':') {
        if queue_comments == QueueComments::AiHorde {
            let mut position = None;
            let mut eta = None;
            for token in comment.split_whitespace() {
                if let Some(v) = token.strip_prefix("queue_position=") {
                    position = v.parse::<u32>().ok();
                } else if let Some(v) = token.strip_prefix("wait_time=") {
                    eta = v.parse::<u32>().ok();
                }
            }
            if let Some(position) = position {
                emit(tx, cancel, StreamEvent::Queue { position, eta_secs: eta }).await?;
            }
        }
        return Ok(false);
    }
    let Some(data) = line.strip_prefix("data:") else {
        return Ok(false);
    };
    let data = data.trim();
    if data.is_empty() {
        return Ok(false);
    }
    if data == "[DONE]" {
        return Ok(true);
    }
    let value: Value = match serde_json::from_str(data) {
        Ok(value) => value,
        // Some gateways emit non-JSON keepalive payloads; ignore those rather than aborting.
        Err(_) => return Ok(false),
    };
    process_payload(&value, provider_id, provider_name, tx, cancel, acc).await?;
    Ok(false)
}

async fn emit_done(
    provider_id: &str,
    provider_name: &str,
    model_hint: &str,
    tx: &mpsc::Sender<StreamEvent>,
    cancel: &CancellationToken,
    acc: &Accum,
) -> Result<(), CoreError> {
    let est = estimate_tokens(acc.content_chars + acc.reasoning_chars);
    let calls: Vec<ToolCall> = acc
        .tool_calls
        .values()
        .enumerate()
        .filter(|(_, call)| !call.name.trim().is_empty())
        .map(|(index, call)| ToolCall {
            id: if call.id.is_empty() { format!("call_{index}") } else { call.id.clone() },
            name: call.name.clone(),
            arguments: if call.arguments.trim().is_empty() { "{}".to_string() } else { call.arguments.clone() },
        })
        .collect();
    if !calls.is_empty() {
        emit(tx, cancel, StreamEvent::ToolCalls { calls }).await?;
    }
    emit(
        tx,
        cancel,
        StreamEvent::Done {
            provider: provider_id.to_string(),
            provider_name: provider_name.to_string(),
            model: acc.served_model.clone().unwrap_or_else(|| model_hint.to_string()),
            finish_reason: acc.finish_reason.clone(),
            usage: acc.usage,
            output_tokens_est: est,
        },
    )
    .await
}

/// Send an OpenAI-compatible streaming chat request and translate the response into `StreamEvent`s.
#[allow(clippy::too_many_arguments)]
pub async fn stream_chat(
    client: &Client,
    url: &str,
    bearer: Option<&str>,
    provider_id: &str,
    provider_name: &str,
    model_hint: &str,
    body: Value,
    queue_comments: QueueComments,
    tx: mpsc::Sender<StreamEvent>,
    cancel: CancellationToken,
) -> Result<(), CoreError> {
    let mut request = client
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "text/event-stream")
        .json(&body);
    if let Some(key) = bearer {
        request = request.bearer_auth(key);
    }
    let response = tokio::select! {
        _ = cancel.cancelled() => return Err(CoreError::Cancelled),
        result = tokio::time::timeout(SEND_TIMEOUT, request.send()) => match result {
            Err(_) => return Err(CoreError::Timeout { provider: provider_name.to_string(), message: "no response headers within 75 seconds".to_string() }),
            Ok(Err(err)) => return Err(network_error(provider_name, err)),
            Ok(Ok(response)) => response,
        }
    };

    let status = response.status();
    if !status.is_success() {
        let retry_after = parse_retry_after(response.headers());
        let body = tokio::time::timeout(Duration::from_secs(15), response.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        return Err(map_status(provider_name, status.as_u16(), retry_after, &truncate_text(&body, ERROR_BODY_CHARS)));
    }

    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut acc = Accum::default();

    if content_type.contains("text/event-stream") {
        let mut stream = response.bytes_stream();
        let mut buffer: Vec<u8> = Vec::new();
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err(CoreError::Cancelled),
                result = tokio::time::timeout(IDLE_TIMEOUT, stream.next()) => match result {
                    Err(_) => return Err(CoreError::Timeout { provider: provider_name.to_string(), message: "stream idle for 180 seconds".to_string() }),
                    Ok(None) => None,
                    Ok(Some(Err(err))) => return Err(CoreError::Network(format!("{provider_name}: stream interrupted: {err}"))),
                    Ok(Some(Ok(bytes))) => Some(bytes),
                }
            };
            let eof = next.is_none();
            if let Some(bytes) = next {
                buffer.extend_from_slice(&bytes);
            }
            let mut done = false;
            while let Some(pos) = buffer.iter().position(|b| *b == b'\n') {
                let raw: Vec<u8> = buffer.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&raw[..raw.len().saturating_sub(1)]);
                if handle_sse_line(&line, provider_id, provider_name, queue_comments, &tx, &cancel, &mut acc).await? {
                    done = true;
                    break;
                }
            }
            if done {
                break;
            }
            if eof {
                if !buffer.is_empty() {
                    let line = String::from_utf8_lossy(&buffer);
                    handle_sse_line(&line, provider_id, provider_name, queue_comments, &tx, &cancel, &mut acc).await?;
                }
                break;
            }
        }
        emit_done(provider_id, provider_name, model_hint, &tx, &cancel, &acc).await?;
        return Ok(());
    }

    // Some compatible gateways ignore `stream: true` and return a single JSON document.
    let bytes = tokio::select! {
        _ = cancel.cancelled() => return Err(CoreError::Cancelled),
        result = tokio::time::timeout(NON_STREAM_TIMEOUT, response.bytes()) => match result {
            Err(_) => return Err(CoreError::Timeout { provider: provider_name.to_string(), message: "response body timed out".to_string() }),
            Ok(Err(err)) => return Err(network_error(provider_name, err)),
            Ok(Ok(bytes)) => bytes,
        }
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| CoreError::Provider { provider: provider_name.to_string(), message: format!("invalid JSON response: {e}") })?;
    process_payload(&value, provider_id, provider_name, &tx, &cancel, &mut acc).await?;
    emit_done(provider_id, provider_name, model_hint, &tx, &cancel, &acc).await?;
    Ok(())
}

pub async fn fetch_json(client: &Client, url: &str, bearer: Option<&str>, provider_name: &str) -> Result<Value, CoreError> {
    let mut request = client.get(url).header(ACCEPT, "application/json");
    if let Some(key) = bearer {
        request = request.bearer_auth(key);
    }
    let response = tokio::time::timeout(Duration::from_secs(25), request.send())
        .await
        .map_err(|_| CoreError::Timeout { provider: provider_name.to_string(), message: "model catalog request timed out".to_string() })?
        .map_err(|e| network_error(provider_name, e))?;
    let status = response.status();
    let retry_after = parse_retry_after(response.headers());
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(map_status(provider_name, status.as_u16(), retry_after, &truncate_text(&text, ERROR_BODY_CHARS)));
    }
    serde_json::from_str(&text).map_err(|e| CoreError::Provider {
        provider: provider_name.to_string(),
        message: format!("invalid catalog JSON: {e}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ChatMessage, Role, Sampling};

    fn request(max_tokens: u32) -> ChatRequest {
        ChatRequest {
            messages: vec![ChatMessage::new(Role::User, "hi")],
            sampling: Sampling { temperature: 0.7, top_p: 0.9, max_tokens },
            tools: Vec::new(),
        }
    }

    #[test]
    fn zero_max_tokens_omits_the_limit_and_keeps_full_history() {
        let body = build_body("m", &request(0), None);
        assert!(body.get("max_tokens").is_none());
        let explicit = build_body("m", &request(77), None);
        assert_eq!(explicit["max_tokens"], json!(77));
    }

    #[test]
    fn tool_calls_and_tool_results_use_openai_wire_shape() {
        let mut req = request(0);
        req.tools.push(crate::types::ToolSpec {
            name: "read_file".into(),
            description: "Read a file".into(),
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        });
        req.messages.push(ChatMessage::with_tool_calls(
            "",
            vec![ToolCall { id: "call_1".into(), name: "read_file".into(), arguments: "{\"path\":\"a.txt\"}".into() }],
        ));
        req.messages.push(ChatMessage::tool_result("call_1", "hello"));
        let body = build_body("m", &req, None);
        assert_eq!(body["tools"][0]["function"]["name"], "read_file");
        let assistant = &body["messages"][1];
        assert_eq!(assistant["tool_calls"][0]["id"], "call_1");
        assert_eq!(assistant["tool_calls"][0]["function"]["name"], "read_file");
        assert!(assistant["content"].is_null());
        let tool = &body["messages"][2];
        assert_eq!(tool["role"], "tool");
        assert_eq!(tool["tool_call_id"], "call_1");
        assert!(body.get("max_tokens").is_none());
    }

    #[test]
    fn tool_call_deltas_merge_arguments_across_chunks() {
        let mut acc = ToolCallAccum::default();
        acc.merge(&json!({"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "read_file", "arguments": "{\"pa"}}]}));
        acc.merge(&json!({"tool_calls": [{"index": 0, "function": {"arguments": "th\":\"a.txt\"}"}}]}));
        let calls: Vec<&ToolCall> = acc.values().collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "c1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, "{\"path\":\"a.txt\"}");
    }

    #[test]
    fn tool_call_deltas_accept_large_indices_without_allocating_gaps() {
        let mut acc = ToolCallAccum::default();
        acc.merge(&json!({"tool_calls": [{"index": 999999999, "id": "huge", "function": {"name": "read_file", "arguments": "{}"}}]}));
        assert_eq!(acc.len(), 1);
        acc.merge(&json!({"tool_calls": [{"index": 1, "id": "c2", "function": {"name": "list_files", "arguments": "{}"}}]}));
        let calls: Vec<&ToolCall> = acc.values().collect();
        assert_eq!(calls.len(), 2);
        let ids: Vec<&str> = calls.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["c2", "huge"]);
    }
}
