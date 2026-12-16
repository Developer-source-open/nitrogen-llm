use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::openai_compat::{build_body, fetch_json, stream_chat, QueueComments};
use super::Provider;
use crate::error::CoreError;
use crate::types::{ChatRequest, ModelInfo, StreamEvent};

const BASE_URL: &str = "https://ai-gateway.kilo.ai/api/v1";
const DEFAULT_MODEL: &str = "kilo-auto/free";
const NOTE: &str = "Free models only, no key. Kilo limits anonymous access to about 200 requests per hour per IP. Some upstream models log prompts; availability rotates.";

pub struct KiloProvider {
    client: Client,
    base_url: String,
}

impl KiloProvider {
    pub fn new(client: Client) -> Self {
        Self { client, base_url: BASE_URL.to_string() }
    }

    pub fn with_base_url(client: Client, base_url: impl Into<String>) -> Self {
        Self { client, base_url: base_url.into().trim_end_matches('/').to_string() }
    }
}

fn is_free_model(model: &Value) -> bool {
    let id = model.get("id").and_then(Value::as_str).unwrap_or("");
    if id.is_empty() || id.starts_with('~') {
        return false;
    }
    let flagged = model.get("isFree").and_then(Value::as_bool) == Some(true)
        || id.ends_with(":free")
        || id == DEFAULT_MODEL;
    if !flagged {
        return false;
    }
    // Tool-only routes without a max_tokens parameter are not general chat models.
    model
        .get("supported_parameters")
        .and_then(Value::as_array)
        .map(|params| params.iter().any(|p| p.as_str() == Some("max_tokens")))
        .unwrap_or(false)
}

#[async_trait]
impl Provider for KiloProvider {
    fn id(&self) -> &'static str {
        "kilo"
    }

    fn name(&self) -> &'static str {
        "Kilo Gateway"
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
                    .filter(|m| is_free_model(m))
                    .filter_map(|m| {
                        let id = m.get("id")?.as_str()?.to_string();
                        let context = m.get("context_length").and_then(Value::as_u64).map(|v| v as u32);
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
                            note: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        models.sort_by(|a, b| {
            let rank = |id: &str| if id == DEFAULT_MODEL { 0 } else { 1 };
            rank(&a.id).cmp(&rank(&b.id)).then_with(|| a.id.cmp(&b.id))
        });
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
    use serde_json::json;

    #[test]
    fn only_free_chat_models_are_listed() {
        let paid = json!({"id": "openai/gpt-expensive", "isFree": false, "supported_parameters": ["max_tokens"]});
        let tool_only = json!({"id": "scaledown/toolcall:free", "isFree": true, "supported_parameters": ["tools"]});
        let alias = json!({"id": "~z-ai/glm-latest:free", "isFree": true, "supported_parameters": ["max_tokens"]});
        let free = json!({"id": "kilo-auto/free", "isFree": true, "supported_parameters": ["max_tokens"]});
        assert!(!is_free_model(&paid));
        assert!(!is_free_model(&tool_only));
        assert!(!is_free_model(&alias));
        assert!(is_free_model(&free));
    }
}
