use nitrogen_types::{Chat, ChatError, MessageMeta, Settings, StreamEvent};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ChatSummaryDto {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EndpointStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub url: Option<String>,
    pub error: Option<String>,
}

impl Default for EndpointStatus {
    fn default() -> Self {
        Self { enabled: false, running: false, port: 11435, url: None, error: None }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Bootstrap {
    pub settings: Settings,
    pub chats: Vec<ChatSummaryDto>,
    pub local_models: Vec<ModelEntry>,
    pub device_name: String,
    pub data_dir: String,
    pub version: String,
    pub platform: String,
    pub endpoint: EndpointStatus,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SettingsResult {
    pub settings: Settings,
    pub endpoint: EndpointStatus,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ImportedProviderDto {
    pub preset: String,
    pub name: String,
    pub has_key: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportResult {
    pub model: ModelEntry,
    pub local_models: Vec<ModelEntry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct StreamStart {
    pub run_id: String,
    pub chat: Chat,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PollResult {
    pub run_id: String,
    pub chat_id: String,
    pub events: Vec<StreamEvent>,
    pub next: u64,
    pub finished: bool,
    pub error: Option<ChatError>,
    pub cancelled: bool,
    pub saved_chat: Option<Chat>,
    pub final_meta: Option<MessageMeta>,
    pub latency_ms: Option<u64>,
    pub first_token_ms: Option<u64>,
    pub save_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DropEventDto {
    Enter { paths: Vec<String> },
    Over,
    Drop { paths: Vec<String> },
    Leave,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ConnectedAccountDto {
    pub id: String,
    pub toolkit: String,
    pub status: String,
    #[serde(default)]
    pub alias: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ComposioStatusDto {
    pub has_key: bool,
    pub accounts: Vec<ConnectedAccountDto>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ComposioToolkitDto {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub tools_count: u64,
    pub no_auth: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ConnectLinkDto {
    pub toolkit: String,
    pub redirect_url: String,
    pub expires_at: String,
}

/// Display-only subset of the core `ModelEntry`; unknown fields are ignored.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub format: String,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub runnable: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub architecture: Option<String>,
    #[serde(default)]
    pub weights_files: Vec<String>,
}

