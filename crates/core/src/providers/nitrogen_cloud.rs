use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::openai_compat::{build_body, fetch_json, stream_chat};
use super::Provider;
use crate::error::CoreError;
use crate::types::{provider_preset, ChatRequest, ImportedProvider, ModelInfo, StreamEvent};

pub const DEFAULT_BASE_URL: &str = "https://nitrogen-cloud.vercel.app/v1";
pub const DEFAULT_MODEL: &str = "nitrogen-auto";
const PROVIDER_HEADER: &str = "x-nitrogen-provider";
const NOTE: &str = "Nitrogen's public cloud gateway. It serves Hugging Face models through Hugging Face Inference Providers and a free Hugging Face Spaces quota, self-imported models shared in the Nitrogen pool, and providers you import into Nitrogen. Prompts pass through the gateway to the model host.";
const AUTO_NOTE: &str = "Automatic: uses Hugging Face Inference Providers when a token is available, then the free Hugging Face Spaces quota, then self-imported models shared in the Nitrogen pool. Hugging Face models need HF_TOKEN or a Hugging Face login on this computer.";

pub struct NitrogenCloudProvider {
    client: Client,
    base_url: String,
    api_key: Option<String>,
    hf_token: Option<String>,
    imported: Arc<RwLock<Vec<ImportedProvider>>>,
}

fn clean_token(raw: &str) -> Option<String> {
    let token = raw.trim();
    if token.len() < 8 || token.len() > 256 {
        return None;
    }
    if !token.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return None;
    }
    Some(token.to_string())
}

/// The x-nitrogen-provider header for an imported provider. The gateway only accepts
/// preset ids from its fixed allowlist, so the client never sends a base URL.
pub fn imported_provider_header(preset: &str, api_key: &str) -> Result<String, CoreError> {
    let definition = provider_preset(preset)
        .ok_or_else(|| CoreError::InvalidInput(format!("Unknown provider “{preset}”.")))?;
    let key = api_key.trim();
    if key.len() > 512 || !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(CoreError::InvalidInput(
            "Enter a valid provider API key (printable ASCII, no spaces, up to 512 characters).".to_string(),
        ));
    }
    if definition.requires_key && key.is_empty() {
        return Err(CoreError::InvalidInput(format!("{} needs an API key.", definition.name)));
    }
    Ok(json!({ "preset": definition.id, "apiKey": key }).to_string())
}

/// The Hugging Face token this computer already has: HF_TOKEN or HUGGINGFACE_HUB_TOKEN
/// from the environment, then the token saved by `hf auth login`.
fn discover_hf_token() -> Option<String> {
    for key in ["HF_TOKEN", "HUGGINGFACE_HUB_TOKEN"] {
        if let Ok(value) = std::env::var(key) {
            if let Some(token) = clean_token(&value) {
                return Some(token);
            }
        }
    }
    // Windows sets USERPROFILE rather than HOME, so check both.
    let root = std::env::var_os("HF_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".cache").join("huggingface"))
        })?;
    let raw = std::fs::read_to_string(root.join("token")).ok()?;
    clean_token(&raw)
}

impl NitrogenCloudProvider {
    pub fn new(client: Client) -> Self {
        let base_url = std::env::var("NITROGEN_CLOUD_URL")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        let api_key = std::env::var("NITROGEN_CLOUD_KEY")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        Self {
            client,
            base_url,
            api_key,
            hf_token: discover_hf_token(),
            imported: Arc::new(RwLock::new(Vec::new())),
        }
    }

