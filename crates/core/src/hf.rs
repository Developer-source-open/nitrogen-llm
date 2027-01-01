use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use futures::StreamExt;
use reqwest::header::{ACCEPT, LINK};
use reqwest::Client;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::error::CoreError;
use crate::types::{HfFileInfo, HfModelSummary, HfSearchPage, StreamEvent};

const HF_API: &str = "https://huggingface.co/api";
const HF_WEB: &str = "https://huggingface.co";
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct HfRepoInfo {
    pub id: String,
    pub gated: bool,
    pub downloads: u64,
    pub likes: u64,
    pub tags: Vec<String>,
    pub pipeline_tag: Option<String>,
    pub library_name: Option<String>,
    pub architectures: Vec<String>,
    pub last_modified: Option<String>,
}

#[derive(Clone)]
pub struct HfClient {
    http: Client,
    cache_root: PathBuf,
}

impl HfClient {
    pub fn new(http: Client, cache_root: PathBuf) -> Self {
        Self { http, cache_root }
    }

    pub fn cache_root(&self) -> &Path {
        &self.cache_root
    }

    pub fn model_dir(&self, key: &str) -> PathBuf {
        self.cache_root.join(safe_segment(key))
    }

    pub async fn search(
        &self,
        query: &str,
        gguf_only: bool,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<HfSearchPage, CoreError> {
        let mut params: Vec<(&str, String)> = vec![
            ("sort", "downloads".to_string()),
            ("direction", "-1".to_string()),
            ("limit", limit.clamp(1, 100).to_string()),
        ];
        let trimmed = query.trim();
        if !trimmed.is_empty() {
            params.push(("search", trimmed.to_string()));
        }
        if gguf_only {
            params.push(("filter", "gguf".to_string()));
        }
        if let Some(cursor) = cursor.map(str::trim).filter(|c| !c.is_empty()) {
            params.push(("cursor", cursor.to_string()));
        }
        let response = tokio::time::timeout(
            CATALOG_TIMEOUT,
            self.http.get(format!("{HF_API}/models")).query(&params).header(ACCEPT, "application/json").send(),
        )
        .await
        .map_err(|_| CoreError::HuggingFace("search request timed out".to_string()))?
        .map_err(|e| CoreError::HuggingFace(format!("search failed: {e}")))?;
        let status = response.status();
        let next_cursor = if status.is_success() {
            next_cursor_from_link(response.headers().get(LINK).and_then(|value| value.to_str().ok()))
        } else {
            None
        };
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(hf_status_error(status.as_u16(), &text));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| CoreError::HuggingFace(format!("search returned invalid JSON: {e}")))?;
        let items = value
            .as_array()
            .ok_or_else(|| CoreError::HuggingFace("search returned an unexpected shape".to_string()))?;
        Ok(HfSearchPage {
            items: items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_string();
                    let downloads = item.get("downloads").and_then(Value::as_u64).unwrap_or(0);
                    let likes = item.get("likes").and_then(Value::as_u64).unwrap_or(0);
                    let pipeline_tag = item.get("pipeline_tag").and_then(Value::as_str).map(str::to_string);
                    let gated = parse_gated(item.get("gated"));
                    let tags = item
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|tags| tags.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    let last_modified = item
                        .get("lastModified")
                        .or_else(|| item.get("last_modified"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    Some(HfModelSummary { id, downloads, likes, pipeline_tag, gated, tags, last_modified })
                })
                .collect(),
            next_cursor,
        })
    }

