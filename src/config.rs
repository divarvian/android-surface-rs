//! Zero-dependency `key = value` configuration persistence (`ConfigStore`).
//!
//! Writes atomically via a unique sibling temporary file + `fsync` + rename so
//! settings are never corrupted on unexpected termination or power loss.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

fn sanitize_single_line(s: &str) -> String {
    s.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".tmp.{}", std::process::id()));
    PathBuf::from(os)
}

/// Human-readable `key = value` persistent configuration store.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigStore {
    entries: BTreeMap<String, String>,
}

impl ConfigStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load configuration from `path`, returning an empty store if the file does not exist.
    pub fn load_or_default(path: impl AsRef<Path>) -> Self {
        match std::fs::read_to_string(path.as_ref()) {
            Ok(content) => Self::parse(&content),
            Err(_) => Self::new(),
        }
    }

    /// Parse a `key = value` text document (ignores `#` / `;` comments and blank lines).
    pub fn parse(content: &str) -> Self {
        let mut entries = BTreeMap::new();
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if !key.is_empty() {
                    entries.insert(key.to_string(), val.to_string());
                }
            }
        }
        Self { entries }
    }

    /// Serialize all keys in deterministic sorted order.
    pub fn serialize(&self) -> String {
        let mut out = String::from("# android-surface configuration\n");
        for (k, v) in &self.entries {
            out.push_str(k);
            out.push_str(" = ");
            out.push_str(v);
            out.push('\n');
        }
        out
    }

    /// Atomically write configuration to `path` (creates parent dirs if needed,
    /// writes to `<path>.tmp.<pid>`, calls `sync_all()`, then renames into place).
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), String> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create config dir {:?}: {}", parent, e))?;
            }
        }

        let tmp_path = temp_path_for(path);
        let body = self.serialize();

        let mut file = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp config {:?}: {}", tmp_path, e))?;
        if let Err(e) = file
            .write_all(body.as_bytes())
            .and_then(|()| file.sync_all())
        {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!(
                "Failed to write/sync temp config {:?}: {}",
                tmp_path, e
            ));
        }
        drop(file);

        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!(
                "Failed to rename config {:?} -> {:?}: {}",
                tmp_path, path, e
            ));
        }
        Ok(())
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        match self.get_str(key).map(|s| s.to_ascii_lowercase()) {
            Some(ref s) if s == "true" || s == "1" || s == "yes" => true,
            Some(ref s) if s == "false" || s == "0" || s == "no" => false,
            _ => default,
        }
    }

    pub fn get_u32(&self, key: &str, default: u32) -> u32 {
        self.get_str(key)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(default)
    }

    pub fn get_f32(&self, key: &str, default: f32) -> f32 {
        self.get_str(key)
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }

    /// Store a string entry, stripping `\r` and `\n` so values cannot inject new lines.
    pub fn set_str(&mut self, key: &str, value: impl Into<String>) {
        let clean_key = sanitize_single_line(key);
        let raw_val = value.into();
        let clean_val = sanitize_single_line(&raw_val);
        if !clean_key.is_empty() {
            self.entries.insert(clean_key, clean_val);
        }
    }

    pub fn set_bool(&mut self, key: &str, value: bool) {
        let clean_key = sanitize_single_line(key);
        if !clean_key.is_empty() {
            self.entries
                .insert(clean_key, if value { "true" } else { "false" }.to_string());
        }
    }

    pub fn set_u32(&mut self, key: &str, value: u32) {
        let clean_key = sanitize_single_line(key);
        if !clean_key.is_empty() {
            self.entries.insert(clean_key, value.to_string());
        }
    }

    pub fn set_f32(&mut self, key: &str, value: f32) {
        if value.is_finite() {
            let clean_key = sanitize_single_line(key);
            if !clean_key.is_empty() {
                self.entries.insert(clean_key, format!("{:.2}", value));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_round_trips_config_store() {
        let raw = r#"
            # Comment line
            ; Semicolon comment
            target_fps = 90
            power_saving = false
            theme = cyber_cyan
            win_x = 123.50
            bad_num = nope
        "#;
        let parsed = ConfigStore::parse(raw);
        assert_eq!(parsed.get_u32("target_fps", 60), 90);
        assert!(!parsed.get_bool("power_saving", true));
        assert_eq!(parsed.get_str("theme"), Some("cyber_cyan"));
        assert!((parsed.get_f32("win_x", 0.0) - 123.5).abs() < 1e-3);
        assert_eq!(parsed.get_u32("bad_num", 42), 42);
        assert_eq!(parsed.get_u32("missing", 77), 77);

        let serialized = parsed.serialize();
        let reparsed = ConfigStore::parse(&serialized);
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn sanitizes_newlines_in_set_str_and_saves_atomically() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "android_surface_test_atomic_{}.conf",
            std::process::id()
        ));

        let mut store = ConfigStore::new();
        store.set_u32("target_fps", 120);
        store.set_bool("hide_from_record", true);
        store.set_str("theme", "nord_dark\r\ninjected = evil");
        store.save(&path).unwrap();

        // Unique temp file must have been renamed away cleanly
        assert!(!temp_path_for(&path).exists());

        let loaded = ConfigStore::load_or_default(&path);
        assert_eq!(loaded.get_u32("target_fps", 60), 120);
        assert!(loaded.get_bool("hide_from_record", false));
        assert_eq!(loaded.get_str("theme"), Some("nord_darkinjected = evil"));
        assert_eq!(loaded.get_str("injected"), None);

        let _ = std::fs::remove_file(&path);
    }
}
