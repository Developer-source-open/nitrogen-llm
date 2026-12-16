use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::Serialize;

use crate::error::CoreError;

pub use nitrogen_types::{now_iso, title_from_prompt, Chat, Settings, ThemePref};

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

    fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    fn ensure(&self) -> Result<(), CoreError> {
        fs::create_dir_all(self.chats_dir())?;
        fs::create_dir_all(self.models_dir())?;
        Ok(())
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
    if let Err(first) = fs::rename(&tmp, path) {
        // Windows does not replace an existing file with rename; remove then rename.
        if path.exists() {
            fs::remove_file(path)?;
            fs::rename(&tmp, path).map_err(|_| first)?;
        } else {
            let _ = fs::remove_file(&tmp);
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
        settings.target = Target::Cloud { provider: "kilo".into(), model: "kilo-auto/free".into() };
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
    fn file_ids_cannot_escape_chat_directory() {
        assert!(validate_file_id("../settings").is_err());
        assert!(validate_file_id("abc/def").is_err());
        assert!(validate_file_id("8f0c2c1e-4a2a-4a54-a2b7-0e4d9af9f000").is_ok());
    }
}
