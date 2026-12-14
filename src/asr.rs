//! Speech-to-text providers. Whisper (whisper.cpp) is the always-available
//! default; Parakeet (NVIDIA NeMo transducer via sherpa-onnx) is an optional
//! provider selected by `config.provider`.

use crate::config::Config;
use anyhow::{anyhow, Context, Result};
use std::path::Path;
use std::sync::Mutex;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

const HF_BASE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

/// A loaded speech-to-text model. Implementations transcribe 16 kHz mono f32
/// audio. `Send` so the engine can own it on its worker thread.
pub trait Transcriber: Send {
    fn transcribe(&self, audio_16k_mono: &[f32]) -> Result<String>;
}

/// Where a speech model is on its way to being usable, reported while loading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelStatus {
    /// Fetching the model; `percent` is `None` when the size is unknown.
    Downloading { model: String, percent: Option<u8> },
    /// Reading the model from disk into memory.
    Loading { model: String },
}

/// Receives [`ModelStatus`] updates while a model is downloaded and loaded.
pub type Progress<'a> = &'a dyn Fn(ModelStatus);

/// Owns the current speech model and the settings it was loaded with.
pub struct LoadedTranscriber {
    config: Config,
    inner: Box<dyn Transcriber>,
}

impl LoadedTranscriber {
    pub async fn load(config: &Config, progress: Progress<'_>) -> Result<Self> {
        Ok(Self {
            inner: load_transcriber(config, progress).await?,
            config: config.clone(),
        })
    }

    /// Load the model `config` selects if it differs from the current one.
    /// Returns whether a reload was attempted; on failure the previous model stays.
    pub async fn reload_if_changed(&mut self, config: &Config, progress: Progress<'_>) -> bool {
        let changed = self.config.provider != config.provider
            || (config.provider != "parakeet"
                && (self.config.whisper_model != config.whisper_model
                    || self.config.language != config.language));
        if changed {
            match Self::load(config, progress).await {
                Ok(replacement) => *self = replacement,
                Err(error) => tracing::warn!(
                    provider = %config.provider,
                    whisper_model = %config.whisper_model,
                    "could not load the selected speech model; using the previous model: {error:#}"
                ),
            }
        }
        changed
    }

    pub fn transcribe(&self, audio: &[f32]) -> Result<String> {
        self.inner.transcribe(audio)
    }
}

/// Build the transcriber selected by `config.provider`, downloading its model on
/// first use. Falls back to Whisper for an unknown provider.
async fn load_transcriber(cfg: &Config, progress: Progress<'_>) -> Result<Box<dyn Transcriber>> {
    match cfg.provider.as_str() {
        "parakeet" => {
            #[cfg(feature = "parakeet")]
            {
                Ok(Box::new(crate::parakeet::Parakeet::load(cfg, progress).await?))
            }
            #[cfg(not(feature = "parakeet"))]
            {
                let _ = progress;
                Err(anyhow!(
                    "Parakeet support not built in (rebuild with --features parakeet)"
                ))
            }
        }
        other => {
            if other != "whisper" {
                tracing::warn!("unknown provider '{other}', using whisper");
            }
            let path = ensure_whisper_model(cfg, progress).await?;
            println!("Loading whisper model '{}'...", cfg.whisper_model);
            progress(ModelStatus::Loading {
                model: cfg.whisper_model.clone(),
            });
            Ok(Box::new(Whisper::load(&path, &cfg.language)?))
        }
    }
}

/// Ensure the configured ggml whisper model exists locally, downloading if needed.
async fn ensure_whisper_model(cfg: &Config, progress: Progress<'_>) -> Result<std::path::PathBuf> {
    let path = cfg.model_path()?;
    if path.exists() {
        return Ok(path);
    }
    let url = format!("{HF_BASE}/ggml-{}.bin", cfg.whisper_model);
    eprintln!(
        "Downloading whisper model '{}' (one-time)...",
        cfg.whisper_model
    );

    let resp = reqwest::get(&url)
        .await
        .with_context(|| format!("GET {url}"))?;
    if !resp.status().is_success() {
        return Err(anyhow!(
            "model download failed ({}): {}",
            resp.status(),
            url
        ));
    }
    // Stream to disk so the whole (hundreds of MB) model never sits in RAM.
    let tmp = path.with_extension("part");
    let model = cfg.whisper_model.clone();
    stream_to_file(resp, &tmp, &|percent| {
        progress(ModelStatus::Downloading {
            model: model.clone(),
            percent,
        })
    })
        .await
        .with_context(|| format!("downloading {url}"))?;
    tokio::fs::rename(&tmp, &path).await?;
    eprintln!("Saved model to {}", path.display());
    Ok(path)
}

/// Stream an HTTP response body to `path` chunk-by-chunk so a large download never
/// has to be held fully in memory. The caller renames/extracts afterward.
/// `on_percent` is called once up front and again each time the whole-number
/// percentage changes (always `None` when the server sends no length).
pub(crate) async fn stream_to_file(
    resp: reqwest::Response,
    path: &Path,
    on_percent: &dyn Fn(Option<u8>),
) -> Result<()> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    let mut file = tokio::fs::File::create(path)
        .await
        .context("creating download file")?;
    let total = resp.content_length().filter(|&n| n > 0);
    let mut received = 0u64;
    let mut last = download_percent(received, total);
    on_percent(last);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("reading download chunk")?;
        file.write_all(&chunk)
            .await
            .context("writing download chunk")?;
        received += chunk.len() as u64;
        let percent = download_percent(received, total);
        if percent != last {
            last = percent;
            on_percent(percent);
        }
    }
    file.flush().await.context("flushing download")?;
    Ok(())
}

fn download_percent(received: u64, total: Option<u64>) -> Option<u8> {
    total.map(|total| (received.min(total) * 100 / total) as u8)
}

/// A loaded whisper model.
pub struct Whisper {
    state: Mutex<WhisperState>,
    language: String,
    threads: i32,
}

impl Whisper {
    pub fn load(model_path: &Path, language: &str) -> Result<Self> {
        let ctx = WhisperContext::new_with_params(
            model_path.to_str().context("non-utf8 model path")?,
            WhisperContextParameters::default(),
        )
        .context("loading whisper model")?;
        let state = ctx.create_state().context("creating whisper state")?;
        // The CPU backend can slow down sharply when it uses every logical core.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(4));
        Ok(Self {
            state: Mutex::new(state),
            language: language.to_string(),
            threads: threads as i32,
        })
    }
}

impl Transcriber for Whisper {
    fn transcribe(&self, audio_16k_mono: &[f32]) -> Result<String> {
        let mut state = self.state.lock().unwrap();
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(self.threads);
        // Each dictation is independent even though the inference buffers are reused.
        params.set_no_context(true);
        params.set_translate(false);
        if self.language != "auto" {
            params.set_language(Some(&self.language));
        }
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        state
            .full(params, audio_16k_mono)
            .context("whisper inference")?;

        let n = state.full_n_segments().context("segment count")?;
        let mut text = String::new();
        for i in 0..n {
            text.push_str(&state.full_get_segment_text(i).unwrap_or_default());
        }
        Ok(text.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::download_percent;

    #[test]
    fn download_percent_is_whole_and_capped() {
        assert_eq!(download_percent(0, Some(200)), Some(0));
        assert_eq!(download_percent(99, Some(200)), Some(49));
        assert_eq!(download_percent(200, Some(200)), Some(100));
        assert_eq!(download_percent(500, Some(200)), Some(100));
        assert_eq!(download_percent(10, None), None);
    }
}
