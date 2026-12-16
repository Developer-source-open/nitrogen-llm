use async_trait::async_trait;
use reqwest::Client;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::CoreError;
use crate::types::{ChatRequest, ModelInfo, StreamEvent};

pub mod aihorde;
pub mod kilo;
pub mod openai_compat;
pub mod ovh;

pub use aihorde::AiHordeProvider;
pub use kilo::KiloProvider;
pub use ovh::OvhProvider;

/// One cloud route. The rest of the app only knows this interface, so a dead provider
/// can be replaced or reordered without touching the UI or local engine.
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn default_model(&self) -> &'static str;
    /// Honest operator-stated limits and caveats shown in the UI.
    fn note(&self) -> &'static str;
    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError>;
    async fn chat(
        &self,
        model: &str,
        request: &ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), CoreError>;
}

pub fn builtin_providers(client: &Client) -> Vec<std::sync::Arc<dyn Provider>> {
    vec![
        std::sync::Arc::new(KiloProvider::new(client.clone())),
        std::sync::Arc::new(OvhProvider::new(client.clone())),
        std::sync::Arc::new(AiHordeProvider::new(client.clone())),
    ]
}
