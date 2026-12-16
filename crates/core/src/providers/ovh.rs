use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::openai_compat::{build_body, fetch_json, stream_chat, QueueComments};
use super::Provider;
use crate::error::CoreError;
use crate::types::{ChatRequest, ModelInfo, StreamEvent};

const BASE_URL: &str = "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1";
const DEFAULT_MODEL: &str = "Meta-Llama-3_3-70B-Instruct";
const NOTE: &str = "EU-hosted anonymous lane. OVH limits it to about 2 requests per minute per IP and model, and the shared limit can return 429 early.";

pub struct OvhProvider {
    client: Client,
    base_url: String,
}

impl OvhProvider {
    pub fn new(client: Client) -> Self {
        Self { client, base_url: BASE_URL.to_string() }
    }

    pub fn with_base_url(client: Client, base_url: impl Into<String>) -> Self {
        Self { client, base_url: base_url.into().trim_end_matches('/').to_string() }
    }
}

fn looks_like_chat_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    const NON_CHAT: &[&str] = &[
        "embedding",
        "bge-",
        "whisper",
        "tts",
        "stable-diffusion",
        "guard",
        "rerank",
        "olala",
        "nvr-",
        "clef-flash",
    ];
    !NON_CHAT.iter().any(|needle| lower.contains(needle))
}

fn preferred_rank(id: &str) -> u8 {
    match id {
        "Meta-Llama-3_3-70B-Instruct" => 0,
        "gpt-oss-120b" => 1,
        "Qwen3.5-9B" => 2,
        _ => 10,
    }
}

#[async_trait]
impl Provider for OvhProvider {
    fn id(&self) -> &'static str {
        "ovh"
    }

    fn name(&self) -> &'static str {
        "OVHcloud AI Endpoints"
    }

    fn default_model(&self) -> &'static str {
        DEFAULT_MODEL
    }

    fn note(&self) -> &'static str {
        NOTE
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError> {
        let url = format!("{}/models", self.base_url);
        let value = fetch_json(&self.client, &url, None, self.name()).await?;
        let mut models: Vec<ModelInfo> = value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| {
                        let id = m.get("id")?.as_str()?.to_string();
                        if !looks_like_chat_model(&id) {
                            return None;
                        }
                        let context = m
                            .get("context_length")
                            .or_else(|| m.get("top_provider").and_then(|p| p.get("context_length")))
                            .and_then(Value::as_u64)
                            .map(|v| v as u32);
                        let max_out = m
                            .get("top_provider")
                            .and_then(|p| p.get("max_completion_tokens"))
                            .and_then(Value::as_u64)
                            .map(|v| v as u32);
                        Some(ModelInfo {
                            id,
                            provider: self.id().to_string(),
                            provider_name: self.name().to_string(),
                            context_length: context,
                            max_output_tokens: max_out,
                            online_workers: None,
                            queued: None,
                            free: true,
                            note: Some("Some models reason before answering; visible text arrives after reasoning.".to_string()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        models.sort_by(|a, b| preferred_rank(&a.id).cmp(&preferred_rank(&b.id)).then_with(|| a.id.cmp(&b.id)));
        models.dedup_by(|a, b| a.id == b.id);
        Ok(models)
    }

    async fn chat(
        &self,
        model: &str,
        request: &ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), CoreError> {
        let url = format!("{}/chat/completions", self.base_url);
        let body = build_body(model, request, None);
        stream_chat(
            &self.client,
            &url,
            None,
            self.id(),
            self.name(),
            model,
            body,
            QueueComments::None,
            tx,
            cancel,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_filter_keeps_text_chat_models() {
        assert!(looks_like_chat_model("Meta-Llama-3_3-70B-Instruct"));
        assert!(looks_like_chat_model("Qwen3.5-9B"));
        assert!(!looks_like_chat_model("Qwen3-Embedding-8B"));
        assert!(!looks_like_chat_model("whisper-large-v3"));
        assert!(!looks_like_chat_model("Qwen3Guard-Gen-8B"));
    }
}
