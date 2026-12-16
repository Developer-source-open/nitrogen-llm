use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use candle_core::quantized::gguf_file;
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::{llama, quantized_llama, quantized_qwen2};
use minijinja::{context, Environment};
use serde_json::{json, Value};
use tokenizers::Tokenizer;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::CoreError;
use crate::hf::{safe_join, HfClient};
use crate::registry::{ConfigRef, ModelEntry, ModelFormat, ModelSource, TokenizerRef};
use crate::types::{ChatMessage, ChatRequest, Role, StreamEvent, Usage};

const LLAMA_GGUF_CONTEXT: usize = 4096;
const QWEN2_GGUF_CONTEXT: usize = 8192;
const SAFETENSORS_CONTEXT: usize = 8192;
const PROVIDER_ID: &str = "local";
const PROVIDER_NAME: &str = "Local · candle";

struct CachedModel {
    key: String,
    model: LoadedModel,
}

enum LoadedModel {
    LlamaQuant(quantized_llama::ModelWeights),
    Qwen2Quant(quantized_qwen2::ModelWeights),
    LlamaSafe {
        model: llama::Llama,
        config: llama::Config,
        cache: llama::Cache,
    },
}

#[derive(Debug, Clone)]
enum LoadedFormat {
    Gguf {
        path: PathBuf,
        architecture: String,
        eos: Vec<u32>,
        context: usize,
    },
    Safetensors {
        weights: Vec<PathBuf>,
        config_path: PathBuf,
        tokenizer_config: Option<PathBuf>,
        eos: Vec<u32>,
    },
}

#[derive(Debug, Clone)]
struct LocalSpec {
    key: String,
    format: LoadedFormat,
    tokenizer_json: PathBuf,
}

pub struct LocalEngine {
    hf: HfClient,
    cache: Arc<StdMutex<Option<CachedModel>>>,
    device: Device,
    device_name: &'static str,
}

impl LocalEngine {
    pub fn new(hf: HfClient) -> Self {
        let (device, device_name) = select_device();
        tracing::info!("local engine device: {device_name}");
        Self { hf, cache: Arc::new(StdMutex::new(None)), device, device_name }
    }

