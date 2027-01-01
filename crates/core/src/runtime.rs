use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures::future::join_all;
use reqwest::Client;
use tokio::sync::{mpsc, Mutex};
use tokio_util::sync::CancellationToken;

use crate::error::{CoreError, FailureKind};
use crate::hf::{validate_repo, HfClient};
use crate::local::LocalEngine;
use crate::providers::{builtin_providers_with_data_dir, openai_compat::http_client, NitrogenCloudProvider, Provider};
use crate::registry::{
    base_model_from_tags, builtin_entry, validate_import, ModelEntry, ModelRegistry, BUILTIN_ID,
};
use crate::store::{now_iso, DataStore};
use crate::types::*;

fn cancelled_error(attempts: Vec<RouteFailure>) -> ChatError {
    ChatError {
        kind: FailureKind::Cancelled,
        message: "Generation cancelled.".to_string(),
        attempts,
        can_run_local: false,
    }
}

fn invalid_error(message: impl Into<String>) -> ChatError {
    ChatError {
        kind: FailureKind::InvalidInput,
        message: message.into(),
        attempts: Vec::new(),
        can_run_local: false,
    }
}

async fn emit_or_cancel(tx: &mpsc::Sender<StreamEvent>, event: StreamEvent) -> Result<(), ChatError> {
    tx.send(event).await.map_err(|_| cancelled_error(Vec::new()))
}

pub struct Nitrogen {
    http: Client,
    providers: Vec<Arc<dyn Provider>>,
    hf: HfClient,
    store: DataStore,
    registry: Mutex<ModelRegistry>,
    local: LocalEngine,
    imported: Arc<RwLock<Vec<ImportedProvider>>>,
}

impl Nitrogen {
    pub fn from_os() -> Result<Self, CoreError> {
        let store = DataStore::from_os()?;
        Self::build(store, None)
    }

    pub fn with_data_dir(dir: PathBuf) -> Result<Self, CoreError> {
        let store = DataStore::at(dir)?;
        Self::build(store, None)
    }

    /// Test seam: inject alternate providers and a temporary data directory.
    pub fn with_providers(dir: PathBuf, providers: Vec<Arc<dyn Provider>>) -> Result<Self, CoreError> {
        let store = DataStore::at(dir)?;
        Self::build(store, Some(providers))
    }

    fn build(store: DataStore, providers: Option<Vec<Arc<dyn Provider>>>) -> Result<Self, CoreError> {
        let http = http_client()?;
        let imported = Arc::new(RwLock::new(store.load_imported_providers()));
        let providers = providers.unwrap_or_else(|| builtin_providers_with_data_dir(&http, imported.clone(), Some(store.root())));
        let hf = HfClient::new(http.clone(), store.models_dir());
        let registry = ModelRegistry::load(store.registry_path());
        let local = LocalEngine::new(hf.clone());
        Ok(Self {
            http,
            providers,
            hf,
            store,
            registry: Mutex::new(registry),
            local,
            imported,
        })
    }

    pub fn store(&self) -> &DataStore {
        &self.store
    }

    pub fn hf(&self) -> &HfClient {
        &self.hf
    }

