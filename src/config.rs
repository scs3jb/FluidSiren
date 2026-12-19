//! Configuration + model storage paths (XDG-compliant).

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// ASR provider: "whisper" | "parakeet".
    pub provider: String,
    /// Whisper ggml model name (resolved against the whisper.cpp HF repo).
    pub whisper_model: String,
    /// Language hint for whisper ("en", "auto", ...).
    pub language: String,
    /// Whether to run the Ollama enhancement pass (M3).
    pub enhance: bool,
    /// Ollama model used for enhancement.
    pub ollama_model: String,
    /// Ollama base URL.
    pub ollama_url: String,
    /// How long Ollama keeps the model resident after a request ("5m", "30m",
    /// "1h", or "-1" for forever). Longer avoids slow cold-reloads between
    /// dictations at the cost of holding RAM/VRAM.
    pub ollama_keep_alive: String,
    /// Hotkey backend: "auto" | "portal" | "evdev".
    pub hotkey_backend: String,
    /// Hotkey trigger mode: "toggle" | "push_to_talk".
    pub hotkey_mode: String,
    /// Hotkey, e.g. "F12", "Ctrl+Shift+D", "Meta+Space". Rebind from Settings.
    pub hotkey_key: String,
}

/// Default speech model for this build: Whisper turbo on a GPU build, Parakeet
/// on a CPU build (faster and more accurate there; see README "Speech models").
fn default_model() -> (&'static str, &'static str) {
    if cfg!(any(feature = "cuda", feature = "vulkan")) {
        ("whisper", "large-v3-turbo-q5_0")
    } else if cfg!(feature = "parakeet") {
        ("parakeet", "large-v3-turbo-q5_0")
    } else {
        ("whisper", "base.en")
    }
}

impl Default for Config {
    fn default() -> Self {
        let (provider, whisper_model) = default_model();
        Self {
            provider: provider.to_string(),
            whisper_model: whisper_model.to_string(),
            language: "en".to_string(),
            enhance: false,
            ollama_model: "llama3.2:3b".to_string(),
            ollama_url: "http://localhost:11434".to_string(),
            ollama_keep_alive: "30m".to_string(),
            hotkey_backend: "auto".to_string(),
            hotkey_mode: "toggle".to_string(),
            hotkey_key: "F12".to_string(),
        }
    }
}

fn dirs() -> Result<ProjectDirs> {
    ProjectDirs::from("dev", "altic", "fluidsiren")
        .context("could not resolve XDG project directories")
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;
        if path.exists() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading config {}", path.display()))?;
            Ok(toml::from_str(&text)?)
        } else {
            let cfg = Self::default();
            cfg.save()?;
            Ok(cfg)
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn config_path() -> Result<PathBuf> {
        Ok(dirs()?.config_dir().join("config.toml"))
    }

    /// Last-modified time of the config file, or `None` if it doesn't exist / can't
    /// be stat'd. A cheap change check for the live-reload pollers, so they only
    /// re-read and re-parse the file when it actually changed.
    pub fn config_mtime() -> Option<std::time::SystemTime> {
        let path = Self::config_path().ok()?;
        std::fs::metadata(path).ok()?.modified().ok()
    }

    /// Directory where downloaded ggml models live.
    pub fn models_dir() -> Result<PathBuf> {
        let dir = dirs()?.data_dir().join("models");
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    pub fn model_path(&self) -> Result<PathBuf> {
        Ok(Self::models_dir()?.join(format!("ggml-{}.bin", self.whisper_model)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_model_matches_the_build() {
        let cfg = Config::default();
        if cfg!(any(feature = "cuda", feature = "vulkan")) {
            assert_eq!(
                (cfg.provider.as_str(), cfg.whisper_model.as_str()),
                ("whisper", "large-v3-turbo-q5_0")
            );
        } else if cfg!(feature = "parakeet") {
            assert_eq!(cfg.provider, "parakeet");
        } else {
            assert_eq!(
                (cfg.provider.as_str(), cfg.whisper_model.as_str()),
                ("whisper", "base.en")
            );
        }
    }

    #[test]
    fn saved_choice_beats_the_build_default() {
        let cfg: Config =
            toml::from_str("provider = \"whisper\"\nwhisper_model = \"medium.en\"\n").unwrap();
        assert_eq!(
            (cfg.provider.as_str(), cfg.whisper_model.as_str()),
            ("whisper", "medium.en")
        );
    }
}