    pub async fn repo_info(&self, repo: &str) -> Result<HfRepoInfo, CoreError> {
        validate_repo(repo)?;
        let url = format!("{HF_API}/models/{}", encode_repo(repo));
        let response = tokio::time::timeout(
            CATALOG_TIMEOUT,
            self.http.get(&url).header(ACCEPT, "application/json").send(),
        )
        .await
        .map_err(|_| CoreError::HuggingFace(format!("metadata request for {repo} timed out")))?
        .map_err(|e| CoreError::HuggingFace(format!("metadata request for {repo} failed: {e}")))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(hf_status_error(status.as_u16(), &text));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| CoreError::HuggingFace(format!("metadata for {repo} is invalid JSON: {e}")))?;
        Ok(HfRepoInfo {
            id: value.get("id").and_then(Value::as_str).unwrap_or(repo).to_string(),
            gated: parse_gated(value.get("gated")),
            downloads: value.get("downloads").and_then(Value::as_u64).unwrap_or(0),
            likes: value.get("likes").and_then(Value::as_u64).unwrap_or(0),
            tags: value
                .get("tags")
                .and_then(Value::as_array)
                .map(|tags| tags.iter().filter_map(|t| t.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
            pipeline_tag: value.get("pipeline_tag").and_then(Value::as_str).map(str::to_string),
            library_name: value.get("library_name").and_then(Value::as_str).map(str::to_string),
            architectures: value
                .get("config")
                .and_then(|config| config.get("architectures"))
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
            last_modified: value
                .get("lastModified")
                .or_else(|| value.get("last_modified"))
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    pub async fn repo_tree(&self, repo: &str) -> Result<Vec<HfFileInfo>, CoreError> {
        validate_repo(repo)?;
        let url = format!("{HF_API}/models/{}/tree/main", encode_repo(repo));
        let response = tokio::time::timeout(
            CATALOG_TIMEOUT,
            self.http
                .get(&url)
                .query(&[("recursive", "true")])
                .header(ACCEPT, "application/json")
                .send(),
        )
        .await
        .map_err(|_| CoreError::HuggingFace(format!("file list for {repo} timed out")))?
        .map_err(|e| CoreError::HuggingFace(format!("file list for {repo} failed: {e}")))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(hf_status_error(status.as_u16(), &text));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| CoreError::HuggingFace(format!("file list for {repo} is invalid JSON: {e}")))?;
        let items = value
            .as_array()
            .ok_or_else(|| CoreError::HuggingFace(format!("file list for {repo} has an unexpected shape")))?;
        Ok(items
            .iter()
            .filter_map(|item| {
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("file");
                if kind != "file" {
                    return None;
                }
                let path = item.get("path")?.as_str()?.to_string();
                let size = item.get("size").and_then(Value::as_u64);
                Some(HfFileInfo { path, size })
            })
            .collect())
    }

    pub async fn get_text(&self, repo: &str, file: &str) -> Result<String, CoreError> {
        let bytes = self.get_bytes(repo, file, 64 * 1024 * 1024).await?;
        String::from_utf8(bytes).map_err(|_| CoreError::HuggingFace(format!("{repo}/{file} is not UTF-8 text")))
    }

    pub async fn get_bytes(&self, repo: &str, file: &str, max_bytes: usize) -> Result<Vec<u8>, CoreError> {
        validate_repo(repo)?;
        let url = resolve_url(repo, file);
        let response = tokio::time::timeout(
            CATALOG_TIMEOUT,
            self.http.get(&url).header(ACCEPT, "*/*").send(),
        )
        .await
        .map_err(|_| CoreError::HuggingFace(format!("download of {repo}/{file} timed out")))?
        .map_err(|e| CoreError::HuggingFace(format!("download of {repo}/{file} failed: {e}")))?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(hf_status_error(status.as_u16(), &text));
        }
        let bytes = tokio::time::timeout(CATALOG_TIMEOUT, response.bytes())
            .await
            .map_err(|_| CoreError::HuggingFace(format!("download of {repo}/{file} timed out")))?
            .map_err(|e| CoreError::HuggingFace(format!("download of {repo}/{file} was interrupted: {e}")))?;
        if bytes.len() > max_bytes {
            return Err(CoreError::HuggingFace(format!(
                "{repo}/{file} is larger than the {} MiB limit for metadata files",
                max_bytes / (1024 * 1024)
            )));
        }
        Ok(bytes.to_vec())
    }

    pub async fn file_exists(&self, repo: &str, file: &str) -> Result<bool, CoreError> {
        Ok(self.repo_tree(repo).await?.iter().any(|f| f.path == file))
    }

    /// Download a public repository file into `dest`, reporting progress through `tx` when given.
    pub async fn download_file(
        &self,
        repo: &str,
        file: &str,
        dest: &Path,
        label: &str,
        tx: Option<&mpsc::Sender<StreamEvent>>,
    ) -> Result<(), CoreError> {
        validate_repo(repo)?;
        if let Ok(meta) = tokio::fs::metadata(dest).await {
            if meta.len() > 0 {
                return Ok(());
            }
        }
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| CoreError::Local(format!("cannot create model cache folder {}: {e}", parent.display())))?;
        }
        let url = resolve_url(repo, file);
        let response = tokio::time::timeout(
            CATALOG_TIMEOUT,
            self.http.get(&url).header(ACCEPT, "*/*").send(),
        )
        .await
        .map_err(|_| CoreError::HuggingFace(format!("download of {file} timed out")))?
        .map_err(|e| CoreError::HuggingFace(format!("download of {file} failed: {e}")))?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(hf_status_error(status.as_u16(), &text));
        }
        let total = response.content_length();
        let part = dest.with_extension(format!(
            "{}.part",
            dest.extension().and_then(|e| e.to_str()).unwrap_or("bin")
        ));
        let _ = tokio::fs::remove_file(&part).await;
        let mut out = tokio::fs::File::create(&part)
            .await
            .map_err(|e| CoreError::Local(format!("cannot write {}: {e}", part.display())))?;
        let mut stream = response.bytes_stream();
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut last_error: Option<CoreError> = None;
        loop {
            let next = match tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, stream.next()).await {
                Err(_) => {
                    last_error = Some(CoreError::HuggingFace(format!("download of {file} stalled for 60 seconds")));
                    break;
                }
                Ok(None) => break,
                Ok(Some(Err(e))) => {
                    last_error = Some(CoreError::HuggingFace(format!("download of {file} was interrupted: {e}")));
                    break;
                }
                Ok(Some(Ok(bytes))) => bytes,
            };
            if let Err(e) = out.write_all(&next).await {
                last_error = Some(CoreError::Local(format!("cannot write {}: {e}", part.display())));
                break;
            }
            downloaded += next.len() as u64;
            if let Some(tx) = tx {
                if last_emit.elapsed() >= Duration::from_millis(250) || Some(downloaded) == total {
                    last_emit = Instant::now();
                    let progress = total.map(|t| if t > 0 { (downloaded as f64 / t as f64) as f32 } else { 0.0 });
                    let message = match (total, progress) {
                        (Some(t), Some(p)) => format!(
                            "Downloading {label}: {:.0}% ({} of {} MB)",
                            p * 100.0,
                            fmt_mb(downloaded),
                            fmt_mb(t)
                        ),
                        _ => format!("Downloading {label}: {} MB", fmt_mb(downloaded)),
                    };
                    let _ = tx
                        .send(StreamEvent::Status { stage: "download".to_string(), message, progress })
                        .await;
                }
            }
        }
        let flush = out.flush().await;
        drop(out);
        if let Some(err) = last_error {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(err);
        }
        if let Err(e) = flush {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(CoreError::Local(format!("cannot flush {}: {e}", part.display())));
        }
        if downloaded == 0 {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(CoreError::HuggingFace(format!("{repo}/{file} downloaded as an empty file")));
        }
        if let Some(t) = total {
            if downloaded != t {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(CoreError::HuggingFace(format!(
                    "download of {file} ended early ({downloaded} of {t} bytes)"
                )));
            }
        }
        if dest.exists() {
            let _ = tokio::fs::remove_file(dest).await;
        }
        tokio::fs::rename(&part, dest)
            .await
            .map_err(|e| CoreError::Local(format!("cannot move downloaded file into {}: {e}", dest.display())))?;
        Ok(())
    }
}