    pub fn device_name(&self) -> &'static str {
        self.local.device_name()
    }

    #[allow(dead_code)]
    pub fn http(&self) -> &Client {
        &self.http
    }

    pub fn provider_ids(&self) -> Vec<String> {
        self.providers.iter().map(|p| p.id().to_string()).collect()
    }

    pub fn imported_providers(&self) -> Vec<ImportedProvider> {
        self.imported
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Remove any saved imported-provider key from an error before it is logged.
    fn redact_saved_keys(&self, message: &str) -> String {
        let mut text = message.to_string();
        for provider in self.imported_providers() {
            if provider.api_key.len() >= 4 {
                text = text.replace(&provider.api_key, "[redacted]");
            }
        }
        text
    }

    /// Imports or updates a provider after Nitrogen Cloud confirms its model catalog.
    /// The API key is stored only in the local app data folder (owner-only permissions).
    pub async fn import_provider(&self, preset_id: &str, api_key: &str) -> Result<Vec<ImportedProvider>, CoreError> {
        let preset = provider_preset(preset_id)
            .ok_or_else(|| CoreError::InvalidInput(format!("Unknown provider “{preset_id}”.")))?;
        let key = api_key.trim().to_string();
        if key.len() > 512 || !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(CoreError::InvalidInput(
                "Enter a valid provider API key (printable ASCII, no spaces, up to 512 characters).".to_string(),
            ));
        }
        if preset.requires_key && key.is_empty() {
            return Err(CoreError::InvalidInput(format!("{} needs an API key.", preset.name)));
        }
        // Verify the key and catalog through the public gateway before saving anything.
        let probe = NitrogenCloudProvider::new(self.http.clone());
        probe.probe_imported(preset.id, &key).await?;
        let mut list = self.imported_providers();
        let entry = ImportedProvider {
            preset: preset.id.to_string(),
            name: preset.name.to_string(),
            api_key: key,
        };
        if let Some(existing) = list.iter_mut().find(|provider| provider.preset == preset.id) {
            *existing = entry;
        } else {
            list.push(entry);
        }
        self.store.save_imported_providers(&list)?;
        *self.imported.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = list.clone();
        Ok(list)
    }

    pub fn remove_imported_provider(&self, preset_id: &str) -> Result<Vec<ImportedProvider>, CoreError> {
        let preset = provider_preset(preset_id)
            .ok_or_else(|| CoreError::InvalidInput(format!("Unknown provider “{preset_id}”.")))?;
        let mut list = self.imported_providers();
        list.retain(|provider| provider.preset != preset.id);
        self.store.save_imported_providers(&list)?;
        *self.imported.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = list.clone();
        Ok(list)
    }

    pub async fn catalog(&self) -> Catalog {
        let futures = self.providers.iter().map(|provider| {
            let provider = provider.clone();
            async move {
                let result = provider.list_models().await;
                (provider, result)
            }
        });
        let mut providers = Vec::new();
        let mut models = Vec::new();
        for (provider, result) in join_all(futures).await {
            match result {
                Ok(mut list) => {
                    providers.push(ProviderStatus {
                        id: provider.id().to_string(),
                        name: provider.name().to_string(),
                        default_model: provider.default_model().to_string(),
                        note: provider.note().to_string(),
                        ok: true,
                        error: None,
                        model_count: list.len(),
                    });
                    models.append(&mut list);
                }
                Err(err) => {
                    providers.push(ProviderStatus {
                        id: provider.id().to_string(),
                        name: provider.name().to_string(),
                        default_model: provider.default_model().to_string(),
                        note: provider.note().to_string(),
                        ok: false,
                        error: Some(err.to_string()),
                        model_count: 0,
                    });
                }
            }
        }
        Catalog { providers, models, fetched_at: now_iso() }
    }

    pub async fn local_models(&self) -> Vec<ModelEntry> {
        let registry = self.registry.lock().await;
        let mut all = vec![builtin_entry()];
        all.extend(registry.entries().iter().cloned());
        all
    }

    pub async fn import_model(&self, name: &str, source: &str, tokenizer: Option<&str>) -> Result<ModelEntry, CoreError> {
        let clean_name = crate::registry::validate_name(name)?;
        {
            let registry = self.registry.lock().await;
            if clean_name.eq_ignore_ascii_case(&builtin_entry().name) || registry.find_by_name(&clean_name).is_some() {
                return Err(CoreError::InvalidInput(format!(
                    "A model named “{clean_name}” already exists. Choose another name."
                )));
            }
        }
        let entry = validate_import(&self.hf, &clean_name, source, tokenizer).await?;
        let mut registry = self.registry.lock().await;
        if registry.find_by_name(&entry.name).is_some() {
            return Err(CoreError::InvalidInput(format!(
                "A model named “{}” already exists. Choose another name.",
                entry.name
            )));
        }
        registry.add(entry.clone())?;
        Ok(entry)
    }

    fn cloud_gateway(&self) -> Option<(String, String)> {
        self.providers
            .iter()
            .find(|provider| provider.id() == "nitrogen-cloud")
            .map(|provider| (provider.id().to_string(), provider.name().to_string()))
    }

    /// Find the cloud route for a registered entry. With Nitrogen Cloud present, Hugging Face repo
    /// ids go to Hugging Face Inference Providers. A self-imported file gets a cloud route when a
    /// pool host shares that imported file (`local:<name>` or `local:<id>`) or when a hosted catalog
    /// model has the same name. A pool route runs the shared imported file and wins over a hosted
    /// match, which runs the hosted model, not the local file.
    pub async fn cloud_match_for_model(&self, id: &str) -> Option<CloudMatch> {
        let entry = {
            let registry = self.registry.lock().await;
            if id == BUILTIN_ID {
                Some(builtin_entry())
            } else {
                registry.get(id).or_else(|| registry.find_by_name(id)).cloned()
            }
        }?;
        if let Some((provider, provider_name)) = self.cloud_gateway() {
            match &entry.source {
                // The gateway sends Hugging Face repo ids to Hugging Face Inference Providers.
                crate::registry::ModelSource::HuggingFace { repo } => {
                    return Some(CloudMatch { provider, provider_name, model: repo.clone() });
                }
                // Self-imported files get a cloud route from a pool host that shares the file
                // (`local:<name>` or `local:<id>`, preferred) or from a hosted model with the same name.
                crate::registry::ModelSource::Local { .. } => {
                    let catalog = self.catalog().await;
                    return cloud_match_for_entry(&entry, &catalog.models);
                }
            }
        }
        let catalog = self.catalog().await;
        cloud_match_for_entry(&entry, &catalog.models)
    }

    /// Register a Hugging Face repo for local running (used by the HF browser in Local mode).
    pub async fn register_hf_local(&self, repo_id: &str) -> Result<ModelEntry, CoreError> {
        let repo = repo_id.trim();
        validate_repo(repo)?;
        {
            let registry = self.registry.lock().await;
            if let Some(existing) = registry.entries().iter().find(|entry| {
                matches!(&entry.source, crate::registry::ModelSource::HuggingFace { repo: r } if r == repo)
            }) {
                return Ok(existing.clone());
            }
        }
        let base_name = repo.rsplit('/').next().unwrap_or(repo).to_string();
        let mut name = base_name.clone();
        {
            let registry = self.registry.lock().await;
            let builtin_name = builtin_entry().name;
            let mut suffix = 2;
            while name.eq_ignore_ascii_case(&builtin_name) || registry.find_by_name(&name).is_some() {
                name = format!("{base_name} ({suffix})");
                suffix += 1;
            }
        }
        let entry = validate_import(&self.hf, &name, repo, None).await?;
        let mut registry = self.registry.lock().await;
        registry.add(entry.clone())?;
        Ok(entry)
    }

    pub async fn delete_local_model(&self, id: &str) -> Result<(), CoreError> {
        let removed = {
            let mut registry = self.registry.lock().await;
            registry.remove(id)?
        };
        if let Some(entry) = removed {
            if matches!(entry.source, crate::registry::ModelSource::HuggingFace { .. }) {
                let dir = self.hf.model_dir(&entry.id);
                if dir.exists() {
                    tokio::fs::remove_dir_all(&dir).await.map_err(|e| {
                        CoreError::Local(format!("removed from registry, but cached files at {} could not be deleted: {e}", dir.display()))
                    })?;
                }
            }
        }
        Ok(())
    }

    async fn entry_for_local(&self, model: &str) -> Result<ModelEntry, CoreError> {
        // Registered models win over the builtin keywords, so an imported model named e.g.
        // `builtin-tune` (advertised as `local:builtin-tune`) runs its own file.
        {
            let registry = self.registry.lock().await;
            if let Some(entry) = registry.get(model).or_else(|| registry.find_by_name(model)) {
                return Ok(entry.clone());
            }
        }
        if model == BUILTIN_ID || model == "nitrogen-local" || model == "local" || model.starts_with("builtin") {
            return Ok(builtin_entry());
        }
        Err(CoreError::ModelUnavailable(format!(
            "local model “{model}” is not registered. Import it again or choose the built-in SmolLM2 fallback."
        )))
    }

    /// Resolve an OpenAI API `model` string into a route.
    pub async fn resolve_requested_model(&self, model: &str) -> Result<Target, CoreError> {
        let model = model.trim();
        if model.is_empty() || matches!(model, "nitrogen-auto" | "auto") {
            return Ok(Target::Auto);
        }
        if matches!(model, "local" | "nitrogen-local" | "builtin") {
            return Ok(Target::Local { model: BUILTIN_ID.to_string() });
        }
        if let Some(rest) = model.strip_prefix("local:").or_else(|| model.strip_prefix("local/")) {
            let entry = self.entry_for_local(rest).await?;
            return Ok(Target::Local { model: entry.id });
        }
        // With Nitrogen Cloud configured, every other model name goes to the gateway: it resolves
        // exact and normalized hosted copies, fails over across them, and reports missing backends.
        if let Some((provider, _)) = self.cloud_gateway() {
            return Ok(Target::Cloud { provider, model: model.to_string() });
        }
        let catalog = self.catalog().await;
        if let Some(found) = catalog.models.iter().find(|m| m.id == model) {
            return Ok(Target::Cloud { provider: found.provider.clone(), model: found.id.clone() });
        }
        let needle = normalize_model_name(model);
        let matches: Vec<&ModelInfo> = catalog
            .models
            .iter()
            .filter(|m| normalize_model_name(&m.id) == needle && needle.len() >= 6)
            .collect();
        if matches.len() == 1 {
            let found = matches[0];
            return Ok(Target::Cloud { provider: found.provider.clone(), model: found.id.clone() });
        }
        let entry = {
            let registry = self.registry.lock().await;
            if model == BUILTIN_ID {
                Some(builtin_entry())
            } else {
                registry.get(model).or_else(|| registry.find_by_name(model)).cloned()
            }
        };
        if let Some(entry) = entry {
            if let Some(found) = cloud_match_for_entry(&entry, &catalog.models) {
                return Ok(Target::Cloud { provider: found.provider, model: found.model });
            }
            return Err(CoreError::ModelUnavailable(format!(
                "model “{model}” is registered as a local model ({}). No cloud model matches it; use local:{} to run it on this machine, or nitrogen-auto for Nitrogen Cloud.",
                entry.name, entry.id
            )));
        }
        Err(CoreError::ModelUnavailable(format!(
            "model “{model}” is not in the live catalog. Use nitrogen-auto, local, local:<id>, or an exact catalog model id."
        )))
    }

    /// Agent mode: a cloud model runs tool rounds against local workspace tools, skills and Composio.
    /// Local targets are rejected before any weights are resolved or downloaded.
    pub async fn stream_agent(
        &self,
        target: &Target,
        request: ChatRequest,
        options: crate::agent::AgentOptions,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), ChatError> {
        crate::agent::run_agent(&self.providers, target, request, options, tx, cancel).await
    }

    pub async fn stream_chat(
        &self,
        target: &Target,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), ChatError> {
        let has_user = request.messages.iter().any(|m| m.role == Role::User && !m.content.trim().is_empty());
        if !has_user {
            return Err(invalid_error("Write a message before sending."));
        }
        let mut clean = request;
        clean.sampling = clean.sampling.clamped();
        match target {
            Target::Auto => self.stream_auto(clean, tx, cancel).await,
            Target::Cloud { provider, model } => {
                if model.trim().is_empty() {
                    return Err(invalid_error("No cloud model is selected."));
                }
                self.stream_cloud(provider, model, clean, tx, cancel).await
            }
            Target::Local { model } => self.stream_local(model, clean, tx, cancel).await,
        }
    }

    async fn stream_cloud(
        &self,
        provider_id: &str,
        model: &str,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), ChatError> {
        let Some(provider) = self.providers.iter().find(|p| p.id() == provider_id) else {
            let names: Vec<&str> = self.providers.iter().map(|p| p.id()).collect();
            return Err(invalid_error(format!(
                "Unknown provider “{provider_id}”. Available providers: {}.",
                names.join(", ")
            )));
        };
        emit_or_cancel(
            &tx,
            StreamEvent::Meta {
                provider: provider.id().to_string(),
                provider_name: provider.name().to_string(),
                model: model.to_string(),
            },
        )
        .await?;
        match provider.chat(model, &request, tx.clone(), cancel.clone()).await {
            Ok(()) => Ok(()),
            Err(err) if cancel.is_cancelled() || matches!(err, CoreError::Cancelled) => Err(cancelled_error(vec![err.failure(
                provider.id(),
                provider.name(),
                Some(model),
            )])),
            Err(err) => {
                let failure = err.failure(provider.id(), provider.name(), Some(model));
                Err(ChatError {
                    kind: err.kind(),
                    message: err.to_string(),
                    attempts: vec![failure],
                    can_run_local: true,
                })
            }
        }
    }

    async fn stream_auto(
        &self,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), ChatError> {
        let mut attempts: Vec<RouteFailure> = Vec::new();
        if self.providers.is_empty() {
            return Err(ChatError {
                kind: FailureKind::ProviderError,
                message: "No cloud providers are configured. Switch to the local runner.".to_string(),
                attempts,
                can_run_local: true,
            });
        }
        for provider in &self.providers {
            if cancel.is_cancelled() {
                return Err(cancelled_error(attempts));
            }
            let model = provider.default_model();
            if tx
                .send(StreamEvent::Meta {
                    provider: provider.id().to_string(),
                    provider_name: provider.name().to_string(),
                    model: model.to_string(),
                })
                .await
                .is_err()
            {
                return Err(cancelled_error(attempts));
            }
            let (attempt_tx, mut attempt_rx) = mpsc::channel::<StreamEvent>(64);
            let forward_tx = tx.clone();
            let saw_delta = Arc::new(AtomicBool::new(false));
            let flag = saw_delta.clone();
            let forward = tokio::spawn(async move {
                while let Some(event) = attempt_rx.recv().await {
                    if matches!(event, StreamEvent::Delta { .. }) {
                        flag.store(true, Ordering::SeqCst);
                    }
                    if forward_tx.send(event).await.is_err() {
                        break;
                    }
                }
            });
            let result = provider.chat(model, &request, attempt_tx, cancel.clone()).await;
            let _ = forward.await;
            match result {
                Ok(()) => return Ok(()),
                Err(err) if cancel.is_cancelled() || matches!(err, CoreError::Cancelled) => {
                    attempts.push(err.failure(provider.id(), provider.name(), Some(model)));
                    return Err(cancelled_error(attempts));
                }
                Err(err) => {
                    let had_output = saw_delta.load(Ordering::SeqCst);
                    let failure = err.failure(provider.id(), provider.name(), Some(model));
                    attempts.push(failure);
                    if had_output {
                        return Err(ChatError {
                            kind: err.kind(),
                            message: format!("{} stopped after partial output: {err}", provider.name()),
                            attempts,
                            can_run_local: true,
                        });
                    }
                    let safe_error = self.redact_saved_keys(&err.to_string());
                    tracing::warn!(provider = provider.id(), error = %safe_error, "auto route attempt failed; trying next provider");
                }
            }
        }
        let summary = attempts
            .iter()
            .map(|a| format!("{}: {}", a.provider_name, a.message))
            .collect::<Vec<_>>()
            .join(" | ");
        let kind = if attempts.iter().any(|a| matches!(a.kind, FailureKind::Busy | FailureKind::RateLimited)) {
            FailureKind::Busy
        } else {
            attempts.last().map(|a| a.kind).unwrap_or(FailureKind::ProviderError)
        };
        Err(ChatError {
            kind,
            message: format!("All {} cloud routes failed. {summary}", attempts.len()),
            attempts,
            can_run_local: true,
        })
    }

    async fn stream_local(
        &self,
        model: &str,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), ChatError> {
        let entry = match self.entry_for_local(model).await {
            Ok(entry) => entry,
            Err(err) => {
                return Err(ChatError {
                    kind: err.kind(),
                    message: err.to_string(),
                    attempts: Vec::new(),
                    can_run_local: false,
                })
            }
        };
        match self.local.stream_chat(entry.clone(), request, tx, cancel.clone()).await {
            Ok(()) => Ok(()),
            Err(err) if cancel.is_cancelled() || matches!(err, CoreError::Cancelled) => {
                Err(cancelled_error(vec![err.failure("local", "Local · candle", Some(&entry.name))]))
            }
            Err(err) => Err(ChatError {
                kind: err.kind(),
                message: err.to_string(),
                attempts: vec![err.failure("local", "Local · candle", Some(&entry.name))],
                can_run_local: false,
            }),
        }
    }

    pub async fn hf_search(
        &self,
        query: &str,
        gguf_only: bool,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<HfSearchPage, CoreError> {
        self.hf.search(query, gguf_only, limit, cursor).await
    }

    pub async fn hf_resolve(&self, repo_id: &str) -> Result<HfResolution, CoreError> {
        let repo = repo_id.trim();
        validate_repo(repo)?;
        let info = self.hf.repo_info(repo).await?;
        let non_chat_reason = crate::hf::hf_non_chat_reason(
            info.pipeline_tag.as_deref(),
            info.library_name.as_deref(),
            &info.tags,
            &info.architectures,
        );
        let chat_capable = non_chat_reason.is_none();
        let embedding_model = is_embedding_pipeline(info.pipeline_tag.as_deref().unwrap_or(""))
            || matches!(non_chat_reason.as_deref(), Some("sentence-transformers") | Some("embedding"));
        let cloud_match = if !chat_capable {
            None
        } else if let Some((provider, provider_name)) = self.cloud_gateway() {
            Some(CloudMatch { provider, provider_name, model: repo.to_string() })
        } else {
            let catalog = self.catalog().await;
            find_cloud_match(repo, &catalog.models)
        };
        if info.gated {
            let local_note = if chat_capable {
                "This repository is gated on Hugging Face. Anonymous downloads are disabled, and Nitrogen never asks for a token.".to_string()
            } else {
                non_chat_local_note(embedding_model, non_chat_reason.as_deref().unwrap_or("model metadata"))
            };
            return Ok(HfResolution {
                repo_id: repo.to_string(),
                gated: true,
                downloads: info.downloads,
                likes: info.likes,
                tags: info.tags,
                pipeline_tag: info.pipeline_tag.clone(),
                chat_capable,
                embedding_model,
                gguf_files: Vec::new(),
                safetensors_files: Vec::new(),
                has_tokenizer: false,
                base_model: None,
                cloud_match,
                can_run_local: false,
                local_format: None,
                local_file: None,
                local_size_bytes: None,
                local_note,
            });
        }
        let files = self.hf.repo_tree(repo).await?;
        let gguf_files: Vec<HfFileInfo> = files
            .iter()
            .filter(|f| f.path.to_ascii_lowercase().ends_with(".gguf"))
            .cloned()
            .collect();
        let safetensors_files: Vec<HfFileInfo> = files
            .iter()
            .filter(|f| f.path.to_ascii_lowercase().ends_with(".safetensors"))
            .cloned()
            .collect();
        let base_model = base_model_from_tags(&info.tags);
        let mut has_tokenizer = files.iter().any(|f| f.path == "tokenizer.json");
        if !has_tokenizer {
            if let Some(base) = &base_model {
                if validate_repo(base).is_ok() {
                    if let Ok(base_files) = self.hf.repo_tree(base).await {
                        has_tokenizer = base_files.iter().any(|f| f.path == "tokenizer.json");
                    }
                }
            }
        }
        let mut resolution = HfResolution {
            repo_id: repo.to_string(),
            gated: false,
            downloads: info.downloads,
            likes: info.likes,
            tags: info.tags,
            pipeline_tag: info.pipeline_tag.clone(),
            chat_capable,
            embedding_model,
            gguf_files,
            safetensors_files,
            has_tokenizer,
            base_model,
            cloud_match,
            can_run_local: false,
            local_format: None,
            local_file: None,
            local_size_bytes: None,
            local_note: String::new(),
        };
        if let Some(chosen) = crate::registry::select_gguf_file(&resolution.gguf_files) {
            resolution.local_format = Some("gguf".to_string());
            resolution.local_file = Some(chosen.path.clone());
            resolution.local_size_bytes = chosen.size;
            if has_tokenizer {
                resolution.can_run_local = true;
                resolution.local_note = format!(
                    "Local mode can download {} ({}) and run it in-process with candle.",
                    chosen.path,
                    fmt_size(chosen.size)
                );
            } else {
                resolution.local_note = "This repo has GGUF weights but no tokenizer.json and no base_model tokenizer, so the local runner needs a tokenizer repo. Use Import model and enter one.".to_string();
            }
        } else if !resolution.safetensors_files.is_empty() {
            let config_file = files.iter().find(|f| f.path == "config.json");
            match config_file {
                None => {
                    resolution.local_note = "This repo has safetensors weights but no config.json, so the local runner cannot read its architecture.".to_string();
                }
                Some(config_file) => match self.hf.get_text(repo, &config_file.path).await {
                    Ok(text) => {
                        let model_type = serde_json::from_str::<serde_json::Value>(&text)
                            .ok()
                            .and_then(|v| v.get("model_type").and_then(|m| m.as_str()).map(str::to_string))
                            .unwrap_or_default();
                        if model_type == "llama" && has_tokenizer {
                            let total: u64 = resolution.safetensors_files.iter().filter_map(|f| f.size).sum();
                            resolution.can_run_local = true;
                            resolution.local_format = Some("safetensors".to_string());
                            resolution.local_size_bytes = if total > 0 { Some(total) } else { None };
                            resolution.local_note = format!(
                                "Local mode can download {} safetensors file(s) ({}) and run this Llama checkpoint in-process with candle.",
                                resolution.safetensors_files.len(),
                                fmt_size(Some(total))
                            );
                        } else if model_type != "llama" {
                            resolution.local_note = format!(
                                "Local mode supports Llama safetensors only; this config declares “{}”. A GGUF build of the model may work through Import model.",
                                if model_type.is_empty() { "unknown" } else { &model_type }
                            );
                        } else {
                            resolution.local_note = "This repo has no tokenizer.json and no base_model tokenizer, so the local runner needs a tokenizer repo. Use Import model and enter one.".to_string();
                        }
                    }
                    Err(err) => resolution.local_note = format!("Could not read config.json: {err}"),
                },
            }
        } else if resolution.gguf_files.is_empty() {
            resolution.local_note = "This repository has no .gguf or .safetensors weights that Nitrogen can run.".to_string();
        } else {
            resolution.local_note = "This repo only has split GGUF shards or multimodal projector files; the in-process loader reads one GGUF file.".to_string();
        }
        if let Some(reason) = &non_chat_reason {
            resolution.can_run_local = false;
            resolution.local_format = None;
            resolution.local_file = None;
            resolution.local_size_bytes = None;
            resolution.local_note = non_chat_local_note(embedding_model, reason);
        }
        Ok(resolution)
    }
}

