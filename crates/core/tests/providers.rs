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
use nitrogen_core::providers::openai_compat::{http_client, stream_chat};
use nitrogen_core::providers::{NitrogenCloudProvider, Provider};
use nitrogen_core::types::{ChatMessage, ChatRequest, Role, Sampling, StreamEvent, Target};
use nitrogen_core::Nitrogen;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Capture {
    last_body: Option<Value>,
    last_hf_token: Option<String>,
    any_auth: Option<String>,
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

async fn mock_models() -> Json<Value> {
    Json(json!({
        "object": "list",
        "data": [
            {
                "id": "Qwen/Qwen3-8B",
                "provider": "hf",
                "provider_name": "Hugging Face Inference Providers",
                "context_length": 65536,
                "max_output_tokens": 8192,
                "free": true,
                "note": "Uses your Hugging Face credits."
            },
            {
                "id": "local:my-finetune",
                "provider": "pool",
                "provider_name": "Nitrogen Pool",
                "free": true,
                "note": "Self-imported model."
            },
            {"id": "paid/model", "provider": "hf", "provider_name": "Paid", "free": false}
        ]
    }))
}

async fn mock_chat(State(capture): State<Arc<Mutex<Capture>>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    {
        let mut cap = capture.lock().unwrap();
        cap.last_body = Some(body.clone());
        cap.last_hf_token = headers.get("x-hf-token").and_then(|v| v.to_str().ok()).map(str::to_string);
        cap.any_auth = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string);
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
        Ok(": keep-alive\n\n".to_string()),
        Ok("data: {\"model\":\"served-hf\",\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n".to_string()),
        Ok("data: {\"model\":\"served-hf\",\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\n".to_string()),
        Ok("data: {\"model\":\"served-hf\",\"choices\":[{\"delta\":{\"content\":\"Nitrogen \"}}]}\n\n".to_string()),
        Ok(
            "data: {\"model\":\"served-hf\",\"choices\":[{\"delta\":{\"content\":\"Cloud\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .to_string(),
        ),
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
async fn nitrogen_cloud_provider_lists_catalog_and_streams_with_the_hf_token_header() {
    let capture = Arc::new(Mutex::new(Capture::default()));
    let base = spawn_mock(capture.clone()).await;
    let provider = NitrogenCloudProvider::with_base_url_and_token(
        http_client().unwrap(),
        format!("{base}/v1"),
        "hf_test_token_1234567890",
    );

    let models = provider.list_models().await.unwrap();
    assert_eq!(models[0].id, "nitrogen-auto");
    assert_eq!(models[0].provider, "nitrogen-cloud");
    assert_eq!(models.iter().filter(|m| m.id == "nitrogen-auto").count(), 1);
    assert!(models[0].note.as_deref().unwrap().contains("Hugging Face"));
    let hosted = models.iter().find(|m| m.id == "Qwen/Qwen3-8B").unwrap();
    assert_eq!(hosted.provider, "nitrogen-cloud");
    assert_eq!(hosted.provider_name, "Nitrogen Cloud");
    assert_eq!(hosted.context_length, Some(65536));
    assert_eq!(hosted.max_output_tokens, Some(8192));
    assert!(hosted.note.as_deref().unwrap().contains("Hugging Face Inference Providers"));
    let local = models.iter().find(|m| m.id == "local:my-finetune").unwrap();
    assert!(local.note.as_deref().unwrap().contains("Nitrogen Pool"));
    assert!(!models.iter().any(|m| m.id == "paid/model"));

    let (tx, rx) = mpsc::channel(32);
    provider
        .chat("Qwen/Qwen3-8B", &request("Hello"), tx, CancellationToken::new())
        .await
        .unwrap();
    let events = collect_events(rx).await;
    assert!(!events.iter().any(|e| matches!(e, StreamEvent::Queue { .. })), "comment keep-alives are ignored");
    assert!(events.iter().any(|e| matches!(e, StreamEvent::Status { stage, .. } if stage == "reasoning")));
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Nitrogen Cloud");
    match events.last().unwrap() {
        StreamEvent::Done { provider, provider_name, model, finish_reason, .. } => {
            assert_eq!(provider, "nitrogen-cloud");
            assert_eq!(provider_name, "Nitrogen Cloud");
            assert_eq!(model, "served-hf");
            assert_eq!(finish_reason.as_deref(), Some("stop"));
        }
        other => panic!("expected done, got {other:?}"),
    }
    let cap = capture.lock().unwrap();
    let sent = cap.last_body.clone().unwrap();
    assert_eq!(sent["model"], "Qwen/Qwen3-8B");
    assert_eq!(sent["stream"], true);
    assert!(sent["messages"][0].get("meta").is_none());
    assert_eq!(cap.last_hf_token.as_deref(), Some("hf_test_token_1234567890"));
}

#[tokio::test]
async fn nitrogen_cloud_provider_without_a_token_sends_no_hf_header() {
    let capture = Arc::new(Mutex::new(Capture::default()));
    let base = spawn_mock(capture.clone()).await;
    let provider = NitrogenCloudProvider::with_base_url(http_client().unwrap(), format!("{base}/v1"));
    let (tx, rx) = mpsc::channel(32);
    provider
        .chat("Qwen/Qwen3-8B", &request("Hello"), tx, CancellationToken::new())
        .await
        .unwrap();
    let _ = collect_events(rx).await;
    let cap = capture.lock().unwrap();
    assert!(cap.last_hf_token.is_none());
    assert!(cap.any_auth.is_none());
}

#[tokio::test]
async fn runtime_routes_every_model_name_through_nitrogen_cloud() {
    let capture = Arc::new(Mutex::new(Capture::default()));
    let base = spawn_mock(capture.clone()).await;
    let provider = Arc::new(NitrogenCloudProvider::with_base_url(http_client().unwrap(), format!("{base}/v1")));
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Nitrogen::with_providers(dir.keep(), vec![provider]).unwrap();

    for name in ["some-org/Any-Model", "meta-llama/Llama-3.2-3B-Instruct", "my imported model"] {
        match nitrogen.resolve_requested_model(name).await.unwrap() {
            Target::Cloud { provider, model } => {
                assert_eq!(provider, "nitrogen-cloud");
                assert_eq!(model, name);
            }
            other => panic!("unexpected target for {name}: {other:?}"),
        }
    }
    match nitrogen.resolve_requested_model("local:builtin").await.unwrap() {
        Target::Local { model } => assert_eq!(model, "builtin"),
        other => panic!("local prefix should stay local: {other:?}"),
    }
    // The built-in fallback is a Hugging Face repo; its cloud match is that repo id.
    let builtin_match = nitrogen.cloud_match_for_model(nitrogen_core::registry::BUILTIN_ID).await.unwrap();
    assert_eq!(builtin_match.provider, "nitrogen-cloud");
    assert!(builtin_match.model.contains("SmolLM2"));

    let target = nitrogen.resolve_requested_model("Qwen/Qwen3-8B").await.unwrap();
    let (tx, rx) = mpsc::channel(32);
    nitrogen.stream_chat(&target, request("Hello"), tx, CancellationToken::new()).await.unwrap();
    let events = collect_events(rx).await;
    assert!(events.iter().any(|e| matches!(e, StreamEvent::Meta { provider, .. } if provider == "nitrogen-cloud")));
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Nitrogen Cloud");
    let sent = capture.lock().unwrap().last_body.clone().unwrap();
    assert_eq!(sent["model"], "Qwen/Qwen3-8B");
}

#[tokio::test]
async fn rate_limit_is_mapped_with_retry_after() {
    let capture = Arc::new(Mutex::new(Capture::default()));
    let base = spawn_mock(capture.clone()).await;
    let provider = NitrogenCloudProvider::with_base_url(http_client().unwrap(), format!("{base}/v1"));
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
    let provider = NitrogenCloudProvider::with_base_url(http_client().unwrap(), format!("{base}/v1"));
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
    assert!(capture.lock().unwrap().any_auth.is_none());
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
        stream_chat(
            &client,
            &format!("http://{addr}/v1/chat/completions"),
            None,
            &[],
            "test",
            "Test",
            "m",
            json!({"model": "m", "messages": [], "stream": true}),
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

#[tokio::test]
async fn imported_provider_catalog_chat_and_probe_use_the_provider_header_only() {
    use nitrogen_core::types::ImportedProvider;
    use std::sync::RwLock;

    #[derive(Default)]
    struct ImportedCapture {
        models_headers: Vec<HeaderMap>,
        chat_headers: Vec<HeaderMap>,
        chat_body: Option<Value>,
    }

    async fn imported_models(State(cap): State<Arc<Mutex<ImportedCapture>>>, headers: HeaderMap) -> Json<Value> {
        let has_provider = headers.get("x-nitrogen-provider").is_some();
        cap.lock().unwrap().models_headers.push(headers);
        if has_provider {
            Json(json!({
                "object": "list",
                "data": [{
                    "id": "imported:pollinations:openai-fast",
                    "provider": "imported:pollinations",
                    "provider_name": "Pollinations (free)",
                    "free": true,
                    "note": "Free anonymous tier."
                }]
            }))
        } else {
            Json(json!({
                "object": "list",
                "data": [{
                    "id": "Qwen/Qwen3-8B",
                    "provider": "hf",
                    "provider_name": "Hugging Face Inference Providers",
                    "free": true
                }]
            }))
        }
    }

    async fn imported_chat(
        State(cap): State<Arc<Mutex<ImportedCapture>>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        {
            let mut capture = cap.lock().unwrap();
            capture.chat_headers.push(headers);
            capture.chat_body = Some(body);
        }
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream; charset=utf-8")
            .body(Body::from(
                "data: {\"model\":\"openai-fast\",\"choices\":[{\"delta\":{\"content\":\"imported reply\"}}]}\n\ndata: [DONE]\n\n",
            ))
            .unwrap()
    }

    let capture = Arc::new(Mutex::new(ImportedCapture::default()));
    let app = Router::new()
        .route("/v1/models", get(imported_models))
        .route("/v1/chat/completions", post(imported_chat))
        .with_state(capture.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let imported = Arc::new(RwLock::new(vec![ImportedProvider {
        preset: "pollinations".into(),
        name: "Pollinations (free)".into(),
        api_key: String::new(),
    }]));
    let provider = NitrogenCloudProvider::with_base_url_and_imported(
        http_client().unwrap(),
        format!("http://{addr}/v1"),
        imported.clone(),
    );

    let models = provider.list_models().await.unwrap();
    assert!(models.iter().any(|m| m.id == "Qwen/Qwen3-8B"));
    let free = models.iter().find(|m| m.id == "imported:pollinations:openai-fast").unwrap();
    assert!(free.note.as_deref().unwrap().contains("Via Nitrogen Cloud · Pollinations (free)"));
    {
        let cap = capture.lock().unwrap();
        assert_eq!(cap.models_headers.len(), 2);
        assert!(cap.models_headers[0].get("x-nitrogen-provider").is_none());
        let header = cap.models_headers[1].get("x-nitrogen-provider").unwrap().to_str().unwrap();
        let parsed: Value = serde_json::from_str(header).unwrap();
        assert_eq!(parsed["preset"], "pollinations");
        assert_eq!(parsed["apiKey"], "");
        assert!(cap.models_headers[1].get("x-hf-token").is_none());
    }

    let (tx, rx) = mpsc::channel(32);
    provider
        .chat("imported:pollinations:openai-fast", &request("Hello"), tx, CancellationToken::new())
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
    assert_eq!(text, "imported reply");
    {
        let cap = capture.lock().unwrap();
        assert_eq!(cap.chat_headers.len(), 1);
        let headers = &cap.chat_headers[0];
        let header = headers.get("x-nitrogen-provider").unwrap().to_str().unwrap();
        assert!(header.contains("\"preset\":\"pollinations\""));
        assert!(headers.get("x-hf-token").is_none());
        assert_eq!(cap.chat_body.as_ref().unwrap()["model"], "imported:pollinations:openai-fast");
    }

    // Unconfigured imported providers fail before any network call.
    let before = capture.lock().unwrap().chat_headers.len();
    let (tx, _rx) = mpsc::channel(8);
    let err = provider
        .chat("imported:openrouter:model-x", &request("Hello"), tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, nitrogen_core::CoreError::InvalidInput(_)));
    assert_eq!(capture.lock().unwrap().chat_headers.len(), before);

    // Probe counts imported models and reports an empty or invalid key clearly.
    assert_eq!(provider.probe_imported("pollinations", "").await.unwrap(), 1);
    assert!(provider.probe_imported("openrouter", "sk-test-123456").await.is_err());
    assert!(provider.probe_imported("openrouter", "bad key").await.is_err());

    // A changed local provider list is read on the next request, with no stale header.
    imported.write().unwrap().push(ImportedProvider {
        preset: "openrouter".into(),
        name: "OpenRouter".into(),
        api_key: "sk-test-123456".into(),
    });
    let _ = provider.list_models().await.unwrap();
    let cap = capture.lock().unwrap();
    let last_header = cap.models_headers.last().unwrap().get("x-nitrogen-provider").unwrap().to_str().unwrap();
    let parsed: Value = serde_json::from_str(last_header).unwrap();
    assert_eq!(parsed["preset"], "openrouter");
    assert_eq!(parsed["apiKey"], "sk-test-123456");
}
