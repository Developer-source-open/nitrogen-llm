#![allow(dead_code)]

use std::sync::Arc;

use async_trait::async_trait;
use nitrogen_core::error::CoreError;
use nitrogen_core::providers::Provider;
use nitrogen_core::types::{ChatRequest, ModelInfo, StreamEvent};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub enum MockMode {
    Ok,
    FailBefore,
    FailAfterPartial,
    Slow,
}

pub struct MockProvider {
    pub id: &'static str,
    pub name: &'static str,
    pub model: &'static str,
    pub mode: MockMode,
}

impl MockProvider {
    pub fn ok(id: &'static str, name: &'static str, model: &'static str) -> Arc<dyn Provider> {
        Arc::new(Self { id, name, model, mode: MockMode::Ok })
    }

    pub fn failing(id: &'static str, name: &'static str, model: &'static str) -> Arc<dyn Provider> {
        Arc::new(Self { id, name, model, mode: MockMode::FailBefore })
    }

    pub fn slow(id: &'static str, name: &'static str, model: &'static str) -> Arc<dyn Provider> {
        Arc::new(Self { id, name, model, mode: MockMode::Slow })
    }
}

#[async_trait]
impl Provider for MockProvider {
    fn id(&self) -> &'static str {
        self.id
    }

    fn name(&self) -> &'static str {
        self.name
    }

    fn default_model(&self) -> &'static str {
        self.model
    }

    fn note(&self) -> &'static str {
        "Test route. No network is used."
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError> {
        Ok(vec![ModelInfo {
            id: self.model.to_string(),
            provider: self.id.to_string(),
            provider_name: self.name.to_string(),
            context_length: Some(8192),
            max_output_tokens: Some(256),
            online_workers: None,
            queued: None,
            free: true,
            note: None,
        }])
    }

    async fn chat(
        &self,
        model: &str,
        request: &ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), CoreError> {
        let last_user = request
            .messages
            .iter()
            .rev()
            .find(|m| m.role == nitrogen_core::types::Role::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();
        match self.mode {
            MockMode::FailBefore => Err(CoreError::RateLimited {
                provider: self.name.to_string(),
                message: "mock anon limit".to_string(),
                retry_after_secs: Some(3),
            }),
            MockMode::FailAfterPartial => {
                tx.send(StreamEvent::Delta { text: "partial ".to_string() })
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                Err(CoreError::Network(format!("{}: mock connection dropped", self.name)))
            }
            MockMode::Slow => {
                tx.send(StreamEvent::Delta { text: "one ".to_string() })
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                tokio::select! {
                    _ = cancel.cancelled() => return Err(CoreError::Cancelled),
                    _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                }
                tx.send(StreamEvent::Delta { text: "two".to_string() })
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                tx.send(StreamEvent::Done {
                    provider: self.id.to_string(),
                    provider_name: self.name.to_string(),
                    model: model.to_string(),
                    finish_reason: Some("stop".to_string()),
                    usage: Some(nitrogen_core::types::Usage {
                        prompt_tokens: Some(4),
                        completion_tokens: Some(2),
                        total_tokens: Some(6),
                    }),
                    output_tokens_est: 2,
                })
                .await
                .map_err(|_| CoreError::Cancelled)?;
                Ok(())
            }
            MockMode::Ok => {
                let text = format!("{} via {}: {last_user}", self.model, self.name);
                let tokens = (text.chars().count() as u32).div_ceil(4);
                tx.send(StreamEvent::Queue { position: 0, eta_secs: None })
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                tx.send(StreamEvent::Delta { text })
                    .await
                    .map_err(|_| CoreError::Cancelled)?;
                tx.send(StreamEvent::Done {
                    provider: self.id.to_string(),
                    provider_name: self.name.to_string(),
                    model: model.to_string(),
                    finish_reason: Some("stop".to_string()),
                    usage: Some(nitrogen_core::types::Usage {
                        prompt_tokens: Some(8),
                        completion_tokens: Some(tokens),
                        total_tokens: Some(8 + tokens),
                    }),
                    output_tokens_est: tokens,
                })
                .await
                .map_err(|_| CoreError::Cancelled)?;
                Ok(())
            }
        }
    }
}

pub async fn collect_events(mut rx: mpsc::Receiver<StreamEvent>) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    events
}