fn non_chat_local_note(embedding: bool, reason: &str) -> String {
    let kind = if embedding { "an embedding model" } else { "not a chat model" };
    format!(
        "This repository is {kind} ({reason}). It cannot write chat replies. Nitrogen Cloud and the local engine only hold chat conversations; choose a text-generation model instead."
    )
}

fn fmt_size(bytes: Option<u64>) -> String {
    match bytes {
        Some(b) if b >= 1_073_741_824 => format!("{:.2} GB", b as f64 / 1_073_741_824.0),
        Some(b) => format!("{:.0} MB", b as f64 / 1_048_576.0),
        None => "size unknown".to_string(),
    }
}

const MATCH_SUFFIXES: &[&str] = &[
    ".gguf",
    "-gguf",
    "_gguf",
    "-q4_k_m",
    "_q4_k_m",
    "-q4_k_s",
    "_q4_k_s",
    "-q5_k_m",
    "_q5_k_m",
    "-q5_k_s",
    "_q5_k_s",
    "-q6_k",
    "_q6_k",
    "-q8_0",
    "_q8_0",
    "-q4_0",
    "_q4_0",
    "-q3_k_m",
    "_q3_k_m",
    "-q3_k_s",
    "_q3_k_s",
    "-q2_k",
    "_q2_k",
    "-iq4_xs",
    "_iq4_xs",
    "-iq4_nl",
    "_iq4_nl",
    "-f16",
    "_f16",
    "-bf16",
    "_bf16",
    "-fp16",
    "_fp16",
    "-4bit",
    "_4bit",
    "-8bit",
    "_8bit",
    "-awq",
    "_awq",
    "-gptq",
    "_gptq",
    "-w4a16",
    "_w4a16",
    "-w8a8",
    "_w8a8",
    "-mlx",
    "_mlx",
    ".i1",
    "-i1",
    "_i1",
    ".imatrix",
    "-imatrix",
    "_imatrix",
    "-instruct",
    "_instruct",
    "-chat",
    "_chat",
    "-it",
    "_it",
];