    pub fn with_base_url(client: Client, base_url: impl Into<String>) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: None,
            hf_token: None,
            imported: Arc::new(RwLock::new(Vec::new())),
        }
    }

    pub fn with_base_url_and_token(client: Client, base_url: impl Into<String>, token: &str) -> Self {
        Self {
            hf_token: clean_token(token),
            ..Self::with_base_url(client, base_url)
        }
    }

    /// Production constructor: shares the imported provider list with the running app.
    pub fn with_imported(client: Client, imported: Arc<RwLock<Vec<ImportedProvider>>>) -> Self {
        Self { imported, ..Self::new(client) }
    }

    /// Test seam: base URL plus a shared imported provider list.
    pub fn with_base_url_and_imported(
        client: Client,
        base_url: impl Into<String>,
        imported: Arc<RwLock<Vec<ImportedProvider>>>,
    ) -> Self {
        Self { imported, ..Self::with_base_url(client, base_url) }
    }

    /// Uses `<app-data>/cloud.key` when NITROGEN_CLOUD_KEY is unset (a GUI-launched app has no
    /// environment). The key must be 16–256 visible ASCII bytes; anything else is ignored and
    /// never logged.
    pub fn with_key_file(mut self, path: &std::path::Path) -> Self {
        if self.api_key.is_some() {
            return self;
        }
        let Ok(raw) = std::fs::read_to_string(path) else {
            return self;
        };
        let key = raw.trim();
        if key.len() >= 16 && key.len() <= 256 && key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            self.api_key = Some(key.to_string());
        }
        self
    }

    /// Checks that Nitrogen Cloud can list models for this imported provider and key.
    pub async fn probe_imported(&self, preset: &str, api_key: &str) -> Result<usize, CoreError> {
        let definition = provider_preset(preset)
            .ok_or_else(|| CoreError::InvalidInput(format!("Unknown provider “{preset}”.")))?;
        let header = imported_provider_header(preset, api_key)?;
        let url = format!("{}/models", self.base_url);
        let value = fetch_json(
            &self.client,
            &url,
            self.api_key.as_deref(),
            &[(PROVIDER_HEADER, header.as_str())],
            self.name(),
        )
        .await?;
        let prefix = format!("imported:{}:", definition.id);
        let count = value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| {
                        item.get("id")
                            .and_then(Value::as_str)
                            .map(|id| id.starts_with(&prefix))
                            .unwrap_or(false)
                    })
                    .count()
            })
            .unwrap_or(0);
        if count == 0 {
            return Err(CoreError::Provider {
                provider: "Nitrogen Cloud".to_string(),
                message: format!(
                    "{} returned no models through Nitrogen Cloud. Check the API key, or try again later.",
                    definition.name
                ),
            });
        }
        Ok(count)
    }
}

fn catalog_model(value: &Value) -> Option<ModelInfo> {
    if value.get("free").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let id = value.get("id")?.as_str()?.trim().to_string();
    if id.is_empty() || id == DEFAULT_MODEL {
        return None;
    }
    let hosted = value
        .get("provider_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("a hosted backend");
    let base_note = value
        .get("note")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|note| !note.is_empty());
    let note = match base_note {
        Some(text) => format!("Via Nitrogen Cloud · {hosted}: {text}"),
        None => format!("Via Nitrogen Cloud · {hosted}"),
    };
    Some(ModelInfo {
        id,
        provider: "nitrogen-cloud".to_string(),
        provider_name: "Nitrogen Cloud".to_string(),
        context_length: value.get("context_length").and_then(Value::as_u64).map(|v| v.min(u32::MAX as u64) as u32),
        max_output_tokens: value
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .map(|v| v.min(u32::MAX as u64) as u32),
        online_workers: value.get("online_workers").and_then(Value::as_u64).map(|v| v.min(u32::MAX as u64) as u32),
        queued: value.get("queued").and_then(Value::as_u64).map(|v| v.min(u32::MAX as u64) as u32),
        free: true,
        note: Some(note),
    })
}

