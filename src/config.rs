//! Configuration + model storage paths (XDG-compliant).

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// ASR provider: "auto" (best Parakeet model for this machine, see
    /// `parakeet_cpp::auto_model`) | "parakeet" (uses `parakeet_model`) | "whisper".
    pub provider: String,
    /// Parakeet GGUF model name, from huggingface.co/mudler/parakeet-cpp-gguf.
    /// v3 covers 25 European languages; "tdt-0.6b-v2-q8_0" is English only.
    pub parakeet_model: String,
    /// Where Parakeet runs: "auto" (time GPU and CPU once, keep the faster),
    /// "gpu" or "cpu".
    pub parakeet_device: String,
    /// Whisper ggml model name (resolved against the whisper.cpp HF repo).
    pub whisper_model: String,
    /// Language you speak ("en", "es", "auto", ...). Whisper listens for it.
    /// Parakeet uses it only to pick the alphabet (`parakeet_cpp::uses_latin_letters`).
    pub language: String,
    /// Unload the speech model after this many idle seconds, to free GPU
    /// memory; it loads again when a recording starts. 0 keeps it loaded.
    pub unload_after_secs: u64,
    /// Drop repeated words and spoken fillers ("uh", "um", "ah") from transcripts (`fillers.rs`).
    pub remove_fillers: bool,
    /// Write numbers in digits ("23"); off writes them in words (`numbers.rs`).
    pub format_numbers: bool,
    /// Write dates in digits ("20th", "2026"); off writes them in words.
    pub format_dates: bool,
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

/// Default Parakeet model: multilingual v3 (see README "Speech models").
pub const DEFAULT_PARAKEET_MODEL: &str = "tdt-0.6b-v3-q8_0";

/// Whisper model used when Whisper is picked: turbo on a GPU build, else a
/// small one that the CPU runs quickly.
fn default_whisper_model() -> &'static str {
    if cfg!(any(feature = "cuda", feature = "vulkan")) {
        "large-v3-turbo-q5_0"
    } else {
        "base.en"
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: "auto".to_string(),
            parakeet_model: DEFAULT_PARAKEET_MODEL.to_string(),
            parakeet_device: "auto".to_string(),
            whisper_model: default_whisper_model().to_string(),
            language: "en".to_string(),
            unload_after_secs: 60,
            remove_fillers: true,
            format_numbers: true,
            format_dates: true,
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

    /// Before Parakeet v3, new configs named Whisper base.en, which nobody had
    /// picked. Switch such a file to "auto"; the installer calls this. Returns
    /// whether it changed.
    pub fn move_old_default_to_auto() -> Result<bool> {
        let path = Self::config_path()?;
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(false);
        };
        let Some(config) = Self::from_old_default(&text)? else {
            return Ok(false);
        };
        config.save()?;
        Ok(true)
    }

    /// The config in `text` set to "auto", if it holds the old default. Every
    /// version since then also saves `parakeet_model`, so a file with that key
    /// holds a real choice.
    fn from_old_default(text: &str) -> Result<Option<Self>> {
        let keys: toml::Table = toml::from_str(text)?;
        let mut config: Self = toml::from_str(text)?;
        let old = config.provider == "whisper"
            && config.whisper_model == "base.en"
            && keys.contains_key("provider")
            && !keys.contains_key("parakeet_model");
        config.provider = "auto".into();
        Ok(old.then_some(config))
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
    fn default_is_auto_on_every_build() {
        let cfg = Config::default();
        assert_eq!(
            (cfg.provider.as_str(), cfg.parakeet_model.as_str(), cfg.parakeet_device.as_str()),
            ("auto", "tdt-0.6b-v3-q8_0", "auto")
        );
        assert!(cfg.remove_fillers && cfg.format_numbers && cfg.format_dates);
        let whisper = if cfg!(any(feature = "cuda", feature = "vulkan")) {
            "large-v3-turbo-q5_0"
        } else {
            "base.en"
        };
        assert_eq!(cfg.whisper_model, whisper);
    }

    #[test]
    fn only_the_old_default_moves_to_auto() {
        let old = "provider = \"whisper\"\nwhisper_model = \"base.en\"\nhotkey_key = \"F9\"\n";
        let moved = Config::from_old_default(old).unwrap().unwrap();
        assert_eq!((moved.provider.as_str(), moved.hotkey_key.as_str()), ("auto", "F9"));
        for kept in [
            "provider = \"whisper\"\nwhisper_model = \"small.en\"\n",
            // Picked in Settings by a version that has Parakeet v3.
            "provider = \"whisper\"\nwhisper_model = \"base.en\"\nparakeet_model = \"x\"\n",
            "provider = \"auto\"\n",
            "",
        ] {
            assert!(Config::from_old_default(kept).unwrap().is_none(), "{kept}");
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
        // A config from before these settings existed gets them on.
        assert!(cfg.format_numbers && cfg.format_dates);
    }
}
