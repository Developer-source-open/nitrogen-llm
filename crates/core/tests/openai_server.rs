mod common;

use std::sync::Arc;
use std::time::Duration;

use common::MockProvider;
use nitrogen_core::openai_server;
use nitrogen_core::Nitrogen;
use reqwest::Client;
use serde_json::{json, Value};

async fn spawn_server() -> (openai_server::ServerHandle, String) {
    let dir = tempfile::tempdir().unwrap();
    // Keep the temp dir alive for the test by leaking it (tiny directory in the OS temp folder).
    let path = dir.keep();
    let nitrogen = Arc::new(
        Nitrogen::with_providers(path, vec![MockProvider::ok("mock", "Mock Route", "mock-model-fixed")]).unwrap(),
    );
    let handle = openai_server::bind("127.0.0.1:0".parse().unwrap(), nitrogen).await.unwrap();
    let base = format!("http://{}", handle.addr);
    (handle, base)
}

#[tokio::test]
async fn models_endpoint_lists_auto_and_provider_models() {
    let (handle, base) = spawn_server().await;
    let response = Client::new().get(format!("{base}/v1/models")).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    let ids: Vec<&str> = body["data"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    assert!(ids.contains(&"nitrogen-auto"));
    assert!(ids.contains(&"mock-model-fixed"));
    assert!(ids.contains(&"local"));
    handle.shutdown().await;
}

#[tokio::test]
async fn chat_endpoint_streams_openai_sse_without_auth() {
    let (handle, base) = spawn_server().await;
    let response = Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "nitrogen-auto",
            "messages": [{"role": "user", "content": "Hello endpoint"}],
            "stream": true,
            "max_tokens": 64
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers().get("content-type").unwrap().to_str().unwrap().contains("text/event-stream"));
    let text = response.text().await.unwrap();
    assert!(text.contains("\"object\":\"chat.completion.chunk\""));
    assert!(text.contains("mock-model-fixed via Mock Route: Hello endpoint"));
    assert!(text.contains("\"finish_reason\":\"stop\""));
    assert!(text.trim_end().ends_with("data: [DONE]") || text.contains("data: [DONE]"));
    handle.shutdown().await;
}

#[tokio::test]
async fn chat_endpoint_supports_non_streaming_responses() {
    let (handle, base) = spawn_server().await;
    let response = Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "mock-model-fixed",
            "messages": [{"role": "user", "content": "Plain reply"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["choices"][0]["message"]["content"], "mock-model-fixed via Mock Route: Plain reply");
    assert_eq!(body["choices"][0]["finish_reason"], "stop");
    assert!(body["usage"]["completion_tokens"].as_u64().unwrap() > 0);
    handle.shutdown().await;
}

#[tokio::test]
async fn chat_endpoint_surfaces_cloud_failure_as_json_error() {
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Arc::new(
        Nitrogen::with_providers(
            dir.keep(),
            vec![MockProvider::failing("bad", "Broken Route", "broken-model")],
        )
        .unwrap(),
    );
    let handle = openai_server::bind("127.0.0.1:0".parse().unwrap(), nitrogen).await.unwrap();
    let base = format!("http://{}", handle.addr);
    let response = Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "nitrogen-auto", "messages": [{"role": "user", "content": "Hello"}], "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let text = tokio::time::timeout(Duration::from_secs(5), response.text()).await.unwrap().unwrap();
    assert!(text.contains("\"error\""));
    assert!(text.contains("Broken Route"));
    assert!(text.contains("data: [DONE]"));
    handle.shutdown().await;
}

#[tokio::test]
async fn unknown_model_and_foreign_host_are_rejected() {
    let (handle, base) = spawn_server().await;
    let client = Client::new();
    let missing = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "no-such-model-anywhere", "messages": [{"role": "user", "content": "Hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    let body: Value = missing.json().await.unwrap();
    assert!(body["error"]["message"].as_str().unwrap().contains("not in the live keyless catalogs"));

    let foreign = client
        .get(format!("{base}/v1/models"))
        .header("host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
    handle.shutdown().await;
}

#[tokio::test]
async fn malformed_messages_return_a_json_400() {
    let (handle, base) = spawn_server().await;
    let response = Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "nitrogen-auto", "messages": [{"role": "tool", "content": "x"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    let body: Value = response.json().await.unwrap();
    assert!(body["error"]["message"].as_str().unwrap().contains("not supported"));
    handle.shutdown().await;
}
