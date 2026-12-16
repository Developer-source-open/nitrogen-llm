use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use candle_core::quantized::gguf_file;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::CoreError;
use crate::hf::{validate_repo, HfClient};
use crate::store::write_json_atomic;
use crate::types::HfFileInfo;

pub const BUILTIN_ID: &str = "builtin";
pub const BUILTIN_REPO: &str = "bartowski/SmolLM2-135M-Instruct-GGUF";
pub const BUILTIN_FILE: &str = "SmolLM2-135M-Instruct-Q4_K_M.gguf";
pub const BUILTIN_SIZE: u64 = 105_454_432;
pub const BUILTIN_TOKENIZER_REPO: &str = "HuggingFaceTB/SmolLM2-135M-Instruct";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFormat {
    Gguf,
    Safetensors,
}

impl ModelFormat {
    pub fn label(&self) -> &'static str {
        match self {
            ModelFormat::Gguf => "GGUF",
            ModelFormat::Safetensors => "safetensors",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSource {
    Local { path: String },
    HuggingFace { repo: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TokenizerRef {
    Local { path: String },
    HuggingFace { repo: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfigRef {
    Local { path: String },
    HuggingFace { repo: String, file: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub format: ModelFormat,
    pub source: ModelSource,
    pub tokenizer: TokenizerRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ConfigRef>,
    #[serde(default)]
    pub weights_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    pub added_at: String,
    pub runnable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub builtin: bool,
}

impl ModelEntry {
    pub fn source_label(&self) -> String {
        match &self.source {
            ModelSource::Local { path } => path.clone(),
            ModelSource::HuggingFace { repo } => match self.weights_files.first() {
                Some(file) => format!("{repo} / {file}"),
                None => repo.clone(),
            },
        }
    }
}

pub fn builtin_entry() -> ModelEntry {
    ModelEntry {
        id: BUILTIN_ID.to_string(),
        name: "SmolLM2 135M Instruct (Q4_K_M)".to_string(),
        format: ModelFormat::Gguf,
        source: ModelSource::HuggingFace { repo: BUILTIN_REPO.to_string() },
        tokenizer: TokenizerRef::HuggingFace { repo: BUILTIN_TOKENIZER_REPO.to_string() },
        config: None,
        weights_files: vec![BUILTIN_FILE.to_string()],
        size_bytes: Some(BUILTIN_SIZE),
        architecture: Some("llama".to_string()),
        added_at: "built-in".to_string(),
        runnable: true,
        note: Some("Built-in fallback. First local run downloads about 105 MB from Hugging Face into the app data folder.".to_string()),
        builtin: true,
    }
}

#[derive(Debug, Clone)]
pub struct ModelRegistry {
    path: PathBuf,
    entries: Vec<ModelEntry>,
}

impl ModelRegistry {
    pub fn load(path: PathBuf) -> Self {
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<ModelEntry>>(&text).ok())
            .unwrap_or_else(|| {
                if path.exists() {
                    tracing::warn!("models.json is unreadable; starting with an empty registry");
                }
                Vec::new()
            });
        Self { path, entries }
    }

    pub fn entries(&self) -> &[ModelEntry] {
        &self.entries
    }

    pub fn get(&self, id: &str) -> Option<&ModelEntry> {
        if id == BUILTIN_ID {
            return None;
        }
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn find_by_name(&self, name: &str) -> Option<&ModelEntry> {
        self.entries.iter().find(|entry| entry.name.eq_ignore_ascii_case(name))
    }

    pub fn add(&mut self, entry: ModelEntry) -> Result<(), CoreError> {
        if entry.id == BUILTIN_ID || self.entries.iter().any(|e| e.id == entry.id) {
            return Err(CoreError::InvalidInput("a model with this id already exists".to_string()));
        }
        self.entries.push(entry);
        self.save()
    }

    pub fn remove(&mut self, id: &str) -> Result<Option<ModelEntry>, CoreError> {
        if id == BUILTIN_ID {
            return Err(CoreError::InvalidInput("the built-in fallback model cannot be removed".to_string()));
        }
        let Some(index) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(None);
        };
        let removed = self.entries.remove(index);
        self.save()?;
        Ok(Some(removed))
    }

    fn save(&self) -> Result<(), CoreError> {
        write_json_atomic(&self.path, &self.entries)
    }
}

pub fn validate_name(name: &str) -> Result<String, CoreError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput("give the model a name before registering it".to_string()));
    }
    if trimmed.chars().count() > 80 {
        return Err(CoreError::InvalidInput("model names can be at most 80 characters".to_string()));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(CoreError::InvalidInput("model names cannot contain control characters".to_string()));
    }
    Ok(trimmed.to_string())
}

pub fn expand_tilde(input: &str) -> String {
    if input == "~" {
        if let Some(home) = home_dir() {
            return home.to_string_lossy().to_string();
        }
    }
    if let Some(rest) = input.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return home.join(rest).to_string_lossy().to_string();
        }
    }
    input.to_string()
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

#[derive(Debug, Clone)]
pub struct GgufInfo {
    pub architecture: String,
    pub tensor_count: usize,
    pub file_bytes: u64,
}

pub fn validate_gguf_file(path: &Path) -> Result<GgufInfo, CoreError> {
    let file = File::open(path)
        .map_err(|e| CoreError::InvalidInput(format!("cannot open {}: {e}", path.display())))?;
    let file_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut reader = BufReader::new(file);
    let content = gguf_file::Content::read(&mut reader)
        .map_err(|e| CoreError::InvalidInput(format!("{} is not a valid GGUF file: {e}", path.display())))?;
    let architecture = content
        .metadata
        .get("general.architecture")
        .and_then(|v| v.to_string().ok())
        .cloned()
        .unwrap_or_default();
    if architecture.is_empty() {
        return Err(CoreError::InvalidInput(
            "this GGUF file has no general.architecture field".to_string(),
        ));
    }
    if content.tensor_infos.is_empty() {
        return Err(CoreError::InvalidInput("this GGUF file contains no tensors".to_string()));
    }
    if !matches!(architecture.as_str(), "llama" | "qwen2") {
        return Err(CoreError::Unsupported(format!(
            "GGUF architecture “{architecture}” is not handled by the in-process runner. Supported GGUF architectures: llama (includes SmolLM2, TinyLlama, Mistral-style files) and qwen2."
        )));
    }
    Ok(GgufInfo {
        architecture,
        tensor_count: content.tensor_infos.len(),
        file_bytes,
    })
}

/// Validate the safetensors header and confirm every data range fits inside the file.
pub fn validate_safetensors_file(path: &Path) -> Result<usize, CoreError> {
    let mut file = File::open(path)
        .map_err(|e| CoreError::InvalidInput(format!("cannot open {}: {e}", path.display())))?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut size_buf = [0u8; 8];
    file.read_exact(&mut size_buf)
        .map_err(|_| CoreError::InvalidInput(format!("{} is shorter than a safetensors header", path.display())))?;
    let header_len = u64::from_le_bytes(size_buf);
    if header_len == 0 || header_len > 100 * 1024 * 1024 || 8u64.saturating_add(header_len) > len {
        return Err(CoreError::InvalidInput(format!(
            "{} has an invalid safetensors header length ({header_len})",
            path.display()
        )));
    }
    let mut header = vec![0u8; header_len as usize];
    file.read_exact(&mut header)
        .map_err(|_| CoreError::InvalidInput(format!("{} has a truncated safetensors header", path.display())))?;
    let value: Value = serde_json::from_slice(&header).map_err(|e| {
        CoreError::InvalidInput(format!("{} has an invalid safetensors header: {e}", path.display()))
    })?;
    let object = value
        .as_object()
        .ok_or_else(|| CoreError::InvalidInput("safetensors header must be a JSON object".to_string()))?;
    let data_len = len - 8 - header_len;
    let mut tensors = 0usize;
    for (name, info) in object {
        if name == "__metadata__" {
            continue;
        }
        let offsets = info
            .get("data_offsets")
            .and_then(Value::as_array)
            .ok_or_else(|| CoreError::InvalidInput(format!("tensor “{name}” has no data_offsets")))?;
        if offsets.len() != 2 {
            return Err(CoreError::InvalidInput(format!("tensor “{name}” has malformed data_offsets")));
        }
        let start = offsets[0].as_u64();
        let end = offsets[1].as_u64();
        let (Some(start), Some(end)) = (start, end) else {
            return Err(CoreError::InvalidInput(format!("tensor “{name}” has non-integer offsets")));
        };
        if start > end || end > data_len {
            return Err(CoreError::InvalidInput(format!(
                "tensor “{name}” points outside the file's data section"
            )));
        }
        tensors += 1;
    }
    if tensors == 0 {
        return Err(CoreError::InvalidInput("this safetensors file contains no tensors".to_string()));
    }
    Ok(tensors)
}

fn parse_model_type(config_text: &str) -> Result<String, CoreError> {
    let value: Value = serde_json::from_str(config_text)
        .map_err(|e| CoreError::InvalidInput(format!("config.json is not valid JSON: {e}")))?;
    value
        .get("model_type")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| CoreError::InvalidInput("config.json has no model_type field".to_string()))
}

fn require_supported_safetensors_arch(model_type: &str) -> Result<(), CoreError> {
    if model_type == "llama" {
        Ok(())
    } else {
        Err(CoreError::Unsupported(format!(
            "safetensors runner supports Llama-architecture checkpoints only (config model_type “llama”); this one declares “{model_type}”. Use a GGUF file for other architectures."
        )))
    }
}

/// Prefer a single-file Q4_K_M-style quantization; split and projector files are skipped.
pub fn select_gguf_file(files: &[HfFileInfo]) -> Option<&HfFileInfo> {
    fn rank(path: &str) -> i32 {
        let lower = path.to_ascii_lowercase();
        let base = match () {
            _ if lower.contains("q4_k_m") => 0,
            _ if lower.contains("q4_k_s") => 1,
            _ if lower.contains("q5_k_m") => 2,
            _ if lower.contains("q3_k_m") => 3,
            _ if lower.contains("q4_0") => 4,
            _ if lower.contains("q8_0") => 5,
            _ if lower.contains("q6_k") => 6,
            _ if lower.contains("q5_k_s") => 7,
            _ if lower.contains("q3_k_s") => 8,
            _ if lower.contains("q2_k") => 9,
            _ if lower.contains("f16") || lower.contains("bf16") => 20,
            _ => 15,
        };
        base
    }
    files
        .iter()
        .filter(|f| f.path.to_ascii_lowercase().ends_with(".gguf"))
        .filter(|f| {
            let lower = f.path.to_ascii_lowercase();
            // The in-process loader reads one GGUF shard; skip split files and multimodal projectors.
            !lower.contains("mmproj") && !(lower.contains("-00001-of-") || lower.contains("-00002-of-"))
        })
        .min_by_key(|f| (rank(&f.path), f.size.unwrap_or(u64::MAX), f.path.clone()))
}

pub fn base_model_from_tags(tags: &[String]) -> Option<String> {
    tags.iter()
        .filter_map(|tag| tag.strip_prefix("base_model:"))
        .find(|id| {
            !id.starts_with("quantized:")
                && !id.starts_with("finetune:")
                && !id.starts_with("adapter:")
                && !id.starts_with("merge:")
        })
        .map(str::to_string)
}

async fn resolve_tokenizer(hf: &HfClient, arg: Option<&str>, local_default: Option<PathBuf>) -> Result<TokenizerRef, CoreError> {
    if let Some(raw) = arg.map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = expand_tilde(raw);
        let path = PathBuf::from(&expanded);
        if path.exists() {
            let json_path = if path.is_dir() { path.join("tokenizer.json") } else { path };
            if !json_path.is_file() {
                return Err(CoreError::InvalidInput(format!(
                    "tokenizer path {} does not point to a tokenizer.json file",
                    json_path.display()
                )));
            }
            return Ok(TokenizerRef::Local { path: json_path.to_string_lossy().to_string() });
        }
        validate_repo(&expanded).map_err(|_| {
            CoreError::InvalidInput(format!(
                "“{raw}” is neither an existing tokenizer file nor a Hugging Face repo id (owner/name)"
            ))
        })?;
        let files = hf.repo_tree(&expanded).await?;
        if !files.iter().any(|f| f.path == "tokenizer.json") {
            return Err(CoreError::InvalidInput(format!(
                "{expanded} has no tokenizer.json file; choose a Hugging Face tokenizer repository that contains one"
            )));
        }
        return Ok(TokenizerRef::HuggingFace { repo: expanded });
    }
    if let Some(default) = local_default {
        if default.is_file() {
            return Ok(TokenizerRef::Local { path: default.to_string_lossy().to_string() });
        }
        return Err(CoreError::InvalidInput(
            "Tokenizer missing. Put tokenizer.json next to the model file, or enter a Hugging Face tokenizer repo such as HuggingFaceTB/SmolLM2-135M-Instruct.".to_string(),
        ));
    }
    Err(CoreError::InvalidInput("no tokenizer was found for this model".to_string()))
}

