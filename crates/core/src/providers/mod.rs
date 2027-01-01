use std::path::Path;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use reqwest::Client;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::CoreError;
use crate::types::{ChatRequest, ImportedProvider, ModelInfo, StreamEvent};

pub mod nitrogen_cloud;
pub mod openai_compat;

pub use nitrogen_cloud::NitrogenCloudProvider;

/// One cloud route. The rest of the app only knows this interface, so the model host
/// can change without touching the UI or local engine.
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

/// Nitrogen Cloud is the only cloud route in the desktop app. The gateway serves
/// Hugging Face models (including a free Spaces quota), self-imported models shared by
/// Nitrogen apps in the pool, and providers imported into Nitrogen.
pub fn builtin_providers(client: &Client, imported: Arc<RwLock<Vec<ImportedProvider>>>) -> Vec<Arc<dyn Provider>> {
    builtin_providers_with_data_dir(client, imported, None)
}

/// Like [`builtin_providers`], and reads `<app-data>/cloud.key` when the app has a data
/// directory and NITROGEN_CLOUD_KEY is unset.
pub fn builtin_providers_with_data_dir(
    client: &Client,
    imported: Arc<RwLock<Vec<ImportedProvider>>>,
    data_dir: Option<&Path>,
) -> Vec<Arc<dyn Provider>> {
    let mut cloud = NitrogenCloudProvider::with_imported(client.clone(), imported);
    if let Some(dir) = data_dir {
        cloud = cloud.with_key_file(&dir.join("cloud.key"));
    }
    vec![Arc::new(cloud)]
}
