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

/// Owns the current speech model and the settings it was loaded with.
pub struct LoadedTranscriber {
    config: Config,
    inner: Box<dyn Transcriber>,
}

impl LoadedTranscriber {
    pub async fn load(config: &Config) -> Result<Self> {
        Ok(Self {
            inner: load_transcriber(config).await?,
            config: config.clone(),
        })
    }

    pub async fn transcribe(&mut self, config: &Config, audio: &[f32]) -> Result<String> {
        let changed = self.config.provider != config.provider
            || (config.provider != "parakeet"
                && (self.config.whisper_model != config.whisper_model
                    || self.config.language != config.language));
        if changed {
            match Self::load(config).await {
                Ok(replacement) => *self = replacement,
                Err(error) => tracing::warn!(
                    provider = %config.provider,
                    whisper_model = %config.whisper_model,
                    "could not load the selected speech model; using the previous model: {error:#}"
                ),
            }
        }
        self.inner.transcribe(audio)
    }
}

/// Build the transcriber selected by `config.provider`, downloading its model on
/// first use. Falls back to Whisper for an unknown provider.
async fn load_transcriber(cfg: &Config) -> Result<Box<dyn Transcriber>> {
    match cfg.provider.as_str() {
        "parakeet" => {
            #[cfg(feature = "parakeet")]
            {
                Ok(Box::new(crate::parakeet::Parakeet::load(cfg).await?))
            }
            #[cfg(not(feature = "parakeet"))]
            {
                Err(anyhow!(
                    "Parakeet support not built in (rebuild with --features parakeet)"
                ))
            }
        }
        other => {
            if other != "whisper" {
                tracing::warn!("unknown provider '{other}', using whisper");
            }
            let path = ensure_whisper_model(cfg).await?;
            println!("Loading whisper model '{}'...", cfg.whisper_model);
            Ok(Box::new(Whisper::load(&path, &cfg.language)?))
        }
    }
}

/// Ensure the configured ggml whisper model exists locally, downloading if needed.
async fn ensure_whisper_model(cfg: &Config) -> Result<std::path::PathBuf> {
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
    stream_to_file(resp, &tmp)
        .await
        .with_context(|| format!("downloading {url}"))?;
    tokio::fs::rename(&tmp, &path).await?;
    eprintln!("Saved model to {}", path.display());
    Ok(path)
}

/// Stream an HTTP response body to `path` chunk-by-chunk so a large download never
/// has to be held fully in memory. The caller renames/extracts afterward.
pub(crate) async fn stream_to_file(resp: reqwest::Response, path: &Path) -> Result<()> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    let mut file = tokio::fs::File::create(path)
        .await
        .context("creating download file")?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("reading download chunk")?;
        file.write_all(&chunk)
            .await
            .context("writing download chunk")?;
    }
    file.flush().await.context("flushing download")?;
    Ok(())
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
