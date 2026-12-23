//! Settings live in `docbox.toml` in the app's data folder
//! (~/Library/Application Support/DocBox). The GUI is the editor; everything
//! has a default, so a missing file is fine. API keys are never written here
//! (see secrets.rs).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// The SQLite file holding the document details.
    pub database_path: String,
    /// Where the original documents are kept (in one folder per year added).
    pub library_dir: String,
    /// The network share the library is on (noted while it's connected), so it can be reconnected.
    pub library_share: String,
    /// An AI has been picked and checked (or this is an older copy, from before that was asked).
    pub ai_set_up: bool,
    /// Don't offer an update before this day.
    pub update_later: String,
    /// Which AI files documents: "ollama", "gemini", "claude", "openai" or "local".
    pub ai_provider: String,
    pub ollama_url: String,
    /// Ollama model for filing ("" or not installed = pick the best installed one).
    pub model: String,
    /// A folder watched for new files to add (e.g. where the scanner saves); "" = none.
    pub inbox_dir: String,
    /// The scanner's address; "" = find it on the network.
    pub scanner_address: String,
    /// Scan settings, as last used.
    pub scan_dpi: u32,
    pub scan_color: bool,
    pub scan_a4: bool,
    /// Move added files into the library (true) or copy them, leaving the original (false).
    pub move_on_add: bool,
    /// Ask the AI to read images when Apple's text recognition finds nothing.
    pub ai_reads_images: bool,
    pub gemini_model: String,
    pub claude_model: String,
    pub openai_model: String,
    pub local_url: String,
    pub local_model: String,
    pub gemini_key_saved: bool,
    pub claude_key_saved: bool,
    pub openai_key_saved: bool,
    pub local_key_saved: bool,
    /// How the grid is sorted: "added" (newest first) or "date" (document date, newest first).
    pub sort: String,
    /// Thumbnail size in points.
    pub thumb_size: f32,
}

/// ~/Library/Application Support/DocBox; created if missing. DOCBOX_DATA overrides (testing).
pub fn data_dir() -> PathBuf {
    let d = match std::env::var_os("DOCBOX_DATA") {
        Some(p) => PathBuf::from(p),
        None => dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("DocBox"),
    };
    let _ = std::fs::create_dir_all(&d);
    d
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database_path: data_dir().join("docbox.db").display().to_string(),
            library_dir: dirs::document_dir().unwrap_or_else(|| PathBuf::from(".")).join("DocBox Library").display().to_string(),
            library_share: String::new(),
            ai_set_up: false,
            update_later: String::new(),
            ai_provider: "ollama".into(),
            ollama_url: "http://localhost:11434".into(),
            model: "gemma4:12b".into(),
            inbox_dir: String::new(),
            scanner_address: String::new(),
            scan_dpi: 300,
            scan_color: true,
            scan_a4: false,
            // Strangers don't expect a dropped file to disappear from where it was.
            move_on_add: false,
            ai_reads_images: true,
            gemini_model: String::new(),
            claude_model: String::new(),
            openai_model: String::new(),
            local_url: "http://localhost:1234/v1".into(),
            local_model: String::new(),
            gemini_key_saved: false,
            claude_key_saved: false,
            openai_key_saved: false,
            local_key_saved: false,
            sort: "added".into(),
            thumb_size: 150.0,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut cfg: Config = std::fs::read_to_string(data_dir().join("docbox.toml")).ok().and_then(|s| Self::read(&s)).unwrap_or_default();
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if let Some(v) = env("DOCBOX_DB") { cfg.database_path = v; }
        if let Some(v) = env("DOCBOX_LIBRARY") { cfg.library_dir = v; }
        if let Some(v) = env("DOCBOX_AI") { cfg.ai_provider = v; }
        if let Some(v) = env("OLLAMA_MODEL") { cfg.model = v; }
        cfg
    }

    /// Settings from the file's text. Files from before 0.2 keep what was the default then.
    fn read(s: &str) -> Option<Self> {
        let mut c: Config = toml::from_str(s).map_err(|e| eprintln!("warning: docbox.toml ignored: {e}")).ok()?;
        let has = |k: &str| s.lines().any(|l| l.split('=').next().is_some_and(|n| n.trim() == k));
        if !has("ai_set_up") {
            c.ai_set_up = true;
            if !has("move_on_add") {
                c.move_on_add = true;
            }
        }
        Some(c)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let body = format!(
            "# DocBox settings. Edit them in the app (Settings); this file is rewritten when you save.\n# API keys are kept in the Keychain, not here.\n{}",
            toml::to_string_pretty(self)?
        );
        std::fs::write(data_dir().join("docbox.toml"), body)?;
        Ok(())
    }

    pub fn library(&self) -> PathBuf {
        PathBuf::from(&self.library_dir)
    }

    /// Whether the library folder can be used right now (a network share may be unmounted).
    pub fn library_ok(&self) -> bool {
        let p = self.library();
        p.is_dir() && std::fs::read_dir(&p).is_ok()
    }

    /// The key for a cloud provider, from the Keychain (only read when needed).
    pub fn key(&self, provider: &str) -> String {
        crate::secrets::get(provider)
    }
}

/// Where cached thumbnails and page pictures go (on this Mac, not in the library).
pub fn cache_dir(kind: &str) -> PathBuf {
    let d = data_dir().join(kind);
    let _ = std::fs::create_dir_all(&d);
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn older_settings_keep_their_ways() {
        let old = Config::read("ai_provider = \"ollama\"\n").unwrap();
        assert!(old.ai_set_up && old.move_on_add);
        let new = Config::read("ai_set_up = false\n").unwrap();
        assert!(!new.ai_set_up && !new.move_on_add);
        assert!(!Config::default().ai_set_up && !Config::default().move_on_add);
    }
}