pub fn validate_repo(repo: &str) -> Result<(), CoreError> {
    if is_valid_repo_id(repo) {
        Ok(())
    } else {
        Err(CoreError::InvalidInput(format!(
            "“{repo}” is not a Hugging Face repo id. Use owner/name, for example HuggingFaceTB/SmolLM2-135M-Instruct."
        )))
    }
}

pub fn is_valid_repo_id(repo: &str) -> bool {
    if repo.len() > 120 || repo.contains("..") {
        return false;
    }
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    [owner, name].iter().all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    })
}

fn encode_repo(repo: &str) -> String {
    repo.split('/').map(encode_segment).collect::<Vec<_>>().join("/")
}

fn encode_segment(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn resolve_url(repo: &str, file: &str) -> String {
    let encoded_file = file.split('/').map(encode_segment).collect::<Vec<_>>().join("/");
    format!("{HF_WEB}/{}/resolve/main/{}", encode_repo(repo), encoded_file)
}

pub fn safe_join(root: &Path, relative: &str) -> Result<PathBuf, CoreError> {
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(CoreError::InvalidInput(format!("{relative} is an absolute path")));
    }
    let mut out = root.to_path_buf();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => return Err(CoreError::InvalidInput(format!("unsafe relative path: {relative}"))),
        }
    }
    Ok(out)
}