/// Match key ignores owner, case, punctuation, GGUF labels and common quantization suffixes.
pub fn normalize_model_name(value: &str) -> String {
    let lower = value.trim().to_ascii_lowercase();
    // Pool models are listed as local:<id>; the namespace is not part of the name.
    let lower = lower.strip_prefix("local:").unwrap_or(&lower);
    let lower = lower.split(':').next().unwrap_or(lower);
    let mut last = lower.rsplit(['/', '\\']).next().unwrap_or(lower).to_string();
    loop {
        let before = last.clone();
        for suffix in MATCH_SUFFIXES {
            if let Some(trimmed) = last.strip_suffix(suffix) {
                last = trimmed.to_string();
                break;
            }
        }
        if last == before {
            break;
        }
    }
    let stripped = last.strip_prefix("meta-").unwrap_or(&last);
    stripped.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

fn usable_match_key(key: &str) -> bool {
    key.len() >= 6 && !matches!(key, "instruct" | "assistant" | "free" | "gguf" | "model" | "localmodel" | "builtin")
}

// A pool match (a host sharing the imported file as `local:<name>` or `local:<id>`) wins over a
// hosted model with the same name, so "Use in cloud" runs the shared imported file, not a hosted
// copy. Keys are scanned in order: the first pool match returns at once and the first hosted
// match is kept as the fallback.
fn cloud_match_from_keys(keys: impl IntoIterator<Item = String>, models: &[ModelInfo]) -> Option<CloudMatch> {
    let mut hosted: Option<CloudMatch> = None;
    for key in keys {
        if !usable_match_key(&key) {
            continue;
        }
        for m in models.iter().filter(|m| normalize_model_name(&m.id) == key) {
            let found = CloudMatch {
                provider: m.provider.clone(),
                provider_name: m.provider_name.clone(),
                model: m.id.clone(),
            };
            if m.id.starts_with("local:") {
                return Some(found);
            }
            if hosted.is_none() {
                hosted = Some(found);
            }
        }
    }
    hosted
}

fn find_cloud_match(repo: &str, models: &[ModelInfo]) -> Option<CloudMatch> {
    cloud_match_from_keys([normalize_model_name(repo)], models)
}

/// Match an imported model by its id, repo, weight filename or display name; local files are never
/// uploaded. Pool models (`local:<name>` or `local:<id>`) route to the host that shares the imported
/// file and win over a hosted model with the same name; a hosted match routes to that hosted model.
pub fn cloud_match_for_entry(entry: &ModelEntry, models: &[ModelInfo]) -> Option<CloudMatch> {
    let mut keys = Vec::new();
    match &entry.source {
        crate::registry::ModelSource::HuggingFace { repo } => {
            keys.push(normalize_model_name(repo));
            for file in &entry.weights_files {
                keys.push(normalize_model_name(file));
            }
        }
        crate::registry::ModelSource::Local { path } => keys.push(normalize_model_name(path)),
    }
    keys.push(normalize_model_name(&entry.id));
    keys.push(normalize_model_name(&entry.name));
    cloud_match_from_keys(keys, models)
}

/// Keep-alive helper used by tests to ensure futures time out promptly.
pub async fn settle() {
    tokio::time::sleep(Duration::from_millis(10)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_matching_handles_vendor_and_quant_suffixes() {
        let models = vec![
            ModelInfo {
                id: "koboldcpp/Llama-3.2-3B-Instruct".into(),
                provider: "hf".into(),
                provider_name: "Hugging Face Inference Providers".into(),
                context_length: None,
                max_output_tokens: None,
                online_workers: None,
                queued: None,
                free: true,
                note: None,
            },
            ModelInfo {
                id: "Meta-Llama-3_3-70B-Instruct".into(),
                provider: "pool".into(),
                provider_name: "Nitrogen Pool".into(),
                context_length: None,
                max_output_tokens: None,
                online_workers: None,
                queued: None,
                free: true,
                note: None,
            },
        ];
        let found = find_cloud_match("meta-llama/Llama-3.2-3B-Instruct", &models).unwrap();
        assert_eq!(found.provider, "hf");
        let found = find_cloud_match("meta-llama/Llama-3.3-70B-Instruct", &models).unwrap();
        assert_eq!(found.provider, "pool");
        let found = find_cloud_match("meta-llama/Llama-3.2-3B", &models).unwrap();
        assert_eq!(found.provider, "hf");
        assert!(find_cloud_match("some-org/Totally-Different-Model", &models).is_none());
    }

    #[test]
    fn cloud_matching_strips_the_pool_local_namespace() {
        let models = vec![ModelInfo {
            id: "local:Qwen3-8B-uncensored-Q4_K_M".into(),
            provider: "nitrogen-cloud".into(),
            provider_name: "Nitrogen Cloud".into(),
            context_length: None,
            max_output_tokens: None,
            online_workers: None,
            queued: None,
            free: true,
            note: None,
        }];
        let found = find_cloud_match("local:Qwen3-8B-uncensored", &models).unwrap();
        assert_eq!(found.model, "local:Qwen3-8B-uncensored-Q4_K_M");
        assert!(find_cloud_match("Qwen3-8B-uncensored.gguf", &models).is_some());
        assert_ne!(normalize_model_name("local:my-model"), "local");
        assert_eq!(normalize_model_name("local:my-model"), "mymodel");
    }

    #[test]
    fn cloud_matching_ignores_imatrix_tags() {
        let models = vec![ModelInfo {
            id: "koboldcpp/G4-MeroMero-26B-A4B-it-uncensored-heretic-Q3_K_M.gguf".into(),
            provider: "nitrogen-cloud".into(),
            provider_name: "Nitrogen Cloud".into(),
            context_length: Some(16384),
            max_output_tokens: None,
            online_workers: Some(1),
            queued: Some(12),
            free: true,
            note: None,
        }];
        let found = find_cloud_match("koboldcpp/G4-MeroMero-26B-A4B-it-uncensored-heretic.i1-IQ4_XS", &models).unwrap();
        assert_eq!(found.model, "koboldcpp/G4-MeroMero-26B-A4B-it-uncensored-heretic-Q3_K_M.gguf");
    }

    #[test]
    fn cloud_matching_strips_gguf_and_quant_suffixes() {
        let models = vec![ModelInfo {
            id: "koboldcpp/Qwen2.5-1.5B-Instruct".into(),
            provider: "hf".into(),
            provider_name: "Hugging Face Inference Providers".into(),
            context_length: None,
            max_output_tokens: None,
            online_workers: None,
            queued: None,
            free: true,
            note: None,
        }];
        assert!(find_cloud_match("bartowski/Qwen2.5-1.5B-Instruct-GGUF", &models).is_some());
        assert!(find_cloud_match("Qwen/Qwen2.5-1.5B-Instruct", &models).is_some());
        assert!(find_cloud_match("someone/Qwen2.5-1.5B-Instruct-abliterated-GGUF", &models).is_none());
    }

    #[test]
    fn cloud_matching_works_for_imported_entries() {
        let models = vec![ModelInfo {
            id: "koboldcpp/Llama-3.2-3B-Instruct".into(),
            provider: "hf".into(),
            provider_name: "Hugging Face Inference Providers".into(),
            context_length: None,
            max_output_tokens: None,
            online_workers: None,
            queued: None,
            free: true,
            note: None,
        }];
        let hf_entry = ModelEntry {
            id: "m-1".into(),
            name: "My model".into(),
            format: crate::registry::ModelFormat::Gguf,
            source: crate::registry::ModelSource::HuggingFace { repo: "bartowski/Llama-3.2-3B-Instruct-GGUF".into() },
            tokenizer: crate::registry::TokenizerRef::HuggingFace { repo: "meta-llama/Llama-3.2-3B-Instruct".into() },
            config: None,
            weights_files: vec!["Llama-3.2-3B-Instruct-Q4_K_M.gguf".into()],
            size_bytes: None,
            architecture: None,
            added_at: "2026-01-01T00:00:00Z".into(),
            runnable: true,
            note: None,
            builtin: false,
        };
        assert_eq!(cloud_match_for_entry(&hf_entry, &models).unwrap().model, "koboldcpp/Llama-3.2-3B-Instruct");
        let local_entry = ModelEntry {
            source: crate::registry::ModelSource::Local { path: "/models/Llama-3.2-3B-Instruct-Q4_K_M.gguf".into() },
            weights_files: Vec::new(),
            ..hf_entry.clone()
        };
        assert!(cloud_match_for_entry(&local_entry, &models).is_some());
        let unrelated = ModelEntry { name: "my private fine-tune".into(), source: crate::registry::ModelSource::Local { path: "/models/custom.gguf".into() }, ..hf_entry };
        assert!(cloud_match_for_entry(&unrelated, &models).is_none());
    }

    #[test]
    fn size_formatting_is_plain() {
        assert_eq!(fmt_size(Some(105_454_432)), "101 MB");
        assert_eq!(fmt_size(Some(2_000_000_000)), "1.86 GB");
        assert_eq!(fmt_size(None), "size unknown");
    }
}