    pub fn device_name(&self) -> &'static str {
        self.device_name
    }

    async fn prepare(&self, entry: &ModelEntry, tx: &mpsc::Sender<StreamEvent>) -> Result<LocalSpec, CoreError> {
        let _ = send_event(tx, StreamEvent::Status {
            stage: "prepare".to_string(),
            message: format!("Preparing {} for the local runner.", entry.name),
            progress: None,
        });
        let tokenizer_json;
        let tokenizer_config;
        let mut config_path = None;

        match &entry.tokenizer {
            TokenizerRef::Local { path } => {
                let p = PathBuf::from(path);
                if !p.is_file() {
                    return Err(CoreError::Local(format!("tokenizer file is missing: {path}")));
                }
                tokenizer_config = p.parent().map(|d| d.join("tokenizer_config.json")).filter(|p| p.is_file());
                tokenizer_json = p;
            }
            TokenizerRef::HuggingFace { repo } => {
                let dir = self.hf.model_dir(&entry.id).join("tokenizer");
                self.hf.download_file(repo, "tokenizer.json", &dir.join("tokenizer.json"), &entry.name, None).await?;
                let config_dest = dir.join("tokenizer_config.json");
                let _ = self.hf.download_file(repo, "tokenizer_config.json", &config_dest, &entry.name, None).await;
                tokenizer_json = dir.join("tokenizer.json");
                tokenizer_config = if config_dest.is_file() { Some(config_dest) } else { None };
            }
        }

        match entry.format {
            ModelFormat::Gguf => {
                let path = match &entry.source {
                    ModelSource::Local { path } => {
                        let p = PathBuf::from(path);
                        if !p.is_file() {
                            return Err(CoreError::Local(format!("GGUF file is missing: {path}")));
                        }
                        p
                    }
                    ModelSource::HuggingFace { repo } => {
                        let Some(file) = entry.weights_files.first() else {
                            return Err(CoreError::Local("registry entry has no GGUF file recorded".to_string()));
                        };
                        let dest = safe_join(&self.hf.model_dir(&entry.id).join("weights"), file)?;
                        self.hf.download_file(repo, file, &dest, &basename(file), Some(tx)).await?;
                        dest
                    }
                };
                let (architecture, eos, context) = inspect_gguf_metadata(&path)?;
                let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let key = format!("gguf:{}:{}:{len}", entry.id, path.display());
                Ok(LocalSpec {
                    key,
                    format: LoadedFormat::Gguf { path, architecture, eos, context },
                    tokenizer_json,
                })
            }
            ModelFormat::Safetensors => {
                let weights: Vec<PathBuf>;
                match &entry.source {
                    ModelSource::Local { path } => {
                        let p = PathBuf::from(path);
                        if !p.is_file() {
                            return Err(CoreError::Local(format!("safetensors file is missing: {path}")));
                        }
                        weights = vec![p];
                        if let Some(ConfigRef::Local { path }) = &entry.config {
                            config_path = Some(PathBuf::from(path));
                        }
                    }
                    ModelSource::HuggingFace { repo } => {
                        let dir = self.hf.model_dir(&entry.id).join("weights");
                        let mut paths = Vec::new();
                        let multiple = entry.weights_files.len() > 1;
                        for (index, file) in entry.weights_files.iter().enumerate() {
                            let dest = safe_join(&dir, file)?;
                            let label = if multiple { format!("{} ({}/{})", basename(file), index + 1, entry.weights_files.len()) } else { basename(file) };
                            self.hf.download_file(repo, file, &dest, &label, Some(tx)).await?;
                            paths.push(dest);
                        }
                        if paths.is_empty() {
                            return Err(CoreError::Local("registry entry has no safetensors weights recorded".to_string()));
                        }
                        weights = paths;
                        if let Some(ConfigRef::HuggingFace { repo, file }) = &entry.config {
                            let dest = self.hf.model_dir(&entry.id).join("config.json");
                            self.hf.download_file(repo, file, &dest, "config.json", None).await?;
                            config_path = Some(dest);
                        }
                    }
                }
                let Some(config_path) = config_path else {
                    return Err(CoreError::Local("safetensors entry has no config.json recorded".to_string()));
                };
                let config_text = std::fs::read_to_string(&config_path)
                    .map_err(|e| CoreError::Local(format!("cannot read {}: {e}", config_path.display())))?;
                let model_type = serde_json::from_str::<Value>(&config_text)
                    .ok()
                    .and_then(|v| v.get("model_type").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_default();
                if model_type != "llama" {
                    return Err(CoreError::Unsupported(format!(
                        "local safetensors runner supports llama checkpoints only (config declares “{model_type}”)"
                    )));
                }
                let mut eos = Vec::new();
                if let Ok(cfg) = serde_json::from_str::<llama::LlamaConfig>(&config_text) {
                    match cfg.eos_token_id {
                        Some(llama::LlamaEosToks::Single(id)) => eos.push(id),
                        Some(llama::LlamaEosToks::Multiple(ids)) => eos.extend(ids),
                        None => {}
                    }
                }
                let len: u64 = weights.iter().filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len())).sum();
                let key = format!("safetensors:{}:{}:{len}", entry.id, weights[0].display());
                Ok(LocalSpec {
                    key,
                    format: LoadedFormat::Safetensors {
                        weights,
                        config_path,
                        tokenizer_config: tokenizer_config.clone(),
                        eos,
                    },
                    tokenizer_json,
                })
            }
        }
    }

    /// Run a chat completion in-process. Weights download on demand and stay cached on disk.
    pub async fn stream_chat(
        &self,
        entry: ModelEntry,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<(), CoreError> {
        let _ = send_event(
            &tx,
            StreamEvent::Meta {
                provider: PROVIDER_ID.to_string(),
                provider_name: PROVIDER_NAME.to_string(),
                model: entry.name.clone(),
            },
        )
        .await;
        let spec = self.prepare(&entry, &tx).await?;
        let tokenizer_config = read_tokenizer_config(&spec);
        let _ = send_event(
            &tx,
            StreamEvent::Status {
                stage: "load".to_string(),
                message: format!("Loading {} into memory on {}.", entry.name, self.device_name),
                progress: None,
            },
        )
        .await;
        let cache = self.cache.clone();
        let device = self.device.clone();
        let model_name = entry.name.clone();
        let blocking_tx = tx.clone();
        let blocking = tokio::task::spawn_blocking(move || {
            run_blocking(spec, tokenizer_config, model_name, request, cache, device, blocking_tx, cancel)
        });
        drop(tx);
        match blocking.await {
            Ok(result) => result,
            Err(err) => Err(CoreError::Local(format!("local inference task stopped unexpectedly: {err}"))),
        }
    }
}