fn safe_segment(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "model".to_string()
    } else {
        cleaned
    }
}

fn next_cursor_from_link(header: Option<&str>) -> Option<String> {
    let header = header?;
    for part in header.split(',') {
        if !part.contains("rel=\"next\"") && !part.contains("rel=next") {
            continue;
        }
        let Some(start) = part.find('<') else { continue };
        let rest = &part[start + 1..];
        let Some(end) = rest.find('>') else { continue };
        let Ok(url) = reqwest::Url::parse(&rest[..end]) else { continue };
        if url.scheme() != "https" || url.host_str() != Some("huggingface.co") {
            continue;
        }
        if let Some((_, cursor)) = url.query_pairs().find(|(key, _)| key == "cursor") {
            if !cursor.is_empty() {
                return Some(cursor.into_owned());
            }
        }
    }
    None
}

fn parse_gated(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty() && s != "false",
        _ => false,
    }
}

/// Returns a short reason when Hugging Face metadata shows that a repo is not a chat model.
/// An explicit pipeline tag wins; library, tags and config architectures are fallbacks.
pub fn hf_non_chat_reason(
    pipeline_tag: Option<&str>,
    library_name: Option<&str>,
    tags: &[String],
    architectures: &[String],
) -> Option<String> {
    if let Some(tag) = pipeline_tag.map(str::trim).filter(|tag| !tag.is_empty()) {
        return if crate::types::is_non_chat_pipeline(tag) {
            Some(tag.to_ascii_lowercase())
        } else {
            None
        };
    }
    if library_name.map(|name| name.trim().eq_ignore_ascii_case("sentence-transformers")).unwrap_or(false) {
        return Some("sentence-transformers".to_string());
    }
    if tags.iter().any(|tag| {
        tag.eq_ignore_ascii_case("sentence-transformers")
            || tag.eq_ignore_ascii_case("feature-extraction")
            || tag.eq_ignore_ascii_case("text-embeddings-inference")
    }) {
        return Some("embedding".to_string());
    }
    const ENCODER_ARCHITECTURES: &[&str] = &[
        "bert",
        "distilbert",
        "roberta",
        "xlmroberta",
        "mpnet",
        "electra",
        "albert",
        "deberta",
        "clip",
        "sentencetransformer",
    ];
    if let Some(architecture) = architectures.iter().find(|architecture| {
        let lower = architecture.to_ascii_lowercase();
        ENCODER_ARCHITECTURES.iter().any(|prefix| lower.starts_with(prefix))
    }) {
        return Some(architecture.clone());
    }
    None
}

