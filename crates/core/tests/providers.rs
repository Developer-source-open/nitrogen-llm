mod common;

use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use common::collect_events;
use futures::stream;
use nitrogen_core::providers::openai_compat::{http_client, QueueComments};
use nitrogen_core::providers::{AiHordeProvider, KiloProvider, OvhProvider, Provider};
use nitrogen_core::types::{ChatMessage, ChatRequest, Role, Sampling, StreamEvent};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Capture {
    horde_auth: Option<String>,
    last_body: Option<Value>,
    kilo_auth: Option<String>,
}

async fn spawn_mock(capture: Arc<Mutex<Capture>>) -> String {
    let app = Router::new()
        .route("/v1/models", get(mock_models))
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(capture);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn mock_models(State(capture): State<Arc<Mutex<Capture>>>, headers: HeaderMap) -> Json<Value> {
    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        capture.lock().unwrap().horde_auth = Some(auth.to_string());
    }
    Json(json!({
        "data": [
            {"id": "koboldcpp/Llama-3.2-3B-Instruct", "context_length": 12288, "top_provider": {"max_completion_tokens": 512}, "x_horde": {"workers": 2, "queued": 4.4}},
            {"id": "model:variant", "context_length": 4096, "x_horde": {"workers": 1, "queued": 0}},
            {"id": "offline/model", "context_length": 4096, "x_horde": {"workers": 0, "queued": 0}}
        ]
    }))
}

async fn mock_chat(State(capture): State<Arc<Mutex<Capture>>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    {
        let mut cap = capture.lock().unwrap();
        cap.last_body = Some(body.clone());
        if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
            cap.kilo_auth = Some(auth.to_string());
        }
    }
    let model = body.get("model").and_then(Value::as_str).unwrap_or("unknown");
    if model == "rate-limited" {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header("retry-after", "7")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"error":{"message":"slow down"}}"#))
            .unwrap();
    }
    if model == "json-only" {
        return Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "model": "served-json-model",
                    "choices": [{"message": {"role": "assistant", "content": "Whole JSON reply"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7}
                })
                .to_string(),
            ))
            .unwrap();
    }
    let chunks: Vec<Result<String, std::io::Error>> = vec![
        Ok(": horde queue_position=14 wait_time=42\n\n".to_string()),
        Ok("data: {\"model\":\"served-horde\",\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n".to_string()),
        Ok("data: {\"model\":\"served-horde\",\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\n".to_string()),
        Ok("data: {\"model\":\"served-horde\",\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"model\":\"served-horde\",\"choices\":[{\"delta\":{\"con".to_string()),
        Ok("tent\":\"lo\"}}]}\n\ndata: {\"model\":\"served-horde\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string()),
    ];
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream::iter(chunks.into_iter().map(|c| c.map(axum::body::Bytes::from)))))
        .unwrap()
}

fn request(text: &str) -> ChatRequest {
    ChatRequest {
        messages: vec![
            ChatMessage::new(Role::System, "Be brief."),
            ChatMessage::new(Role::User, text),
        ],
        sampling: Sampling::default(),
        tools: Vec::new(),
    }
}