fn select_device() -> (Device, &'static str) {
    #[cfg(feature = "metal")]
    {
        if let Ok(device) = Device::new_metal(0) {
            return (device, "metal");
        }
        tracing::warn!("Metal feature is enabled but no Metal device opened; falling back to CPU");
    }
    #[cfg(feature = "cuda")]
    {
        if let Ok(device) = Device::new_cuda(0) {
            return (device, "cuda");
        }
        tracing::warn!("CUDA feature is enabled but no CUDA device opened; falling back to CPU");
    }
    (Device::Cpu, "cpu")
}

async fn send_event(tx: &mpsc::Sender<StreamEvent>, event: StreamEvent) -> Result<(), CoreError> {
    tx.send(event).await.map_err(|_| CoreError::Cancelled)
}

fn blocking_send(tx: &mpsc::Sender<StreamEvent>, event: StreamEvent) -> Result<(), CoreError> {
    tx.blocking_send(event).map_err(|_| CoreError::Cancelled)
}

fn basename(path: &str) -> String {
    Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string()
}

fn read_tokenizer_config(spec: &LocalSpec) -> Option<String> {
    let path = match &spec.format {
        LoadedFormat::Gguf { path, .. } => path.parent().map(|d| d.join("tokenizer_config.json")),
        LoadedFormat::Safetensors { tokenizer_config, .. } => tokenizer_config.clone(),
    };
    // Hugging Face tokenizer files are stored in a sibling `tokenizer` folder; check both places.
    let alt = spec.tokenizer_json.parent().map(|d| d.join("tokenizer_config.json"));
    path.into_iter()
        .chain(alt)
        .find_map(|candidate| std::fs::read_to_string(candidate).ok())
}

fn metadata_string(metadata: &std::collections::HashMap<String, gguf_file::Value>, key: &str) -> Option<String> {
    metadata.get(key).and_then(|v| v.to_string().ok()).cloned()
}

fn metadata_u32(metadata: &std::collections::HashMap<String, gguf_file::Value>, key: &str) -> Option<u32> {
    metadata.get(key).and_then(|v| v.to_u32().ok())
}

fn inspect_gguf_metadata(path: &Path) -> Result<(String, Vec<u32>, usize), CoreError> {
    let file = File::open(path).map_err(|e| CoreError::Local(format!("cannot open {}: {e}", path.display())))?;
    let mut reader = BufReader::new(file);
    let content = gguf_file::Content::read(&mut reader)
        .map_err(|e| CoreError::Local(format!("cannot read GGUF metadata from {}: {e}", path.display())))?;
    let arch = metadata_string(&content.metadata, "general.architecture").unwrap_or_default();
    if !matches!(arch.as_str(), "llama" | "qwen2") {
        return Err(CoreError::Unsupported(format!(
            "local GGUF runner supports llama and qwen2 architectures; this file declares “{arch}”"
        )));
    }
    let mut eos = Vec::new();
    for key in [
        format!("{arch}.eos_token_id"),
        "tokenizer.ggml.eos_token_id".to_string(),
        "tokenizer.ggml.eot_token_id".to_string(),
    ] {
        if let Some(id) = metadata_u32(&content.metadata, &key) {
            if !eos.contains(&id) {
                eos.push(id);
            }
        }
    }
    let declared_ctx = metadata_u32(&content.metadata, &format!("{arch}.context_length")).unwrap_or(4096) as usize;
    let context = match arch.as_str() {
        "llama" => declared_ctx.min(LLAMA_GGUF_CONTEXT),
        _ => declared_ctx.min(QWEN2_GGUF_CONTEXT),
    };
    Ok((arch, eos, context.max(128)))
}

