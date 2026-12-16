//! Pure serializable types shared by the core engine, the Tauri shell and the WASM UI.
//! Keep this crate free of network, filesystem and inference dependencies so it compiles to wasm32.

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    RateLimited,
    Busy,
    Timeout,
    Network,
    ModelNotFound,
    Auth,
    ProviderError,
    Unsupported,
    Cancelled,
    Local,
    InvalidInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Role::System),
            "user" => Some(Role::User),
            "assistant" => Some(Role::Assistant),
            "tool" => Some(Role::Tool),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MessageMeta {
    pub provider: String,
    pub provider_name: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u32>,
    #[serde(default)]
    pub tokens_estimated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<MessageMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into(), meta: None, tool_calls: Vec::new(), tool_call_id: None }
    }

    pub fn with_tool_calls(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self { tool_calls, ..Self::new(Role::Assistant, content) }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { tool_call_id: Some(tool_call_id.into()), ..Self::new(Role::Tool, content) }
    }
}

/// JSON-schema function tool advertised to an OpenAI-compatible model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sampling {
    pub temperature: f32,
    pub top_p: f32,
    pub max_tokens: u32,
}

impl Default for Sampling {
    fn default() -> Self {
        // 0 means "no limit from Nitrogen": cloud requests omit max_tokens and the model decides.
        Self { temperature: 0.7, top_p: 0.9, max_tokens: 0 }
    }
}

impl Sampling {
    pub fn clamped(&self) -> Self {
        Self {
            temperature: if self.temperature.is_finite() { self.temperature.clamp(0.0, 2.0) } else { 0.7 },
            top_p: if self.top_p.is_finite() { self.top_p.clamp(0.05, 1.0) } else { 0.9 },
            max_tokens: if self.max_tokens == 0 { 0 } else { self.max_tokens.max(1) },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub sampling: Sampling,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
}

impl ChatRequest {
    pub fn wire_messages(&self) -> Vec<WireMessage> {
        self.messages
            .iter()
            .filter(|m| {
                !m.content.is_empty()
                    || m.role == Role::System
                    || m.role == Role::Tool
                    || !m.tool_calls.is_empty()
            })
            .map(|m| WireMessage { role: m.role, content: m.content.clone() })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireMessage {
    pub role: Role,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Auto,
    Cloud { provider: String, model: String },
    Local { model: String },
}

impl Default for Target {
    fn default() -> Self {
        Target::Auto
    }
}

impl Target {
    pub fn is_local(&self) -> bool {
        matches!(self, Target::Local { .. })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub provider: String,
    pub provider_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online_workers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<u32>,
    pub free: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub id: String,
    pub name: String,
    pub default_model: String,
    pub note: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub model_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub providers: Vec<ProviderStatus>,
    pub models: Vec<ModelInfo>,
    pub fetched_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudMatch {
    pub provider: String,
    pub provider_name: String,
    pub model: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Meta {
        provider: String,
        provider_name: String,
        model: String,
    },
    Queue {
        position: u32,
        eta_secs: Option<u32>,
    },
    Status {
        stage: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<f32>,
    },
    Delta {
        text: String,
    },
    /// Complete tool calls accumulated from one model response.
    ToolCalls {
        calls: Vec<ToolCall>,
    },
    /// One executed agent tool step, for live activity and the saved turn metadata.
    Tool {
        name: String,
        arguments: String,
        output: String,
        ok: bool,
    },
    Done {
        provider: String,
        provider_name: String,
        model: String,
        finish_reason: Option<String>,
        usage: Option<Usage>,
        output_tokens_est: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfModelSummary {
    pub id: String,
    pub downloads: u64,
    pub likes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_tag: Option<String>,
    pub gated: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfFileInfo {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfResolution {
    pub repo_id: String,
    pub gated: bool,
    pub downloads: u64,
    pub likes: u64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub gguf_files: Vec<HfFileInfo>,
    #[serde(default)]
    pub safetensors_files: Vec<HfFileInfo>,
    pub has_tokenizer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_match: Option<CloudMatch>,
    pub can_run_local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_size_bytes: Option<u64>,
    pub local_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteFailure {
    pub provider: String,
    pub provider_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub kind: FailureKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatError {
    pub kind: FailureKind,
    pub message: String,
    pub attempts: Vec<RouteFailure>,
    pub can_run_local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemePref,
    pub target: Target,
    pub sampling: Sampling,
    pub endpoint_enabled: bool,
    pub endpoint_port: u16,
    pub last_chat_id: Option<String>,
    /// Agent mode runs a cloud model with local workspace tools, skills and Composio integrations.
    pub agent_enabled: bool,
    pub agent_workspace: Option<String>,
    /// File writes are off until the user explicitly enables them; reads stay inside the workspace.
    pub agent_allow_writes: bool,
    /// When false, Composio tools that can change external data are refused.
    pub agent_allow_external_actions: bool,
    pub enabled_skills: Vec<String>,
    pub composio_enabled: bool,
    pub composio_toolkits: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            target: Target::Auto,
            sampling: Sampling::default(),
            endpoint_enabled: false,
            endpoint_port: 11435,
            last_chat_id: None,
            agent_enabled: false,
            agent_workspace: None,
            agent_allow_writes: false,
            agent_allow_external_actions: false,
            enabled_skills: Vec::new(),
            composio_enabled: false,
            composio_toolkits: Vec::new(),
        }
    }
}

impl Settings {
    pub fn sanitized(&self) -> Self {
        let mut next = self.clone();
        next.sampling = self.sampling.clamped();
        if next.endpoint_port < 1024 {
            next.endpoint_port = 11435;
        }
        // Agent mode needs a cloud model; local targets are plain chat only.
        if next.target.is_local() {
            next.agent_enabled = false;
        }
        next.agent_workspace = next
            .agent_workspace
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty() && path.len() <= 4096);
        let clean_list = |items: Vec<String>| {
            let mut out = Vec::new();
            for item in items {
                let item = item.trim().to_string();
                if !item.is_empty() && item.len() <= 64 && !out.contains(&item) {
                    out.push(item);
                }
            }
            out.truncate(100);
            out
        };
        next.enabled_skills = clean_list(next.enabled_skills);
        next.composio_toolkits = clean_list(next.composio_toolkits);
        next
    }
}

/// A SKILL.md-compatible instruction set stored in the app data folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    #[serde(default)]
    pub builtin: bool,
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn title_from_prompt(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "New thread".to_string();
    }
    let mut title: String = collapsed.chars().take(60).collect();
    if collapsed.chars().count() > 60 {
        title = title.trim_end().to_string();
        title.push('…');
    }
    title
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<ChatMessage>,
}

impl Chat {
    pub fn new(title: impl Into<String>) -> Self {
        let now = now_iso();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.into(),
            created_at: now.clone(),
            updated_at: now,
            messages: Vec::new(),
        }
    }
}
