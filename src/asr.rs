//! Speech-to-text providers, chosen by `config.provider`. Parakeet runs through
//! parakeet.cpp (GPU or CPU; see `parakeet_cpp`). Whisper (whisper.cpp) is
//! always built in, and is the fallback when Parakeet cannot load.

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
    /// Start loading a released model, without waiting for it.
    fn wake(&self) {}
    /// Give back the model's memory. The next `transcribe` loads it again.
    fn release(&self) {}
}

/// Where a speech model is on its way to being usable, reported while loading.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
        let config = resolve(config, crate::parakeet_cpp::gpu_backend().as_deref());
        // Tests load in this process: the test binary has no worker mode.
        let inner = if cfg!(test) {
            load_transcriber(&config, progress).await?
        } else {
            Box::new(crate::worker::Worker::load(&config, progress)?)
        };
        Ok(Self { inner, config })
    }

    /// Load the model `config` selects if it differs from the current one.
    /// Returns whether a reload was attempted; on failure the previous model stays.
    pub async fn reload_if_changed(&mut self, config: &Config, progress: Progress<'_>) -> bool {
        let new = &resolve(config, crate::parakeet_cpp::gpu_backend().as_deref());
        let old = &self.config;
        let changed = old.provider != new.provider
            || old.language != new.language
            || if new.provider == "parakeet" {
                old.parakeet_model != new.parakeet_model
                    || old.parakeet_device != new.parakeet_device
            } else {
                old.whisper_model != new.whisper_model
            };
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

    /// See [`Transcriber::wake`].
    pub fn wake(&self) {
        self.inner.wake();
    }

    /// See [`Transcriber::release`].
    pub fn release(&self) {
        self.inner.release();
    }

    /// Wrap a stand-in model, for tests that must not load a real one.
    #[cfg(test)]
    pub fn from_parts(config: Config, inner: Box<dyn Transcriber>) -> Self {
        Self { config, inner }
    }
}

/// Turn provider "auto" into the Parakeet model best for this machine's GPU
/// engine (`gpu_backend`: "cuda", "vulkan" or none).
fn resolve(config: &Config, gpu_backend: Option<&str>) -> Config {
    let mut c = config.clone();
    if c.provider == "auto" {
        c.provider = "parakeet".into();
        c.parakeet_model = crate::parakeet_cpp::auto_model(gpu_backend).into();
        c.parakeet_device = "auto".into();
    }
    c
}

/// Build the transcriber selected by `config.provider`, downloading its model on
/// first use. If Parakeet cannot load, falls back to the older sherpa-onnx
/// Parakeet (when built in), then to Whisper.
pub async fn load_transcriber(cfg: &Config, progress: Progress<'_>) -> Result<Box<dyn Transcriber>> {
    if cfg.provider == "parakeet" {
        match crate::parakeet_cpp::ParakeetCpp::load(cfg, progress).await {
            Ok(p) => return Ok(Box::new(p)),
            Err(e) => tracing::warn!("Parakeet (parakeet.cpp) failed to load: {e:#}"),
        }
        #[cfg(feature = "parakeet")]
        match crate::parakeet::Parakeet::load(cfg, progress).await {
            Ok(p) => {
                tracing::warn!("using the older English-only Parakeet (sherpa-onnx)");
                return Ok(Box::new(p));
            }
            Err(e) => tracing::warn!("sherpa-onnx Parakeet failed to load: {e:#}"),
        }
        tracing::warn!("falling back to Whisper");
    } else if cfg.provider != "whisper" {
        tracing::warn!("unknown provider '{}', using whisper", cfg.provider);
    }
    let path = ensure_whisper_model(cfg, progress).await?;
    println!("Loading whisper model '{}'...", cfg.whisper_model);
    progress(ModelStatus::Loading {
        model: cfg.whisper_model.clone(),
    });
    Ok(Box::new(Whisper::load(&path, &cfg.language)?))
}