fn lerr(context: &str, err: impl std::fmt::Display) -> CoreError {
    CoreError::Local(format!("{context}: {err}"))
}

/// Very small deterministic sampler when temperature is zero; top-p nucleus sampling otherwise.
fn sample_token(logits: &[f32], temperature: f32, top_p: f32, rng: &mut impl rand::Rng) -> Result<u32, CoreError> {
    if logits.is_empty() {
        return Err(CoreError::Local("model returned an empty logit vector".to_string()));
    }
    if !logits.iter().any(|v| v.is_finite()) {
        return Err(CoreError::Local("model returned no finite logits".to_string()));
    }
    if temperature <= 0.01 {
        let mut best = 0usize;
        let mut best_value = f32::NEG_INFINITY;
        for (index, value) in logits.iter().enumerate() {
            if *value > best_value {
                best_value = *value;
                best = index;
            }
        }
        return Ok(best as u32);
    }
    let max_logit = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut probs: Vec<(usize, f32)> = logits
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite())
        .map(|(index, value)| (index, ((*value - max_logit) / temperature).exp()))
        .collect();
    probs.sort_by(|a, b| b.1.total_cmp(&a.1));
    let total: f32 = probs.iter().map(|(_, p)| *p).sum();
    if !(total > 0.0) {
        return Err(CoreError::Local("sampling probabilities underflowed".to_string()));
    }
    let mut selected: Vec<(usize, f32)> = Vec::new();
    let mut cumulative = 0.0f32;
    for (index, prob) in probs {
        let normalized = prob / total;
        selected.push((index, normalized));
        cumulative += normalized;
        if cumulative >= top_p.clamp(0.05, 1.0) {
            break;
        }
    }
    let sum: f32 = selected.iter().map(|(_, p)| *p).sum();
    let mut draw = rng.gen::<f32>() * sum;
    for (index, prob) in &selected {
        draw -= *prob;
        if draw <= 0.0 {
            return Ok(*index as u32);
        }
    }
    Ok(selected.last().map(|(index, _)| *index as u32).unwrap_or(0))
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    match value.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Object(obj)) => obj.get("content").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

fn family_prompt(messages: &[ChatMessage], model_name: &str) -> String {
    let lower = model_name.to_ascii_lowercase();
    if lower.contains("qwen") || lower.contains("smollm") || lower.contains("chatml") {
        let mut out = String::new();
        for message in messages.iter().filter(|m| m.role != Role::Tool && (!m.content.is_empty() || m.role == Role::System)) {
            out.push_str(&format!("<|im_start|>{}\n{}<|im_end|>\n", message.role.as_str(), message.content));
        }
        out.push_str("<|im_start|>assistant\n");
        return out;
    }
    if lower.contains("llama-3") || lower.contains("llama3") || lower.contains("llama 3") {
        let mut out = String::from("<|begin_of_text|>");
        for message in messages.iter().filter(|m| m.role != Role::Tool && (!m.content.is_empty() || m.role == Role::System)) {
            out.push_str(&format!(
                "<|start_header_id|>{}<|end_header_id|>\n\n{}<|eot_id|>",
                message.role.as_str(),
                message.content
            ));
        }
        out.push_str("<|start_header_id|>assistant<|end_header_id|>\n\n");
        return out;
    }
    let mut out = String::new();
    for message in messages.iter().filter(|m| m.role != Role::Tool && (!m.content.is_empty() || m.role == Role::System)) {
        out.push_str(&format!("### {}\n{}\n\n", message.role.as_str(), message.content));
    }
    out.push_str("### assistant\n");
    out
}

