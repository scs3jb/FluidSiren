//! Runs the speech model in a child process (`fluidsiren --speech-worker`), so
//! that ending the child gives back all of its GPU memory. Freeing the model
//! inside the app is not enough: CUDA keeps about 560 MB until the process
//! ends, and parakeet.cpp's work buffer grows with the longest clip and stays.
//!
//! The app sends the settings (TOML), then one frame of f32 samples per clip.
//! The child answers with one JSON [`Reply`] per line and exits when its input
//! closes.

use crate::asr::{ModelStatus, Progress, Transcriber};
use crate::config::Config;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::FromRawFd;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

#[derive(Debug, Serialize, Deserialize)]
enum Reply {
    Progress(ModelStatus),
    Ready,
    Text(String),
    Error(String),
}

/// A speech model in a child process, started when needed.
pub struct Worker {
    config: Config,
    process: Mutex<Option<Process>>,
}

impl Worker {
    /// Start the child and wait until its model is loaded.
    pub fn load(config: &Config, progress: Progress<'_>) -> Result<Self> {
        let mut process = Process::start(config)?;
        process.wait_ready(progress)?;
        Ok(Self {
            config: config.clone(),
            process: Mutex::new(Some(process)),
        })
    }
}

impl Transcriber for Worker {
    fn transcribe(&self, audio_16k_mono: &[f32]) -> Result<String> {
        let mut slot = self.process.lock().unwrap();
        let error = match transcribe_in(&mut slot, &self.config, audio_16k_mono) {
            Ok(text) => return Ok(text),
            Err(error) => error,
        };
        // Another program may have filled the GPU while the model was unloaded.
        // Don't lose the dictation: try once more, on the CPU.
        tracing::warn!("speech worker failed, trying again on the CPU: {error:#}");
        *slot = None;
        let cpu = Config {
            parakeet_device: "cpu".into(),
            ..self.config.clone()
        };
        let result = transcribe_in(&mut slot, &cpu, audio_16k_mono);
        *slot = None; // the next dictation tries the GPU again
        result
    }

    fn wake(&self) {
        if let Err(error) = running(&mut self.process.lock().unwrap(), &self.config) {
            tracing::warn!("could not start the speech worker: {error:#}");
        }
    }

    fn release(&self) {
        *self.process.lock().unwrap() = None;
    }
}

/// The running child, started now if there is none.
fn running<'a>(slot: &'a mut Option<Process>, config: &Config) -> Result<&'a mut Process> {
    if slot.as_mut().is_some_and(|p| !matches!(p.child.try_wait(), Ok(None))) {
        *slot = None;
    }
    if slot.is_none() {
        *slot = Some(Process::start(config)?);
    }
    Ok(slot.as_mut().unwrap())
}

fn transcribe_in(slot: &mut Option<Process>, config: &Config, audio: &[f32]) -> Result<String> {
    let process = running(slot, config)?;
    process.wait_ready(&|_| {})?;
    let bytes: Vec<u8> = audio.iter().flat_map(|s| s.to_le_bytes()).collect();
    write_frame(&mut process.input, &bytes).context("sending audio to the speech worker")?;
    match read_reply(&mut process.output)? {
        Reply::Text(text) => Ok(text),
        Reply::Error(error) => bail!(error),
        other => bail!("unexpected answer from the speech worker: {other:?}"),
    }
}

struct Process {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    ready: bool,
}

