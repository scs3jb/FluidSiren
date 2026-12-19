//! Parakeet TDT (NVIDIA NeMo transducer) ASR via sherpa-onnx — fast, accurate
//! English dictation. The model (~460 MB download, int8) is fetched on first use.

use crate::asr::{ModelStatus, Progress, Transcriber};
use crate::config::Config;
use anyhow::{anyhow, Context, Result};
use sherpa_rs::transducer::{TransducerConfig, TransducerRecognizer};
use std::path::PathBuf;
use std::sync::Mutex;

const MODEL_NAME: &str = "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8";
const MODEL_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2";

/// A loaded Parakeet recognizer. `transcribe` needs `&mut`, so it's behind a
/// `Mutex` to fit the `&self` [`Transcriber`] interface.
pub struct Parakeet {
    rec: Mutex<TransducerRecognizer>,
}

impl Parakeet {
    pub async fn load(_cfg: &Config, progress: Progress<'_>) -> Result<Self> {
        let dir = ensure_model(progress).await?;
        let p = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let threads = crate::asr::cpu_threads() as i32;
        let config = TransducerConfig {
            encoder: p("encoder.int8.onnx"),
            decoder: p("decoder.int8.onnx"),
            joiner: p("joiner.int8.onnx"),
            tokens: p("tokens.txt"),
            num_threads: threads,
            sample_rate: 16000,
            feature_dim: 80,
            decoding_method: "greedy_search".into(),
            model_type: "nemo_transducer".into(),
            ..Default::default()
        };
        println!("Loading Parakeet model...");
        progress(ModelStatus::Loading {
            model: "Parakeet".into(),
        });
        let rec =
            TransducerRecognizer::new(config).map_err(|e| anyhow!("loading Parakeet: {e}"))?;
        Ok(Self {
            rec: Mutex::new(rec),
        })
    }
}

impl Transcriber for Parakeet {
    fn transcribe(&self, audio_16k_mono: &[f32]) -> Result<String> {
        let mut rec = self.rec.lock().unwrap();
        Ok(rec.transcribe(16000, audio_16k_mono).trim().to_string())
    }
}

/// Ensure the Parakeet model is downloaded and extracted; return its directory.
async fn ensure_model(progress: Progress<'_>) -> Result<PathBuf> {
    let models = Config::models_dir()?;
    let dir = models.join(MODEL_NAME);
    if dir.join("encoder.int8.onnx").exists() {
        return Ok(dir);
    }

    let archive = models.join(format!("{MODEL_NAME}.tar.bz2"));
    eprintln!("Downloading Parakeet model (~460 MB, one-time)...");
    let resp = reqwest::get(MODEL_URL)
        .await
        .with_context(|| format!("GET {MODEL_URL}"))?;
    if !resp.status().is_success() {
        return Err(anyhow!("Parakeet download failed: {}", resp.status()));
    }
    // Stream to disk to avoid holding the whole ~460 MB archive in RAM.
    crate::asr::stream_to_file(resp, &archive, &|percent| {
        progress(ModelStatus::Downloading {
            model: "Parakeet".into(),
            percent,
        })
    })
        .await
        .context("downloading Parakeet archive")?;

    eprintln!("Extracting Parakeet model...");
    extract(&archive, &models)?;
    let _ = std::fs::remove_file(&archive);
    eprintln!("Parakeet model ready at {}", dir.display());
    Ok(dir)
}

/// Unpack the model archive into `models`. Unpacks to a staging folder first
/// and moves the model folder into place only when tar succeeds, so a failed
/// or cut-short extract never looks like a ready model.
fn extract(archive: &std::path::Path, models: &std::path::Path) -> Result<()> {
    let staging = models.join(format!("{MODEL_NAME}.partial"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let status = std::process::Command::new("tar")
        .arg("xjf")
        .arg(archive)
        .arg("-C")
        .arg(&staging)
        .status()
        .context("running tar to extract Parakeet model")?;
    let unpacked = staging.join(MODEL_NAME);
    if !status.success() || !unpacked.join("encoder.int8.onnx").exists() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(anyhow!("Parakeet model extraction failed"));
    }
    let dir = models.join(MODEL_NAME);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&unpacked, &dir).context("moving Parakeet model into place")?;
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build `<MODEL_NAME>.tar.bz2` holding an encoder of `size` random bytes.
    fn archive(root: &std::path::Path, size: usize) -> std::path::PathBuf {
        let src = root.join("src").join(MODEL_NAME);
        std::fs::create_dir_all(&src).unwrap();
        let noise: Vec<u8> = (0..size as u64)
            .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        std::fs::write(src.join("encoder.int8.onnx"), noise).unwrap();
        let path = root.join("model.tar.bz2");
        let ok = std::process::Command::new("tar")
            .arg("cjf")
            .arg(&path)
            .arg("-C")
            .arg(root.join("src"))
            .arg(MODEL_NAME)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        path
    }

    #[test]
    fn cut_short_archive_leaves_no_model_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let path = archive(tmp.path(), 4 << 20);
        let len = std::fs::metadata(&path).unwrap().len();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(len / 2).unwrap();
        let models = tmp.path().join("models");
        std::fs::create_dir_all(&models).unwrap();

        assert!(extract(&path, &models).is_err());
        assert!(!models.join(MODEL_NAME).exists());
        assert!(!models.join(format!("{MODEL_NAME}.partial")).exists());
    }

    #[test]
    fn whole_archive_extracts_the_model_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let path = archive(tmp.path(), 1 << 16);
        let models = tmp.path().join("models");
        std::fs::create_dir_all(&models).unwrap();

        extract(&path, &models).unwrap();
        let encoder = models.join(MODEL_NAME).join("encoder.int8.onnx");
        assert_eq!(std::fs::metadata(encoder).unwrap().len(), 1 << 16);
    }
}