fn build_prompt(messages: &[ChatMessage], tokenizer_config: Option<&str>, model_name: &str) -> String {
    if let Some(config_text) = tokenizer_config {
        if let Ok(config) = serde_json::from_str::<Value>(config_text) {
            if let Some(template) = config.get("chat_template").and_then(Value::as_str) {
                let msgs: Vec<Value> = messages
                    .iter()
                    .filter(|m| m.role != Role::Tool && (!m.content.is_empty() || m.role == Role::System))
                    .map(|m| json!({"role": m.role.as_str(), "content": m.content}))
                    .collect();
                let bos = string_field(&config, "bos_token").unwrap_or_default();
                let eos = string_field(&config, "eos_token").unwrap_or_default();
                let mut env = Environment::new();
                if env.add_template("chat", template).is_ok() {
                    if let Ok(tmpl) = env.get_template("chat") {
                        if let Ok(rendered) = tmpl.render(context! {
                            messages => msgs,
                            add_generation_prompt => true,
                            bos_token => bos,
                            eos_token => eos,
                        }) {
                            if !rendered.trim().is_empty() {
                                return rendered;
                            }
                        } else {
                            tracing::debug!("chat template render failed; using built-in family template");
                        }
                    }
                }
            }
        }
    }
    family_prompt(messages, model_name)
}

fn collect_eos(base: Vec<u32>, tokenizer: &Tokenizer) -> Vec<u32> {
    let mut eos = base;
    for token in ["<|im_end|>", "<|eot_id|>", "<|end_of_text|>", "</s>", "<|endoftext|>", "<|eos|>"] {
        if let Some(id) = tokenizer.token_to_id(token) {
            if !eos.contains(&id) {
                eos.push(id);
            }
        }
    }
    eos
}

fn load_gguf_model(
    path: &Path,
    architecture: &str,
    device: &Device,
) -> Result<LoadedModel, CoreError> {
    let file = File::open(path).map_err(|e| lerr("cannot open GGUF file", e))?;
    let mut reader = BufReader::new(file);
    let content = gguf_file::Content::read(&mut reader).map_err(|e| lerr("cannot read GGUF header", e))?;
    match architecture {
        "llama" => quantized_llama::ModelWeights::from_gguf(content, &mut reader, device)
            .map(LoadedModel::LlamaQuant)
            .map_err(|e| lerr("cannot load Llama GGUF weights", e)),
        "qwen2" => quantized_qwen2::ModelWeights::from_gguf(content, &mut reader, device)
            .map(LoadedModel::Qwen2Quant)
            .map_err(|e| lerr("cannot load Qwen2 GGUF weights", e)),
        other => Err(CoreError::Unsupported(format!("GGUF architecture “{other}” is not supported"))),
    }
}

fn load_safetensors_model(
    weights: &[PathBuf],
    config_path: &Path,
    device: &Device,
) -> Result<(LoadedModel, usize), CoreError> {
    let config_text = std::fs::read_to_string(config_path)
        .map_err(|e| lerr("cannot read config.json", e))?;
    let llama_config: llama::LlamaConfig = serde_json::from_str(&config_text)
        .map_err(|e| lerr("cannot parse Llama config.json", e))?;
    let max_context = llama_config.max_position_embeddings.min(SAFETENSORS_CONTEXT).max(128);
    let config = llama_config.into_config(false);
    let vb = unsafe {
        VarBuilder::from_mmaped_safetensors(weights, DType::F32, device)
            .map_err(|e| lerr("cannot map safetensors weights", e))?
    };
    let model = llama::Llama::load(vb, &config).map_err(|e| lerr("cannot load Llama weights", e))?;
    let cache = llama::Cache::new(true, DType::F32, &config, device)
        .map_err(|e| lerr("cannot create Llama cache", e))?;
    Ok((LoadedModel::LlamaSafe { model, config, cache }, max_context))
}