#[async_trait]
impl Provider for NitrogenCloudProvider {
    fn id(&self) -> &'static str {
        "nitrogen-cloud"
    }

    fn name(&self) -> &'static str {
        "Nitrogen Cloud"
    }

    fn default_model(&self) -> &'static str {
        DEFAULT_MODEL
    }

    fn note(&self) -> &'static str {
        NOTE
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError> {
        let url = format!("{}/models", self.base_url);
        let value = fetch_json(&self.client, &url, self.api_key.as_deref(), &[], self.name()).await?;
        let mut models = vec![ModelInfo {
            id: DEFAULT_MODEL.to_string(),
            provider: self.id().to_string(),
            provider_name: self.name().to_string(),
            context_length: None,
            max_output_tokens: None,
            online_workers: None,
            queued: None,
            free: true,
            note: Some(AUTO_NOTE.to_string()),
        }];
        if let Some(items) = value.get("data").and_then(Value::as_array) {
            for item in items {
                let Some(model) = catalog_model(item) else {
                    continue;
                };
                if models.iter().any(|existing| existing.id == model.id) {
                    continue;
                }
                models.push(model);
            }
        }
        // Imported providers: one catalog request per provider, carrying only that
        // provider's header. Failures are skipped so one bad key never hides the rest.
        let imported = self
            .imported
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for provider in imported {
            let Ok(header) = imported_provider_header(&provider.preset, &provider.api_key) else {
                continue;
            };
            let prefix = format!("imported:{}:", provider.preset);
            match fetch_json(
                &self.client,
                &url,
                self.api_key.as_deref(),
                &[(PROVIDER_HEADER, header.as_str())],
                self.name(),
            )
            .await
            {
                Ok(value) => {
                    if let Some(items) = value.get("data").and_then(Value::as_array) {
                        for item in items {
                            let Some(model) = catalog_model(item) else {
                                continue;
                            };
                            if !model.id.starts_with(&prefix) {
                                continue;
                            }
                            if models.iter().any(|existing| existing.id == model.id) {
                                continue;
                            }
                            models.push(model);
                        }
                    }
                }
                Err(err) => {
                    let safe_error = if provider.api_key.len() >= 4 {
                        err.to_string().replace(&provider.api_key, "[redacted]")
                    } else {
                        err.to_string()
                    };
                    tracing::warn!(provider = %provider.preset, error = %safe_error, "imported provider catalog failed");
                }
            }
        }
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
        // Imported models send only the provider header; Hugging Face models send only
        // the Hugging Face token. The two credentials never travel together.
        let mut headers: Vec<(&str, &str)> = Vec::new();
        let imported_header = if let Some(rest) = model.strip_prefix("imported:") {
            let preset = rest.split(':').next().unwrap_or("").to_ascii_lowercase();
            let configured = {
                let listed = self.imported.read().unwrap_or_else(|poisoned| poisoned.into_inner());
                listed.iter().find(|provider| provider.preset == preset).cloned()
            };
            let Some(provider) = configured else {
                return Err(CoreError::InvalidInput(format!(
                    "The imported provider “{preset}” is not configured on this computer. Import it in Providers, then pick its model again."
                )));
            };
            Some(imported_provider_header(&provider.preset, &provider.api_key)?)
        } else {
            None
        };
        match imported_header.as_deref() {
            Some(header) => headers.push((PROVIDER_HEADER, header)),
            None => {
                if let Some(token) = self.hf_token.as_deref() {
                    headers.push(("x-hf-token", token));
                }
            }
        }
        stream_chat(
            &self.client,
            &url,
            self.api_key.as_deref(),
            &headers,
            self.id(),
            self.name(),
            model,
            body,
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
    fn catalog_entries_keep_gateway_metadata_and_skip_paid_models() {
        let model = catalog_model(&json!({
            "id": "Qwen/Qwen3-8B",
            "provider": "hf",
            "provider_name": "Hugging Face Inference Providers",
            "context_length": 65536,
            "max_output_tokens": 8192,
            "free": true,
            "note": "Uses your Hugging Face credits."
        }))
        .unwrap();
        assert_eq!(model.id, "Qwen/Qwen3-8B");
        assert_eq!(model.provider, "nitrogen-cloud");
        assert_eq!(model.provider_name, "Nitrogen Cloud");
        assert_eq!(model.context_length, Some(65536));
        assert_eq!(model.max_output_tokens, Some(8192));
        assert!(model.note.unwrap().contains("Via Nitrogen Cloud · Hugging Face Inference Providers"));

        let local = catalog_model(&json!({
            "id": "local:my-finetune",
            "provider": "pool",
            "provider_name": "Nitrogen Pool",
            "free": true,
            "note": "Self-imported model."
        }))
        .unwrap();
        assert_eq!(local.id, "local:my-finetune");
        assert!(local.note.unwrap().contains("Nitrogen Pool"));

        let imported = catalog_model(&json!({
            "id": "imported:pollinations:openai-fast",
            "provider": "imported:pollinations",
            "provider_name": "Pollinations (free)",
            "free": true,
            "note": "Free anonymous tier."
        }))
        .unwrap();
        assert_eq!(imported.id, "imported:pollinations:openai-fast");
        assert!(imported.note.unwrap().contains("Via Nitrogen Cloud · Pollinations (free)"));

        assert!(catalog_model(&json!({"id": "paid/model", "provider_name": "Paid", "free": false})).is_none());
        assert!(catalog_model(&json!({"id": "nitrogen-auto"})).is_none());
    }

    #[test]
    fn imported_provider_header_uses_only_known_presets_and_clean_keys() {
        assert_eq!(
            imported_provider_header("pollinations", "").unwrap(),
            r#"{"apiKey":"","preset":"pollinations"}"#
        );
        let header = imported_provider_header("openrouter", "  sk-test_123456  ").unwrap();
        assert!(header.contains(r#""preset":"openrouter""#));
        assert!(header.contains(r#""apiKey":"sk-test_123456""#));
        assert!(imported_provider_header("openrouter", "").is_err());
        assert!(imported_provider_header("openrouter", "bad key").is_err());
        assert!(imported_provider_header("openrouter", "bad\nkey").is_err());
        assert!(imported_provider_header("unknown", "sk-test-123456").is_err());
    }

    #[test]
    fn key_file_is_used_only_when_valid_and_no_env_key_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cloud.key");
        let provider = NitrogenCloudProvider::with_base_url(Client::new(), "http://127.0.0.1:1").with_key_file(&path);
        assert_eq!(provider.api_key, None);
        std::fs::write(&path, "short-key").unwrap();
        let provider = NitrogenCloudProvider::with_base_url(Client::new(), "http://127.0.0.1:1").with_key_file(&path);
        assert_eq!(provider.api_key, None);
        std::fs::write(&path, "  cloud-gateway-key-0123456789 \n").unwrap();
        let provider = NitrogenCloudProvider::with_base_url(Client::new(), "http://127.0.0.1:1").with_key_file(&path);
        assert_eq!(provider.api_key.as_deref(), Some("cloud-gateway-key-0123456789"));
        // An env key (NITROGEN_CLOUD_KEY) wins over the file.
        let mut from_env = NitrogenCloudProvider::with_base_url(Client::new(), "http://127.0.0.1:1");
        from_env.api_key = Some("env-key-0123456789".to_string());
        let kept = from_env.with_key_file(&path);
        assert_eq!(kept.api_key.as_deref(), Some("env-key-0123456789"));
    }

    #[test]
    fn token_cleanup_rejects_header_breakouts_and_short_values() {
        assert_eq!(clean_token("  hf_abcdefgh12345678 \n"), Some("hf_abcdefgh12345678".to_string()));
        assert_eq!(clean_token("short"), None);
        assert_eq!(clean_token("hf_token\r\nX-Evil: 1"), None);
        assert_eq!(clean_token("hf token with spaces"), None);
        assert_eq!(clean_token(&"a".repeat(300)), None);
    }
}
