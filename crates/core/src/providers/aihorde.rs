use async_trait::async_trait;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::openai_compat::{build_body, fetch_json, stream_chat, QueueComments};
use super::Provider;
use crate::error::CoreError;
use crate::types::{ChatRequest, ModelInfo, StreamEvent};

const BASE_URL: &str = "https://oai.aihorde.net/v1";
const DEFAULT_MODEL: &str = "koboldcpp/Llama-3.2-3B-Instruct";
/// Public anonymous key from AI Horde's documentation. It is not a secret or an account.
const ANON_KEY: &str = "0000000000";
const NOTE: &str = "Volunteer-run workers. Anonymous requests get the lowest queue priority, so waits can be long. Models come and go as workers come online.";

pub struct AiHordeProvider {
    client: Client,
    base_url: String,
}

impl AiHordeProvider {
    pub fn new(client: Client) -> Self {
        Self { client, base_url: BASE_URL.to_string() }
    }

    pub fn with_base_url(client: Client, base_url: impl Into<String>) -> Self {
        Self { client, base_url: base_url.into().trim_end_matches('/').to_string() }
    }
}

#[async_trait]
impl Provider for AiHordeProvider {
    fn id(&self) -> &'static str {
        "aihorde"
    }

    fn name(&self) -> &'static str {
        "AI Horde"
    }

    fn default_model(&self) -> &'static str {
        DEFAULT_MODEL
    }

    fn note(&self) -> &'static str {
        NOTE
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError> {
        let url = format!("{}/models", self.base_url);
        let value = fetch_json(&self.client, &url, Some(ANON_KEY), self.name()).await?;
        let mut models: Vec<ModelInfo> = value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| {
                        let id = m.get("id")?.as_str()?.to_string();
                        // The OAI front does not serve `:` variants.
                        if id.contains(':') {
                            return None;
                        }
                        let horde = m.get("x_horde");
                        let workers = horde.and_then(|h| h.get("workers")).and_then(Value::as_u64).map(|v| v as u32);
                        if workers == Some(0) {
                            return None;
                        }
                        let queued = horde
                            .and_then(|h| h.get("queued"))
                            .and_then(Value::as_f64)
                            .map(|v| v.round().max(0.0) as u32);
                        let context = m.get("context_length").and_then(Value::as_u64).map(|v| v as u32);
                        let max_out = m
                            .get("top_provider")
                            .and_then(|p| p.get("max_completion_tokens"))
                            .and_then(Value::as_u64)
                            .map(|v| v as u32);
                        Some(ModelInfo {
                            id,
                            provider: "aihorde".to_string(),
                            provider_name: "AI Horde".to_string(),
                            context_length: context,
                            max_output_tokens: max_out,
                            online_workers: workers,
                            queued,
                            free: true,
                            note: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        models.sort_by(|a, b| {
            let qa = a.queued.unwrap_or(u32::MAX);
            let qb = b.queued.unwrap_or(u32::MAX);
            qa.cmp(&qb)
                .then_with(|| b.online_workers.unwrap_or(0).cmp(&a.online_workers.unwrap_or(0)))
                .then_with(|| a.id.cmp(&b.id))
        });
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
        // Wait mode lets the Horde stream queue comments; the UI surfaces the queue position
        // and offers the local fallback instead of silently switching.
        let extra = json!({
            "horde": {
                "availability_mode": "wait",
                "include_reasoning": false
            }
        });
        let body = build_body(model, request, Some(extra));
        stream_chat(
            &self.client,
            &url,
            Some(ANON_KEY),
            self.id(),
            self.name(),
            model,
            body,
            QueueComments::AiHorde,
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
    fn anonymous_key_is_the_documented_placeholder() {
        assert_eq!(ANON_KEY.len(), 10);
        assert!(ANON_KEY.chars().all(|c| c == '0'));
    }
}