#[allow(clippy::too_many_arguments)]
fn run_blocking(
    spec: LocalSpec,
    tokenizer_config: Option<String>,
    model_name: String,
    request: ChatRequest,
    cache: Arc<StdMutex<Option<CachedModel>>>,
    device: Device,
    tx: mpsc::Sender<StreamEvent>,
    cancel: CancellationToken,
) -> Result<(), CoreError> {
    let started = Instant::now();
    let tokenizer = Tokenizer::from_file(&spec.tokenizer_json)
        .map_err(|e| CoreError::Local(format!("cannot load tokenizer {}: {e}", spec.tokenizer_json.display())))?;
    let prompt = build_prompt(&request.messages, tokenizer_config.as_deref(), &model_name);
    let encoding = tokenizer
        .encode(prompt.as_str(), false)
        .map_err(|e| CoreError::Local(format!("cannot tokenize prompt: {e}")))?;
    let mut prompt_ids: Vec<u32> = encoding.get_ids().to_vec();
    if prompt_ids.is_empty() {
        return Err(CoreError::Local("the chat template produced an empty prompt".to_string()));
    }
    let prompt_tokens_total = prompt_ids.len() as u32;

    // Reuse the loaded weights when the same model is already in memory.
    let mut guard = cache.lock().map_err(|_| CoreError::Local("model cache lock was poisoned".to_string()))?;
    let need_load = guard.as_ref().map(|c| c.key != spec.key).unwrap_or(true);
    let context_limit;
    let eos;
    if need_load {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        *guard = None;
        match &spec.format {
            LoadedFormat::Gguf { path, architecture, eos: base_eos, context } => {
                let model = load_gguf_model(path, architecture, &device)?;
                context_limit = *context;
                eos = collect_eos(base_eos.clone(), &tokenizer);
                *guard = Some(CachedModel { key: spec.key.clone(), model });
            }
            LoadedFormat::Safetensors { weights, config_path, eos: base_eos, .. } => {
                let (model, ctx) = load_safetensors_model(weights, config_path, &device)?;
                context_limit = ctx;
                eos = collect_eos(base_eos.clone(), &tokenizer);
                *guard = Some(CachedModel { key: spec.key.clone(), model });
            }
        }
    } else {
        match &spec.format {
            LoadedFormat::Gguf { eos: base_eos, context, .. } => {
                context_limit = *context;
                eos = collect_eos(base_eos.clone(), &tokenizer);
            }
            LoadedFormat::Safetensors { eos: base_eos, .. } => {
                eos = collect_eos(base_eos.clone(), &tokenizer);
                context_limit = match guard.as_ref() {
                    Some(CachedModel { model: LoadedModel::LlamaSafe { config, .. }, .. }) => {
                        config.max_position_embeddings.min(SAFETENSORS_CONTEXT).max(128)
                    }
                    _ => SAFETENSORS_CONTEXT,
                };
            }
        }
    }
    if context_limit < 64 {
        return Err(CoreError::Local(format!("model context length ({context_limit}) is too small")));
    }
    let Some(cached) = guard.as_mut() else {
        return Err(CoreError::Local("model failed to load".to_string()));
    };

    // Reset the KV cache for the safetensors path (quantized paths reset on index_pos == 0).
    if let LoadedModel::LlamaSafe { config, cache: kv, .. } = &mut cached.model {
        *kv = llama::Cache::new(true, DType::F32, config, &device)
            .map_err(|e| lerr("cannot reset Llama cache", e))?;
    }
    let sampling = request.sampling.clamped();
    // 0 means "no limit from Nitrogen": use the whole remaining local context window.
    let requested_new = if sampling.max_tokens == 0 { context_limit } else { sampling.max_tokens as usize };
    let reserve = requested_new.min(context_limit.saturating_sub(32).max(1));
    let max_prompt = context_limit.saturating_sub(reserve).max(1);
    let mut truncated = false;
    if prompt_ids.len() > max_prompt {
        let drop_count = prompt_ids.len() - max_prompt;
        prompt_ids.drain(0..drop_count);
        truncated = true;
    }
    let max_new = requested_new.min(context_limit.saturating_sub(prompt_ids.len())).max(1);
    if truncated {
        let _ = blocking_send(
            &tx,
            StreamEvent::Status {
                stage: "context".to_string(),
                message: format!(
                    "Prompt was longer than this model's {context_limit}-token local window; the oldest tokens were dropped."
                ),
                progress: None,
            },
        );
    }

    let input = Tensor::new(prompt_ids.as_slice(), &device)
        .and_then(|t| t.unsqueeze(0))
        .map_err(|e| lerr("cannot build prompt tensor", e))?;
    let mut logits = match &mut cached.model {
        LoadedModel::LlamaQuant(model) => model.forward(&input, 0),
        LoadedModel::Qwen2Quant(model) => model.forward(&input, 0),
        LoadedModel::LlamaSafe { model, cache: kv, .. } => model.forward(&input, 0, kv),
    }
    .map_err(|e| lerr("prompt evaluation failed", e))?;

    let mut generated: Vec<u32> = Vec::new();
    let mut decode_stream = tokenizer.decode_stream(true);
    let mut rng = rand::thread_rng();
    let mut finish_reason = "length".to_string();
    let mut visible_chars: usize = 0;

    for step in 0..max_new {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let flat = logits
            .flatten_all()
            .and_then(|t| t.to_dtype(DType::F32))
            .and_then(|t| t.to_vec1::<f32>())
            .map_err(|e| lerr("cannot read logits", e))?;
        let next = sample_token(&flat, sampling.temperature, sampling.top_p, &mut rng)?;
        if eos.contains(&next) {
            finish_reason = "stop".to_string();
            break;
        }
        generated.push(next);
        if let Some(text) = decode_stream
            .step(next)
            .map_err(|e| lerr("cannot decode generated token", e))?
        {
            if !text.is_empty() {
                visible_chars += text.chars().count();
                blocking_send(&tx, StreamEvent::Delta { text })?;
            }
        }
        if step + 1 >= max_new {
            break;
        }
        let position = prompt_ids.len() + step;
        if position + 1 >= context_limit {
            break;
        }
        let next_input = Tensor::new(&[next], &device)
            .and_then(|t| t.unsqueeze(0))
            .map_err(|e| lerr("cannot build token tensor", e))?;
        logits = match &mut cached.model {
            LoadedModel::LlamaQuant(model) => model.forward(&next_input, position),
            LoadedModel::Qwen2Quant(model) => model.forward(&next_input, position),
            LoadedModel::LlamaSafe { model, cache: kv, .. } => model.forward(&next_input, position, kv),
        }
        .map_err(|e| lerr("token evaluation failed", e))?;
    }
    let generated_count = generated.len() as u32;
    let elapsed = started.elapsed().as_secs_f64();
    tracing::info!(
        model = %model_name,
        prompt_tokens = prompt_tokens_total,
        output_tokens = generated_count,
        visible_chars,
        elapsed_s = elapsed,
        "local completion finished"
    );
    blocking_send(
        &tx,
        StreamEvent::Done {
            provider: PROVIDER_ID.to_string(),
            provider_name: PROVIDER_NAME.to_string(),
            model: model_name,
            finish_reason: Some(finish_reason),
            usage: Some(Usage {
                prompt_tokens: Some(prompt_tokens_total),
                completion_tokens: Some(generated_count),
                total_tokens: Some(prompt_tokens_total.saturating_add(generated_count)),
            }),
            output_tokens_est: generated_count,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_zero_temperature_picks_argmax() {
        let mut rng = rand::thread_rng();
        let token = sample_token(&[0.1, 4.0, 0.2, -1.0], 0.0, 0.9, &mut rng).unwrap();
        assert_eq!(token, 1);
    }

    #[test]
    fn sampling_top_p_respects_probability_mass() {
        let mut rng = rand::thread_rng();
        for _ in 0..50 {
            let token = sample_token(&[10.0, 9.0, -20.0], 1.0, 0.5, &mut rng).unwrap();
            assert!(token == 0 || token == 1);
        }
    }

    #[test]
    fn fallback_chat_template_is_family_specific() {
        let messages = vec![ChatMessage::new(Role::User, "Hello")];
        let chatml = family_prompt(&messages, "SmolLM2 135M Instruct");
        assert!(chatml.contains("<|im_start|>user\nHello<|im_end|>"));
        assert!(chatml.ends_with("<|im_start|>assistant\n"));
        let llama3 = family_prompt(&messages, "Llama-3.2-1B-Instruct");
        assert!(llama3.starts_with("<|begin_of_text|>"));
        assert!(llama3.contains("<|start_header_id|>user<|end_header_id|>"));
    }

    #[test]
    fn tokenizer_config_template_is_rendered() {
        let config = r#"{"chat_template":"{% for m in messages %}{{ m['role'] }}: {{ m['content'] }}\n{% endfor %}{% if add_generation_prompt %}assistant: {% endif %}","bos_token":"<s>"}"#;
        let messages = vec![ChatMessage::new(Role::System, "Be brief"), ChatMessage::new(Role::User, "Hi")];
        let prompt = build_prompt(&messages, Some(config), "AnyModel");
        assert_eq!(prompt, "system: Be brief\nuser: Hi\nassistant: ");
    }
}