fn hf_status_error(status: u16, body: &str) -> CoreError {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    match status {
        401 | 403 => CoreError::HuggingFace(
            "this repository is gated or private; anonymous access is not available. Choose a public, ungated model."
                .to_string(),
        ),
        404 => CoreError::HuggingFace(format!("repository or file not found ({detail})")),
        429 => CoreError::HuggingFace("Hugging Face rate-limited anonymous requests; wait a moment and retry".to_string()),
        _ => CoreError::HuggingFace(format!("HTTP {status}: {detail}")),
    }
}

fn fmt_mb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_id_validation_rejects_path_tricks() {
        assert!(is_valid_repo_id("HuggingFaceTB/SmolLM2-135M-Instruct"));
        assert!(is_valid_repo_id("bartowski/Llama-3.2-1B-Instruct-GGUF"));
        assert!(!is_valid_repo_id("https://huggingface.co/a/b"));
        assert!(!is_valid_repo_id("owner/../secret"));
        assert!(!is_valid_repo_id("owner"));
        assert!(!is_valid_repo_id("owner/name/extra"));
        assert!(!is_valid_repo_id("owner/"));
    }

    #[test]
    fn non_chat_hugging_face_metadata_is_detected() {
        let tags = vec!["sentence-transformers".to_string(), "feature-extraction".to_string()];
        assert_eq!(
            hf_non_chat_reason(Some("sentence-similarity"), Some("sentence-transformers"), &tags, &["BertModel".to_string()]),
            Some("sentence-similarity".to_string())
        );
        assert_eq!(hf_non_chat_reason(Some("feature-extraction"), None, &[], &[]), Some("feature-extraction".to_string()));
        assert_eq!(hf_non_chat_reason(Some("text-to-speech"), None, &[], &[]), Some("text-to-speech".to_string()));
        assert_eq!(
            hf_non_chat_reason(Some("text-generation"), Some("transformers"), &[], &["LlamaForCausalLM".to_string()]),
            None
        );
        assert_eq!(hf_non_chat_reason(None, Some("sentence-transformers"), &tags, &[]), Some("sentence-transformers".to_string()));
        assert_eq!(hf_non_chat_reason(None, None, &tags, &[]), Some("embedding".to_string()));
        assert_eq!(hf_non_chat_reason(None, None, &[], &["BertModel".to_string()]), Some("BertModel".to_string()));
        assert_eq!(hf_non_chat_reason(None, None, &[], &["LlamaForCausalLM".to_string()]), None);
    }

    #[test]
    fn safe_join_blocks_parent_components() {
        let root = Path::new("/tmp/cache");
        assert!(safe_join(root, "tokenizer.json").is_ok());
        assert!(safe_join(root, "sub/tokenizer.json").is_ok());
        assert!(safe_join(root, "../tokenizer.json").is_err());
        assert!(safe_join(root, "/etc/passwd").is_err());
    }

    #[test]
    fn resolve_url_encodes_spaces() {
        assert_eq!(
            resolve_url("owner/repo", "dir/tokenizer config.json"),
            "https://huggingface.co/owner/repo/resolve/main/dir/tokenizer%20config.json"
        );
    }

    #[test]
    fn next_cursor_is_read_from_the_link_header() {
        let header = "<https://huggingface.co/api/models?limit=100&sort=downloads&direction=-1&cursor=eyJkb3IiOlt7ImRvd25sb2FkcyI6MX1dfQ%3D%3D>; rel=\"next\"";
        assert_eq!(
            next_cursor_from_link(Some(header)).as_deref(),
            Some("eyJkb3IiOlt7ImRvd25sb2FkcyI6MX1dfQ==")
        );
        assert_eq!(next_cursor_from_link(None), None);
        assert_eq!(
            next_cursor_from_link(Some("<https://evil.example/api/models?cursor=abc>; rel=\"next\"")),
            None
        );
        assert_eq!(
            next_cursor_from_link(Some("<https://huggingface.co/api/models?limit=100>; rel=\"prev\"")),
            None
        );
    }
}
