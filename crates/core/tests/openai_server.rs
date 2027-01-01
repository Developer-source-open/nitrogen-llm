mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::MockProvider;
use nitrogen_core::error::CoreError;
use nitrogen_core::openai_server;
use nitrogen_core::providers::Provider;
use nitrogen_core::types::{ChatRequest, ModelInfo, StreamEvent};
use nitrogen_core::Nitrogen;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// A cloud provider that counts how often its catalog is fetched.
struct CountingProvider {
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Provider for CountingProvider {
    fn id(&self) -> &'static str {
        "counting"
    }

    fn name(&self) -> &'static str {
        "Counting Route"
    }

    fn default_model(&self) -> &'static str {
        "counted-model"
    }

    fn note(&self) -> &'static str {
        "Test route. No network is used."
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![ModelInfo {
            id: "counted-model".to_string(),
            provider: "counting".to_string(),
            provider_name: "Counting Route".to_string(),
            context_length: None,
            max_output_tokens: None,
            online_workers: None,
            queued: None,
            free: true,
            note: None,
        }])
    }

    async fn chat(
        &self,
        _model: &str,
        _request: &ChatRequest,
        _tx: mpsc::Sender<StreamEvent>,
        _cancel: CancellationToken,
    ) -> Result<(), CoreError> {
        Ok(())
    }
}

/// A tiny valid safetensors file with llama config and sibling tokenizer, ready to import.
fn tiny_local_model() -> (tempfile::TempDir, std::path::PathBuf) {
    use std::io::Write;
    let files = tempfile::tempdir().unwrap();
    let model = files.path().join("tiny-local.safetensors");
    let header = r#"{"w":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#;
    let mut file = std::fs::File::create(&model).unwrap();
    file.write_all(&(header.len() as u64).to_le_bytes()).unwrap();
    file.write_all(header.as_bytes()).unwrap();
    file.write_all(&[0u8; 4]).unwrap();
    std::fs::write(files.path().join("config.json"), r#"{"model_type":"llama"}"#).unwrap();
    std::fs::write(files.path().join("tokenizer.json"), r#"{"version":"1.0"}"#).unwrap();
    (files, model)
}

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
    assert!(body["error"]["message"].as_str().unwrap().contains("not in the live catalog"));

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
async fn pool_catalog_skips_cloud_providers_and_lists_imported_names() {
    let (_files, model) = tiny_local_model();
    let calls = Arc::new(AtomicUsize::new(0));
    let dir = tempfile::tempdir().unwrap();
    let nitrogen = Arc::new(
        Nitrogen::with_providers(dir.keep(), vec![Arc::new(CountingProvider { calls: calls.clone() })]).unwrap(),
    );
    let entry = nitrogen.import_model("My Local Model", &model.to_string_lossy(), None).await.unwrap();
    let handle = openai_server::bind("127.0.0.1:0".parse().unwrap(), nitrogen).await.unwrap();
    let base = format!("http://{}", handle.addr);
    let client = Client::new();

    // The gateway asks pool hosts with ?local=1: list local models only, with no cloud call.
    let pool = client.get(format!("{base}/v1/models?local=1")).send().await.unwrap();
    assert_eq!(pool.status(), 200);
    let body: Value = pool.json().await.unwrap();
    let ids: Vec<String> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "a pool catalog request must not call cloud providers");
    assert!(ids.contains(&"nitrogen-auto".to_string()));
    assert!(ids.contains(&"local".to_string()));
    assert!(ids.contains(&"local:My Local Model".to_string()));
    assert!(!ids.iter().any(|id| id.contains(&entry.id)), "the random entry id is not advertised");
    assert!(!ids.contains(&"counted-model".to_string()));

    let full = client.get(format!("{base}/v1/models")).send().await.unwrap();
    assert_eq!(full.status(), 200);
    let body: Value = full.json().await.unwrap();
    let ids: Vec<String> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(ids.contains(&"counted-model".to_string()));
    assert!(ids.contains(&"local:My Local Model".to_string()));
    handle.shutdown().await;
}

#[tokio::test]
async fn server_key_file_protects_the_local_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.keep();
    std::fs::write(path.join("server.key"), "  file-secret-key-16 \n").unwrap();
    let nitrogen = Arc::new(
        Nitrogen::with_providers(path, vec![MockProvider::ok("mock", "Mock Route", "mock-model-fixed")]).unwrap(),
    );
    let handle = openai_server::bind("127.0.0.1:0".parse().unwrap(), nitrogen).await.unwrap();
    let base = format!("http://{}", handle.addr);
    let client = Client::new();
    let denied = client.get(format!("{base}/v1/models")).send().await.unwrap();
    assert_eq!(denied.status(), 401);
    let wrong = client.get(format!("{base}/v1/models")).bearer_auth("wrong-key").send().await.unwrap();
    assert_eq!(wrong.status(), 401);
    let allowed = client.get(format!("{base}/v1/models")).bearer_auth("file-secret-key-16").send().await.unwrap();
    assert_eq!(allowed.status(), 200);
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