impl Process {
    /// Start the child. It loads the model in the background.
    fn start(config: &Config) -> Result<Self> {
        let mut child = Command::new(worker_exe())
            .arg("--speech-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("starting the speech worker")?;
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut process = Self { child, input, output, ready: false };
        write_frame(&mut process.input, toml::to_string(config)?.as_bytes())
            .context("sending settings to the speech worker")?;
        Ok(process)
    }

    fn wait_ready(&mut self, progress: Progress<'_>) -> Result<()> {
        while !self.ready {
            match read_reply(&mut self.output)? {
                Reply::Progress(status) => progress(status),
                Reply::Ready => self.ready = true,
                Reply::Error(error) => bail!(error),
                Reply::Text(_) => bail!("the speech worker answered before it was ready"),
            }
        }
        Ok(())
    }
}

fn worker_exe() -> std::path::PathBuf {
    // The test binary has no worker mode, so tests name a built app.
    #[cfg(test)]
    if let Some(exe) = std::env::var_os("FLUIDSIREN_WORKER_TEST_EXE") {
        return exe.into();
    }
    crate::scope::self_exe()
}

impl Drop for Process {
    fn drop(&mut self) {
        // The driver frees everything when the process ends, however it ends.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Body of `fluidsiren --speech-worker`.
pub fn worker_main() -> Result<()> {
    // Answers use a private copy of stdout. Anything else that prints to
    // stdout (logs, the model libraries) goes to stderr.
    // SAFETY: plain descriptor calls; `answers` is a new descriptor we own.
    let answers = unsafe {
        let copy = libc::dup(1);
        if copy < 0 || libc::dup2(2, 1) < 0 {
            return Err(std::io::Error::last_os_error()).context("redirecting stdout");
        }
        std::fs::File::from_raw_fd(copy)
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    serve(std::io::stdin().lock(), answers, |config, progress| {
        rt.block_on(crate::asr::load_transcriber(config, progress))
    })
}

/// Load the model, then answer clips until the app closes `input`.
fn serve(
    mut input: impl Read,
    output: impl Write,
    load: impl FnOnce(&Config, Progress<'_>) -> Result<Box<dyn Transcriber>>,
) -> Result<()> {
    let output = RefCell::new(output);
    let send = |reply: &Reply| -> Result<()> {
        let mut line = serde_json::to_vec(reply)?;
        line.push(b'\n');
        let mut output = output.borrow_mut();
        output.write_all(&line)?;
        Ok(output.flush()?)
    };
    let Some(settings) = read_frame(&mut input)? else {
        return Ok(());
    };
    let config: Config = toml::from_str(std::str::from_utf8(&settings)?)?;
    let model = match load(&config, &|status| {
        let _ = send(&Reply::Progress(status));
    }) {
        Ok(model) => model,
        Err(error) => return send(&Reply::Error(format!("{error:#}"))),
    };
    send(&Reply::Ready)?;
    while let Some(bytes) = read_frame(&mut input)? {
        let audio: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        send(&match model.transcribe(&audio) {
            Ok(text) => Reply::Text(text),
            Err(error) => Reply::Error(format!("{error:#}")),
        })?;
    }
    Ok(())
}

fn read_reply(output: &mut impl BufRead) -> Result<Reply> {
    let mut line = String::new();
    if output.read_line(&mut line).context("reading from the speech worker")? == 0 {
        bail!("the speech worker stopped");
    }
    serde_json::from_str(&line).context("bad answer from the speech worker")
}

/// A frame is a byte count (u64, little endian), then the bytes.
fn write_frame(out: &mut impl Write, bytes: &[u8]) -> std::io::Result<()> {
    out.write_all(&(bytes.len() as u64).to_le_bytes())?;
    out.write_all(bytes)?;
    out.flush()
}

/// The next frame, or `None` when the other side has closed the pipe.
fn read_frame(input: &mut impl Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut size = [0; 8];
    match input.read_exact(&mut size) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut bytes = vec![0; u64::from_le_bytes(size) as usize];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers with the number of samples and their sum; fails on an empty clip.
    struct Count;

    impl Transcriber for Count {
        fn transcribe(&self, audio: &[f32]) -> Result<String> {
            if audio.is_empty() {
                bail!("empty clip");
            }
            Ok(format!("{}\n{}", audio.len(), audio.iter().sum::<f32>()))
        }
    }

    fn replies(input: &[u8], load: Result<Box<dyn Transcriber>>) -> Vec<String> {
        let mut output = Vec::new();
        serve(input, &mut output, |config, progress| {
            assert_eq!(config.parakeet_model, "test-model");
            progress(ModelStatus::Loading { model: "m".into() });
            load
        })
        .unwrap();
        output.lines().map(|l| format!("{:?}", serde_json::from_str::<Reply>(&l.unwrap()).unwrap())).collect()
    }

    fn settings() -> Vec<u8> {
        let config = Config { parakeet_model: "test-model".into(), ..Config::default() };
        let mut input = Vec::new();
        write_frame(&mut input, toml::to_string(&config).unwrap().as_bytes()).unwrap();
        input
    }

    #[test]
    fn answers_each_clip_and_goes_on_after_an_error() {
        let mut input = settings();
        for clip in [&[0.5_f32, -1.5][..], &[], &[2.0]] {
            let bytes: Vec<u8> = clip.iter().flat_map(|s| s.to_le_bytes()).collect();
            write_frame(&mut input, &bytes).unwrap();
        }
        assert_eq!(
            replies(&input, Ok(Box::new(Count))),
            [
                r#"Progress(Loading { model: "m" })"#,
                "Ready",
                r#"Text("2\n-1")"#,
                r#"Error("empty clip")"#,
                r#"Text("1\n2")"#,
            ]
        );
    }

    #[test]
    fn reports_a_model_that_does_not_load() {
        assert_eq!(
            replies(&settings(), Err(anyhow::anyhow!("no model"))),
            [r#"Progress(Loading { model: "m" })"#, r#"Error("no model")"#]
        );
    }

    /// Unload, load again, and the CPU retry, with a real model. Needs
    /// FLUIDSIREN_WORKER_TEST_EXE (a script that runs the built app, but fails
    /// once if the file named by FLUIDSIREN_WORKER_TEST_FAIL exists, and deletes
    /// that file) and FLUIDSIREN_PARAKEET_TEST_WAV (speech).
    #[test]
    #[ignore = "needs a built app, a model and a speech clip"]
    fn unloads_loads_again_and_survives_a_failed_worker() {
        let env = |k: &str| std::path::PathBuf::from(std::env::var_os(k).unwrap());
        let audio = crate::audio::load_wav(&env("FLUIDSIREN_PARAKEET_TEST_WAV")).unwrap();
        let config = Config {
            provider: "parakeet".into(),
            parakeet_model: "tdt-0.6b-v3-f16".into(),
            parakeet_device: "gpu".into(),
            ..Config::default()
        };
        let worker = Worker::load(&config, &|_| {}).unwrap();
        let pid = || worker.process.lock().unwrap().as_ref().map(|p| p.child.id());
        let alive = |pid: u32| std::path::Path::new(&format!("/proc/{pid}")).exists();
        let time = |what: &str| {
            let t = std::time::Instant::now();
            let text = worker.transcribe(&audio).unwrap();
            println!("{what}: {} ms, {text}", t.elapsed().as_millis());
            assert!(text.split_whitespace().count() >= 3);
            text
        };
        let first = time("loaded");
        let old = pid().unwrap();
        worker.release();
        assert!(pid().is_none() && !alive(old));
        assert_eq!(time("after unload, no wake"), first);
        worker.release();
        worker.wake();
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert_eq!(time("after unload, woken 2 s before"), first);

        worker.release();
        std::fs::write(env("FLUIDSIREN_WORKER_TEST_FAIL"), "").unwrap();
        time("first worker fails, CPU retry");
        assert!(!env("FLUIDSIREN_WORKER_TEST_FAIL").exists());
        assert!(pid().is_none(), "the next dictation must start on the GPU again");
        time("next dictation");
        let last = pid().unwrap();
        drop(worker);
        assert!(!alive(last));
    }
}
