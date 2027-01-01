use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::Serialize;

use crate::error::CoreError;

pub use nitrogen_types::{now_iso, title_from_prompt, Chat, Settings, Skill, ThemePref};
use nitrogen_types::ImportedProvider;

const PROVIDER_LIMIT: usize = 32;
use serde::Deserialize;

#[derive(Debug, Clone)]
pub struct DataStore {
    root: PathBuf,
}

impl DataStore {
    pub fn from_os() -> Result<Self, CoreError> {
        let dirs = ProjectDirs::from("dev", "Nitrogen", "NitrogenLLM")
            .ok_or_else(|| CoreError::Local("this system has no application data directory".to_string()))?;
        let store = Self { root: dirs.data_dir().to_path_buf() };
        store.ensure()?;
        Ok(store)
    }

    pub fn at(root: PathBuf) -> Result<Self, CoreError> {
        let store = Self { root };
        store.ensure()?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn chats_dir(&self) -> PathBuf {
        self.root.join("chats")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    pub fn registry_path(&self) -> PathBuf {
        self.root.join("models.json")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    fn composio_key_path(&self) -> PathBuf {
        self.root.join("composio.key")
    }

    fn integrations_path(&self) -> PathBuf {
        self.root.join("integrations.json")
    }

    fn providers_path(&self) -> PathBuf {
        self.root.join("providers.json")
    }

    fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// Imported provider configs, including API keys. Stored locally with owner-only permissions.
    pub fn load_imported_providers(&self) -> Vec<ImportedProvider> {
        let Ok(text) = fs::read_to_string(self.providers_path()) else {
            return Vec::new();
        };
        let items: Vec<ImportedProvider> = match serde_json::from_str(&text) {
            Ok(items) => items,
            Err(err) => {
                tracing::warn!("providers.json is unreadable ({err}); ignoring imported providers");
                return Vec::new();
            }
        };
        let mut out: Vec<ImportedProvider> = Vec::new();
        for item in items {
            let Some(preset) = nitrogen_types::provider_preset(&item.preset) else {
                continue;
            };
            let key = item.api_key.trim();
            if key.len() > 512 || !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
                continue;
            }
            if preset.requires_key && key.is_empty() {
                continue;
            }
            if out.iter().any(|existing| existing.preset == preset.id) {
                continue;
            }
            out.push(ImportedProvider {
                preset: preset.id.to_string(),
                name: preset.name.to_string(),
                api_key: key.to_string(),
            });
            if out.len() >= PROVIDER_LIMIT {
                break;
            }
        }
        out
    }

    pub fn save_imported_providers(&self, providers: &[ImportedProvider]) -> Result<(), CoreError> {
        write_secret_json_atomic(&self.providers_path(), &providers)
    }

    fn ensure(&self) -> Result<(), CoreError> {
        fs::create_dir_all(self.chats_dir())?;
        fs::create_dir_all(self.models_dir())?;
        let skills = self.skills_dir();
        let seed = !skills.exists();
        fs::create_dir_all(&skills)?;
        if seed {
            crate::skills::seed_bundled(&skills)?;
        }
        Ok(())
    }

    pub fn list_skills(&self) -> Vec<Skill> {
        crate::skills::list_skills(&self.skills_dir())
    }

    pub fn enabled_skills(&self, ids: &[String]) -> Vec<Skill> {
        crate::skills::enabled_skills(&self.skills_dir(), ids)
    }

    pub fn save_skill(&self, name: &str, description: &str, instructions: &str) -> Result<Skill, CoreError> {
        crate::skills::save_skill(&self.skills_dir(), name, description, instructions)
    }

    pub fn delete_skill(&self, id: &str) -> Result<(), CoreError> {
        crate::skills::delete_skill(&self.skills_dir(), id)
    }

    /// BYO Composio key, stored only in the local app-data folder with owner-only permissions on Unix.
    pub fn load_composio_key(&self) -> Option<String> {
        let text = fs::read_to_string(self.composio_key_path()).ok()?;
        let key = text.trim().to_string();
        if key.is_empty() {
            None
        } else {
            Some(key)
        }
    }

    pub fn save_composio_key(&self, key: &str) -> Result<(), CoreError> {
        let clean = key.trim();
        if clean.is_empty() || clean.len() > 512 || !clean.chars().all(|c| c.is_ascii_graphic()) {
            return Err(CoreError::InvalidInput(
                "Enter a valid Composio API key (printable ASCII, no spaces).".to_string(),
            ));
        }
        let path = self.composio_key_path();
        let tmp = path.with_extension("key.tmp");
        let write_result = (|| -> std::io::Result<()> {
            #[cfg(unix)]
            {
                use std::io::Write;
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&tmp)?;
                file.write_all(clean.as_bytes())?;
                file.sync_all()?;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
            }
            #[cfg(not(unix))]
            {
                fs::write(&tmp, clean)?;
            }
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(first) = fs::rename(&tmp, &path) {
            if path.exists() {
                fs::remove_file(&path)?;
                fs::rename(&tmp, &path).map_err(|_| first)?;
            } else {
                let _ = fs::remove_file(&tmp);
                return Err(first.into());
            }
        }
        Ok(())
    }

    pub fn clear_composio_key(&self) -> Result<(), CoreError> {
        match fs::remove_file(self.composio_key_path()) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// Stable app-generated user id for Composio; never derived from a name or email.
    pub fn composio_user_id(&self) -> Result<String, CoreError> {
        #[derive(Serialize, Deserialize, Default)]
        struct IntegrationsFile {
            #[serde(default)]
            user_id: String,
        }
        let path = self.integrations_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(file) = serde_json::from_str::<IntegrationsFile>(&text) {
                let id = file.user_id.trim();
                if validate_file_id(id).is_ok() {
                    return Ok(id.to_string());
                }
            }
        }
        let id = format!("nitrogen-{}", uuid::Uuid::new_v4().simple());
        write_json_atomic(&path, &IntegrationsFile { user_id: id.clone() })?;
        Ok(id)
    }

    pub fn load_settings(&self) -> Settings {
        match fs::read_to_string(self.settings_path()) {
            Ok(text) => serde_json::from_str::<Settings>(&text)
                .map(|s| s.sanitized())
                .unwrap_or_else(|err| {
                    tracing::warn!("settings.json is unreadable ({err}); using defaults");
                    Settings::default()
                }),
            Err(_) => Settings::default(),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<Settings, CoreError> {
        let clean = settings.sanitized();
        write_json_atomic(&self.settings_path(), &clean)?;
        Ok(clean)
    }

    pub fn list_chats(&self) -> Vec<Chat> {
        let Ok(entries) = fs::read_dir(self.chats_dir()) else {
            return Vec::new();
        };
        let mut chats: Vec<Chat> = entries
            .flatten()
            .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("json"))
            .filter_map(|entry| {
                let text = fs::read_to_string(entry.path()).ok()?;
                match serde_json::from_str::<Chat>(&text) {
                    Ok(chat) => Some(chat),
                    Err(err) => {
                        tracing::warn!("skipping unreadable chat {}: {err}", entry.path().display());
                        None
                    }
                }
            })
            .collect();
        chats.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        chats
    }

    pub fn load_chat(&self, id: &str) -> Result<Chat, CoreError> {
        validate_file_id(id)?;
        let path = self.chats_dir().join(format!("{id}.json"));
        let text = fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save_chat(&self, chat: &Chat) -> Result<Chat, CoreError> {
        validate_file_id(&chat.id)?;
        let mut saved = chat.clone();
        if saved.title.trim().is_empty() {
            saved.title = title_from_prompt(saved.messages.first().map(|m| m.content.as_str()).unwrap_or(""));
        }
        saved.title = saved.title.trim().chars().take(90).collect();
        saved.updated_at = now_iso();
        if saved.created_at.is_empty() {
            saved.created_at = saved.updated_at.clone();
        }
        write_json_atomic(&self.chats_dir().join(format!("{}.json", saved.id)), &saved)?;
        Ok(saved)
    }

    pub fn delete_chat(&self, id: &str) -> Result<(), CoreError> {
        validate_file_id(id)?;
        let path = self.chats_dir().join(format!("{id}.json"));
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

pub fn validate_file_id(id: &str) -> Result<(), CoreError> {
    if id.is_empty()
        || id.len() > 80
        || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(CoreError::InvalidInput(format!("invalid identifier: {id}")));
    }
    Ok(())
}

pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text)?;
    replace_atomic(&tmp, path)
}

/// Writes JSON with owner-only permissions (0600 on Unix) and replaces the file atomically.
pub fn write_secret_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    let result = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(not(unix))]
        {
            fs::write(&tmp, text)?;
        }
        Ok(())
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    replace_atomic(&tmp, path)
}

fn replace_atomic(tmp: &Path, path: &Path) -> Result<(), CoreError> {
    if let Err(first) = fs::rename(tmp, path) {
        // Windows does not replace an existing file with rename; remove then rename.
        if path.exists() {
            fs::remove_file(path)?;
            fs::rename(tmp, path).map_err(|_| first)?;
        } else {
            let _ = fs::remove_file(tmp);
            return Err(first.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ChatMessage, Target};

    #[test]
    fn title_collapses_whitespace_and_caps_length() {
        assert_eq!(title_from_prompt("  hello \n  world "), "hello world");
        let long = "word ".repeat(30);
        let title = title_from_prompt(&long);
        assert!(title.chars().count() <= 61);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn store_round_trips_chats_and_settings() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::at(dir.path().to_path_buf()).unwrap();
        let mut settings = store.load_settings();
        assert_eq!(settings.target, Target::Auto);
        settings.target = Target::Cloud { provider: "nitrogen-cloud".into(), model: "Qwen/Qwen3-8B".into() };
        settings.endpoint_port = 12345;
        store.save_settings(&settings).unwrap();
        assert_eq!(store.load_settings().target, settings.target);

        let mut chat = Chat::new("Untitled");
        chat.messages.push(ChatMessage::new(crate::types::Role::User, "First prompt"));
        let saved = store.save_chat(&chat).unwrap();
        assert_eq!(saved.title, "Untitled");
        let listed = store.list_chats();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, chat.id);
        store.delete_chat(&chat.id).unwrap();
        assert!(store.list_chats().is_empty());
    }

    #[test]
    fn composio_key_is_stored_locally_and_user_id_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::at(dir.path().to_path_buf()).unwrap();
        assert!(store.load_composio_key().is_none());
        assert!(store.save_composio_key("bad key with spaces").is_err());
        assert!(store.save_composio_key("ak_test_12345").is_ok());
        assert_eq!(store.load_composio_key().as_deref(), Some("ak_test_12345"));
        let first = store.composio_user_id().unwrap();
        assert_eq!(first, store.composio_user_id().unwrap());
        assert!(!first.contains('@'));
        store.clear_composio_key().unwrap();
        assert!(store.load_composio_key().is_none());
        assert_eq!(store.list_skills().len(), 3);
    }

    #[test]
    fn imported_providers_are_filtered_and_saved_with_owner_only_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::at(dir.path().to_path_buf()).unwrap();
        assert!(store.load_imported_providers().is_empty());
        let saved = vec![
            crate::types::ImportedProvider { preset: "pollinations".into(), name: "Old name".into(), api_key: "".into() },
            crate::types::ImportedProvider { preset: "openrouter".into(), name: "OpenRouter".into(), api_key: "sk-local-secret-123".into() },
        ];
        store.save_imported_providers(&saved).unwrap();
        let loaded = store.load_imported_providers();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].preset, "pollinations");
        assert_eq!(loaded[0].name, "Pollinations (free)");
        assert_eq!(loaded[1].api_key, "sk-local-secret-123");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.root().join("providers.json")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Bad entries in a tampered file are dropped on load.
        fs::write(
            store.root().join("providers.json"),
            r#"[{"preset":"openrouter","name":"x","api_key":"bad key with spaces"},{"preset":"unknown","name":"x","api_key":"sk-12345678"},{"preset":"groq","name":"x","api_key":"sk-valid-123456"}]"#,
        )
        .unwrap();
        let rel = store.load_imported_providers();
        assert_eq!(rel.len(), 1);
        assert_eq!(rel[0].preset, "groq");
    }

    #[test]
    fn file_ids_cannot_escape_chat_directory() {
        assert!(validate_file_id("../settings").is_err());
        assert!(validate_file_id("abc/def").is_err());
        assert!(validate_file_id("8f0c2c1e-4a2a-4a54-a2b7-0e4d9af9f000").is_ok());
    }
}