async fn resolve_remote_tokenizer(
    hf: &HfClient,
    repo: &str,
    files: &[HfFileInfo],
    tags: &[String],
) -> Result<(TokenizerRef, Option<String>), CoreError> {
    let base_model = base_model_from_tags(tags);
    if files.iter().any(|f| f.path == "tokenizer.json") {
        return Ok((TokenizerRef::HuggingFace { repo: repo.to_string() }, base_model));
    }
    if let Some(base) = base_model.clone() {
        if validate_repo(&base).is_ok() {
            let base_files = hf.repo_tree(&base).await?;
            if base_files.iter().any(|f| f.path == "tokenizer.json") {
                return Ok((TokenizerRef::HuggingFace { repo: base }, base_model));
            }
        }
    }
    Err(CoreError::InvalidInput(format!(
        "{repo} has no tokenizer.json and no base_model with one. Enter a tokenizer repo manually (for example HuggingFaceTB/SmolLM2-135M-Instruct)."
    )))
}

/// Validate a local file or Hugging Face repo and build an unregistered registry entry.
pub async fn validate_import(
    hf: &HfClient,
    name: &str,
    source: &str,
    tokenizer: Option<&str>,
) -> Result<ModelEntry, CoreError> {
    let name = validate_name(name)?;
    let source = source.trim();
    if source.is_empty() {
        return Err(CoreError::InvalidInput(
            "Enter a local model path or a Hugging Face repo id (owner/name).".to_string(),
        ));
    }
    let expanded = expand_tilde(source);
    let local_path = PathBuf::from(&expanded);
    let added_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let id = format!("m-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);

    if local_path.exists() {
        if !local_path.is_file() {
            return Err(CoreError::InvalidInput(format!(
                "{} is a folder. Import a .gguf or .safetensors file, or use a Hugging Face repo id.",
                local_path.display()
            )));
        }
        let ext = local_path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let size_bytes = local_path.metadata().ok().map(|m| m.len());
        return match ext.as_str() {
            "gguf" => {
                let info = validate_gguf_file(&local_path)?;
                let sibling = local_path.parent().unwrap_or_else(|| Path::new(".")).join("tokenizer.json");
                let tok = resolve_tokenizer(hf, tokenizer, Some(sibling)).await?;
                Ok(ModelEntry {
                    id,
                    name,
                    format: ModelFormat::Gguf,
                    source: ModelSource::Local { path: local_path.to_string_lossy().to_string() },
                    tokenizer: tok,
                    config: None,
                    weights_files: Vec::new(),
                    size_bytes,
                    architecture: Some(info.architecture),
                    added_at,
                    runnable: true,
                    note: Some(format!(
                        "Validated {} with {} tensors. Runs in-process with candle.",
                        local_path.display(),
                        info.tensor_count
                    )),
                    builtin: false,
                })
            }
            "safetensors" => {
                let tensors = validate_safetensors_file(&local_path)?;
                let dir = local_path.parent().unwrap_or_else(|| Path::new("."));
                let config_path = dir.join("config.json");
                if !config_path.is_file() {
                    return Err(CoreError::InvalidInput(
                        "config.json is required next to a local .safetensors file so the runner knows the architecture.".to_string(),
                    ));
                }
                let config_text = std::fs::read_to_string(&config_path)?;
                let model_type = parse_model_type(&config_text)?;
                require_supported_safetensors_arch(&model_type)?;
                let sibling = dir.join("tokenizer.json");
                let tok = resolve_tokenizer(hf, tokenizer, Some(sibling)).await?;
                Ok(ModelEntry {
                    id,
                    name,
                    format: ModelFormat::Safetensors,
                    source: ModelSource::Local { path: local_path.to_string_lossy().to_string() },
                    tokenizer: tok,
                    config: Some(ConfigRef::Local { path: config_path.to_string_lossy().to_string() }),
                    weights_files: Vec::new(),
                    size_bytes,
                    architecture: Some(model_type),
                    added_at,
                    runnable: true,
                    note: Some(format!(
                        "Validated safetensors header ({tensors} tensors) and Llama config. Runs in-process with candle; sharded local checkpoints are not supported."
                    )),
                    builtin: false,
                })
            }
            _ => Err(CoreError::InvalidInput(format!(
                "Unsupported file type “.{ext}”. Nitrogen imports .gguf and .safetensors files, or a Hugging Face repo id."
            ))),
        };
    }

    // Not a local file: treat it as a public Hugging Face repo id.
    validate_repo(&expanded).map_err(|_| {
        CoreError::InvalidInput(format!(
            "“{source}” is not an existing local file or a Hugging Face repo id (owner/name)."
        ))
    })?;
    let repo = expanded;
    let info = hf.repo_info(&repo).await?;
    if info.gated {
        return Err(CoreError::HuggingFace(format!(
            "{repo} is gated on Hugging Face. Anonymous access is not available, and Nitrogen never asks for a token."
        )));
    }
    let files = hf.repo_tree(&repo).await?;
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

    if let Some(chosen) = select_gguf_file(&gguf_files) {
        let (tok, _) = resolve_remote_tokenizer(hf, &repo, &files, &info.tags).await?;
        return Ok(ModelEntry {
            id,
            name,
            format: ModelFormat::Gguf,
            source: ModelSource::HuggingFace { repo: repo.clone() },
            tokenizer: tok,
            config: None,
            weights_files: vec![chosen.path.clone()],
            size_bytes: chosen.size,
            architecture: None,
            added_at,
            runnable: true,
            note: Some(format!(
                "Remote file validated: {repo} / {}. Weights download on the first local run. Architecture is checked when the file loads.",
                chosen.path
            )),
            builtin: false,
        });
    }

    if !safetensors_files.is_empty() {
        let config_file = files
            .iter()
            .find(|f| f.path == "config.json")
            .ok_or_else(|| CoreError::InvalidInput("config.json is missing from this repository".to_string()))?;
        let config_text = hf.get_text(&repo, &config_file.path).await?;
        let model_type = parse_model_type(&config_text)?;
        require_supported_safetensors_arch(&model_type)?;
        let (tok, _) = resolve_remote_tokenizer(hf, &repo, &files, &info.tags).await?;
        let mut weights: Vec<String> = safetensors_files.iter().map(|f| f.path.clone()).collect();
        weights.sort();
        let total: u64 = safetensors_files.iter().filter_map(|f| f.size).sum();
        return Ok(ModelEntry {
            id,
            name,
            format: ModelFormat::Safetensors,
            source: ModelSource::HuggingFace { repo: repo.clone() },
            tokenizer: tok,
            config: Some(ConfigRef::HuggingFace { repo: repo.clone(), file: "config.json".to_string() }),
            weights_files: weights,
            size_bytes: if total > 0 { Some(total) } else { None },
            architecture: Some(model_type),
            added_at,
            runnable: true,
            note: Some(format!("Validated Llama safetensors repository with {} weight files. Weights download on the first local run.", safetensors_files.len())),
            builtin: false,
        });
    }

    Err(CoreError::InvalidInput(format!(
        "{repo} contains no .gguf or .safetensors weights that Nitrogen can import."
    )))
}
