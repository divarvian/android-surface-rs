//! Zero-dependency `key = value` configuration persistence (`ConfigStore`).
//!
//! Writes atomically via a temporary sibling file + rename so settings are never
//! corrupted on unexpected termination or power loss.

use std::collections::BTreeMap;
use std::path::Path;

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

    /// Atomically write configuration to `path` (creates parent dirs if needed).
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), String> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create config dir {:?}: {}", parent, e))?;
            }
        }

        let tmp_path = path.with_extension("conf.tmp");
        let body = self.serialize();
        std::fs::write(&tmp_path, body)
            .map_err(|e| format!("Failed to write temp config {:?}: {}", tmp_path, e))?;
        std::fs::rename(&tmp_path, path).map_err(|e| {
            format!(
                "Failed to rename config {:?} -> {:?}: {}",
                tmp_path, path, e
            )
        })?;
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

    pub fn set_str(&mut self, key: &str, value: impl Into<String>) {
        self.entries.insert(key.to_string(), value.into());
    }

    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.entries.insert(
            key.to_string(),
            if value { "true" } else { "false" }.to_string(),
        );
    }

    pub fn set_u32(&mut self, key: &str, value: u32) {
        self.entries.insert(key.to_string(), value.to_string());
    }

    pub fn set_f32(&mut self, key: &str, value: f32) {
        if value.is_finite() {
            self.entries
                .insert(key.to_string(), format!("{:.2}", value));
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
    fn saves_and_loads_atomically_on_disk() {
        let mut path = std::env::temp_dir();
        path.push(format!("android_surface_test_{}.conf", std::process::id()));

        let mut store = ConfigStore::new();
        store.set_u32("target_fps", 120);
        store.set_bool("hide_from_record", true);
        store.set_str("theme", "nord_dark");
        store.save(&path).unwrap();

        let loaded = ConfigStore::load_or_default(&path);
        assert_eq!(loaded.get_u32("target_fps", 60), 120);
        assert!(loaded.get_bool("hide_from_record", false));
        assert_eq!(loaded.get_str("theme"), Some("nord_dark"));

        let _ = std::fs::remove_file(&path);
    }
}