#[tokio::test]
async fn horde_stream_parses_queue_comments_split_chunks_and_reasoning() {
    let capture = Arc::new(Mutex::new(Capture::default()));
    let base = spawn_mock(capture.clone()).await;
    let client = http_client().unwrap();
    let provider = AiHordeProvider::with_base_url(client, format!("{base}/v1"));

    let models = provider.list_models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "koboldcpp/Llama-3.2-3B-Instruct");
    assert_eq!(models[0].queued, Some(4));
    assert_eq!(models[0].online_workers, Some(2));
    let auth = capture.lock().unwrap().horde_auth.clone().unwrap();
    assert_eq!(auth, "Bearer 0000000000");

    let (tx, rx) = mpsc::channel(32);
    provider
        .chat("koboldcpp/Llama-3.2-3B-Instruct", &request("Hello"), tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;
    assert!(events.iter().any(|e| matches!(e, StreamEvent::Queue { position: 14, eta_secs: Some(42) })));
    assert!(events.iter().any(|e| matches!(e, StreamEvent::Status { stage, .. } if stage == "reasoning")));
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello");
    let done = events.iter().find_map(|e| match e {
        e @ StreamEvent::Done { .. } => Some(e),
        _ => None,
    });
    match done.unwrap() {
        StreamEvent::Done { model, finish_reason, output_tokens_est, usage, .. } => {
            assert_eq!(model, "served-horde");
            assert_eq!(finish_reason.as_deref(), Some("stop"));
            assert!(usage.is_none());
            assert!(*output_tokens_est >= 2);
        }
        _ => unreachable!(),
    }
    let sent = capture.lock().unwrap().last_body.clone().unwrap();
    assert_eq!(sent["horde"]["availability_mode"], "wait");
    assert_eq!(sent["horde"]["include_reasoning"], false);
    assert_eq!(sent["stream"], true);
    assert!(sent.get("messages").unwrap().is_array());
    assert!(sent["messages"][0].get("meta").is_none());
}

#[tokio::test]
async fn rate_limit_is_mapped_with_retry_after() {
    let capture = Arc::new(Mutex::new(Capture::default()));
    let base = spawn_mock(capture.clone()).await;
    let client = http_client().unwrap();
    let provider = OvhProvider::with_base_url(client, format!("{base}/v1"));
    let (tx, _rx) = mpsc::channel(8);
    let err = provider
        .chat("rate-limited", &request("Hello"), tx, CancellationToken::new())
        .await
        .unwrap_err();
    match err {
        nitrogen_core::CoreError::RateLimited { retry_after_secs, .. } => assert_eq!(retry_after_secs, Some(7)),
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn non_sse_json_response_is_emitted_as_delta_and_done() {
    let capture = Arc::new(Mutex::new(Capture::default()));
    let base = spawn_mock(capture.clone()).await;
    let client = http_client().unwrap();
    let provider = KiloProvider::with_base_url(client, format!("{base}/v1"));
    let (tx, rx) = mpsc::channel(16);
    provider
        .chat("json-only", &request("Hi"), tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Whole JSON reply");
    match events.last().unwrap() {
        StreamEvent::Done { model, usage, output_tokens_est, .. } => {
            assert_eq!(model, "served-json-model");
            assert_eq!(usage.unwrap().completion_tokens, Some(4));
            assert_eq!(*output_tokens_est, 4);
        }
        other => panic!("expected done, got {other:?}"),
    }
    assert!(capture.lock().unwrap().kilo_auth.is_none());
}

#[tokio::test]
async fn cancellation_interrupts_a_hanging_stream() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let chunks: Vec<Result<String, std::io::Error>> = vec![
                Ok("data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n".to_string()),
                Ok("data: {\"choices\":[{\"delta\":{\"content\":\"never\"}}]}\n\n".to_string()),
            ];
            let delayed = stream::unfold((chunks.into_iter(), 0u8), |(mut iter, step)| async move {
                match iter.next() {
                    Some(chunk) => {
                        if step > 0 {
                            tokio::time::sleep(Duration::from_secs(10)).await;
                        }
                        Some((chunk.map(axum::body::Bytes::from), (iter, step + 1)))
                    }
                    None => None,
                }
            });
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(delayed))
                .unwrap()
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = http_client().unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    let join = tokio::spawn(async move {
        nitrogen_core::providers::openai_compat::stream_chat(
            &client,
            &format!("http://{addr}/v1/chat/completions"),
            None,
            "test",
            "Test",
            "m",
            json!({"model": "m", "messages": [], "stream": true}),
            QueueComments::None,
            tx,
            cancel_clone,
        )
        .await
    });
    let first = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
    assert!(matches!(first, StreamEvent::Delta { text } if text == "first"));
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(3), join).await.unwrap().unwrap();
    assert!(matches!(result, Err(nitrogen_core::CoreError::Cancelled)));
}