/// Ensure the configured ggml whisper model exists locally, downloading if needed.
async fn ensure_whisper_model(cfg: &Config, progress: Progress<'_>) -> Result<std::path::PathBuf> {
    let path = cfg.model_path()?;
    if path.exists() {
        return Ok(path);
    }
    let Some(_lock) = lock_download(&path)? else {
        return Ok(path);
    };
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

/// Lock `<path>.part` so only one process downloads `path` at a time. Waits for
/// another download; `None` means it finished and `path` is ready.
pub(crate) fn lock_download(path: &Path) -> Result<Option<std::fs::File>> {
    let tmp = path.with_extension("part");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&tmp)
        .with_context(|| format!("opening {}", tmp.display()))?;
    if file.try_lock().is_err() {
        eprintln!("Waiting for another FluidSiren to download {}...", path.display());
        file.lock().context("waiting for another download")?;
    }
    if path.exists() {
        let _ = std::fs::remove_file(&tmp);
        return Ok(None);
    }
    Ok(Some(file))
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

/// Threads for CPU inference: one per physical core. Using every logical core
/// (SMT siblings too) makes inference several times slower; on a 16-core
/// 9950X3D, 32 threads took 4.4x as long as 16.
/// Never more than the threads this process may use (CPU affinity, cgroups).
pub fn cpu_threads() -> usize {
    let allowed = std::thread::available_parallelism().map_or(4, |n| n.get());
    physical_cores(std::path::Path::new("/sys/devices/system/cpu"))
        .map_or(allowed.min(4), |cores| cores.min(allowed))
}

/// Count distinct (package, core) pairs under a sysfs `cpu` directory.
fn physical_cores(sysfs_cpu: &Path) -> Option<usize> {
    let mut cores = std::collections::HashSet::new();
    for entry in std::fs::read_dir(sysfs_cpu).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name
            .strip_prefix("cpu")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let topology = entry.path().join("topology");
        let read = |f: &str| std::fs::read_to_string(topology.join(f)).ok();
        if let (Some(package), Some(core)) = (read("physical_package_id"), read("core_id")) {
            cores.insert((package.trim().to_string(), core.trim().to_string()));
        }
    }
    (!cores.is_empty()).then_some(cores.len())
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
        let threads = cpu_threads();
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
    fn physical_cores_skips_smt_siblings() {
        let tmp = tempfile::tempdir().unwrap();
        // Two cores with two threads each, plus a non-CPU entry.
        for (cpu, core) in [(0, 0), (1, 1), (2, 0), (3, 1)] {
            let t = tmp.path().join(format!("cpu{cpu}/topology"));
            std::fs::create_dir_all(&t).unwrap();
            std::fs::write(t.join("physical_package_id"), "0\n").unwrap();
            std::fs::write(t.join("core_id"), format!("{core}\n")).unwrap();
        }
        std::fs::create_dir_all(tmp.path().join("cpufreq")).unwrap();
        assert_eq!(super::physical_cores(tmp.path()), Some(2));
        assert_eq!(super::physical_cores(&tmp.path().join("missing")), None);
    }

    /// Seen 2026-12-23: two installers wrote the same `.part` file, and the
    /// slower one failed with "No such file or directory".
    #[test]
    fn a_second_download_waits_for_the_first() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model.gguf");
        let part = tmp.path().join("model.part");
        let first = super::lock_download(&path).unwrap().expect("nobody else downloads");
        let second = std::thread::spawn({
            let path = path.clone();
            move || super::lock_download(&path).unwrap().is_none()
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!second.is_finished());
        std::fs::write(&part, "model").unwrap();
        std::fs::rename(&part, &path).unwrap();
        drop(first);
        assert!(second.join().unwrap(), "the second must use the finished file");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "model");
        assert!(!part.exists());
    }

    #[test]
    fn download_percent_is_whole_and_capped() {
        assert_eq!(download_percent(0, Some(200)), Some(0));
        assert_eq!(download_percent(99, Some(200)), Some(49));
        assert_eq!(download_percent(200, Some(200)), Some(100));
        assert_eq!(download_percent(500, Some(200)), Some(100));
        assert_eq!(download_percent(10, None), None);
    }

    #[test]
    fn auto_picks_f16_on_cuda_and_q8_elsewhere() {
        let cfg = crate::config::Config::default();
        let pick = |backend| {
            let c = super::resolve(&cfg, backend);
            (c.provider, c.parakeet_model)
        };
        assert_eq!(pick(Some("cuda")), ("parakeet".into(), "tdt-0.6b-v3-f16".into()));
        assert_eq!(pick(Some("vulkan")), ("parakeet".into(), "tdt-0.6b-v3-q8_0".into()));
        assert_eq!(pick(None), ("parakeet".into(), "tdt-0.6b-v3-q8_0".into()));
        // A picked provider is kept as it is.
        let mut whisper = cfg.clone();
        whisper.provider = "whisper".into();
        assert_eq!(super::resolve(&whisper, Some("cuda")).provider, "whisper");
    }
}
