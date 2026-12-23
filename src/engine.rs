//! DictationEngine — the core capture→transcribe→enhance→inject pipeline, run on
//! a dedicated thread so it can own the non-`Send` cpal stream and the whisper
//! context. Drivers (CLI, global hotkey, UI) talk to it through a cheap,
//! `Clone`-able, `Send` handle by sending commands; it reports progress through
//! an event callback.

use crate::asr::{LoadedTranscriber, ModelStatus};
use crate::audio::{Recorder, WHISPER_SAMPLE_RATE};
use crate::config::Config;
use crate::{enhance, inject};
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// State changes emitted by the engine (drive an overlay/tray in the UI milestone).
#[derive(Clone, Debug)]
pub enum EngineEvent {
    /// The speech model is being downloaded or loaded; dictation waits for it.
    Model(ModelStatus),
    /// The speech model could not be loaded. The next start request retries.
    ModelUnavailable(String),
    Recording(Arc<AtomicU32>),
    Processing,
    #[allow(dead_code)] // carried for the future live overlay; UI ignores it now
    Transcript(String),
    Idle,
    Error(String),
}

pub type EventCallback = Box<dyn Fn(EngineEvent) + Send + 'static>;

enum Command {
    LoadModel,
    /// Settings changed: load the newly picked model now, keeping the old one
    /// if that fails.
    Reload,
    Start,
    Stop {
        reply: Option<Sender<String>>,
    },
    Process {
        audio: Vec<f32>,
        reply: Sender<String>,
    },
    Shutdown,
}

enum Control {
    Start,
    Stop(Option<Sender<String>>),
    Toggle,
}

enum Phase {
    /// Downloading/loading the speech model; recording controls are ignored.
    Loading,
    /// No speech model; a start request retries loading instead of recording.
    Unavailable,
    Idle,
    Recording,
    Processing,
}

/// Cheap, clone-able handle to the engine. Safe to share across threads.
#[derive(Clone)]
pub struct DictationEngine {
    cmd_tx: Sender<Command>,
    phase: Arc<Mutex<Phase>>,
    /// Signals once the engine thread has stopped and freed the speech model.
    stopped: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
}

impl DictationEngine {
    /// Spawn the engine thread. The engine reads settings again for each dictation.
    /// With no `transcriber`, the thread loads the configured model itself and
    /// reports progress as [`EngineEvent::Model`] before accepting dictation.
    pub fn spawn(
        cfg: Arc<Mutex<Config>>,
        transcriber: Option<LoadedTranscriber>,
        on_event: EventCallback,
        deliver_transcript: bool,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
        let phase = Arc::new(Mutex::new(if transcriber.is_some() {
            Phase::Idle
        } else {
            Phase::Loading
        }));
        let worker_phase = phase.clone();
        let (stopped_tx, stopped) = mpsc::channel();
        std::thread::Builder::new()
            .name("dictation-engine".into())
            .spawn(move || {
                run(
                    cfg,
                    transcriber,
                    deliver_transcript,
                    cmd_rx,
                    on_event,
                    worker_phase,
                );
                let _ = stopped_tx.send(());
            })
            .expect("spawn engine thread");
        Self {
            cmd_tx,
            phase,
            stopped: Arc::new(Mutex::new(Some(stopped))),
        }
    }

    /// Begin capturing from the default microphone.
    pub fn start(&self) {
        self.control(Control::Start);
    }

    /// Toggle the recorder's actual state, including recordings started from the tray.
    pub fn toggle(&self) {
        self.control(Control::Toggle);
    }

    /// Stop capturing and process in the background (fire-and-forget; watch events).
    pub fn stop(&self) {
        self.control(Control::Stop(None));
    }

    /// Stop capturing and block until the final transcript is ready.
    /// (API counterpart to `process_blocking`; kept for CLI/test drivers.)
    #[allow(dead_code)]
    pub fn stop_blocking(&self) -> String {
        let (tx, rx) = mpsc::channel();
        self.control(Control::Stop(Some(tx)));
        rx.recv().unwrap_or_default()
    }

    /// Process a pre-recorded 16 kHz mono clip and block for the transcript.
    pub fn process_blocking(&self, audio: Vec<f32>) -> String {
        let (tx, rx) = mpsc::channel();
        {
            let mut phase = self.phase.lock().unwrap();
            if !matches!(*phase, Phase::Idle) {
                return String::new();
            }
            *phase = Phase::Processing;
            let _ = self.cmd_tx.send(Command::Process { audio, reply: tx });
        }
        rx.recv().unwrap_or_default()
    }

    /// Load the model Settings now picks, if it changed, while no dictation is
    /// running. Recording waits until it is loaded. A dictation in progress
    /// picks the change up when it stops instead.
    pub fn reload_if_idle(&self) {
        let mut phase = self.phase.lock().unwrap();
        if matches!(*phase, Phase::Idle) {
            *phase = Phase::Loading;
            let _ = self.cmd_tx.send(Command::Reload);
        }
    }

    /// Stop the engine and wait until its thread has freed the speech model.
    /// The process may exit right after this; a GPU model freed during exit
    /// can crash the driver.
    /// Waits at most a few seconds, so a stalled model download can't hang Quit.
    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
        let stopped = self.stopped.lock().unwrap().take();
        if let Some(stopped) = stopped {
            let _ = stopped.recv_timeout(std::time::Duration::from_secs(5));
        }
    }

    fn control(&self, control: Control) {
        let mut phase = self.phase.lock().unwrap();
        let (next, command) = match (&*phase, control) {
            (Phase::Idle, Control::Start | Control::Toggle) => (Phase::Recording, Command::Start),
            (Phase::Recording, Control::Toggle) => {
                (Phase::Processing, Command::Stop { reply: None })
            }
            (Phase::Recording, Control::Stop(reply)) => {
                (Phase::Processing, Command::Stop { reply })
            }
            (Phase::Unavailable, Control::Start | Control::Toggle) => {
                (Phase::Loading, Command::LoadModel)
            }
            (Phase::Loading, _) => {
                tracing::debug!("recording control ignored while the speech model loads");
                return;
            }
            (Phase::Processing, _) => {
                tracing::debug!("recording control ignored while processing a dictation");
                return;
            }
            _ => return,
        };
        // Change phase when accepting the command. Presses during processing
        // must never become a zero-length recording when the worker catches up.
        *phase = next;
        let _ = self.cmd_tx.send(command);
    }
}

fn run(
    cfg: Arc<Mutex<Config>>,
    transcriber: Option<LoadedTranscriber>,
    deliver_transcript: bool,
    cmd_rx: mpsc::Receiver<Command>,
    on_event: EventCallback,
    phase: Arc<Mutex<Phase>>,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("engine tokio runtime");
    let mut config = cfg.lock().unwrap().clone();
    let mut current: Option<Recorder> = None;
    let mut transcriber = match transcriber {
        Some(loaded) => Some(loaded),
        None => load_model(&rt, &config, &on_event, &phase),
    };

    // Whether the model may be in memory.
    let mut awake = true;
    loop {
        let unload_after = Duration::from_secs(config.unload_after_secs);
        let cmd = if awake && current.is_none() && !unload_after.is_zero() {
            match cmd_rx.recv_timeout(unload_after) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(transcriber) = &transcriber {
                        transcriber.release();
                        tracing::info!("speech model unloaded after {}s idle", unload_after.as_secs());
                    }
                    awake = false;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match cmd_rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            }
        };
        awake = true;
        match cmd {
            Command::LoadModel => {
                if let Ok(latest) = Config::load() {
                    config = latest;
                }
                transcriber = load_model(&rt, &config, &on_event, &phase);
            }
            Command::Reload => {
                if let Ok(latest) = Config::load() {
                    config = latest;
                }
                if let Some(transcriber) = transcriber.as_mut() {
                    let progress = |status| on_event(EngineEvent::Model(status));
                    rt.block_on(transcriber.reload_if_changed(&config, &progress));
                }
                *phase.lock().unwrap() = Phase::Idle;
                on_event(EngineEvent::Idle);
            }
            Command::Start => match Recorder::start() {
                Ok(r) => {
                    let level = r.level();
                    current = Some(r);
                    on_event(EngineEvent::Recording(level));
                    // Load the model while the user speaks.
                    if let Some(transcriber) = &transcriber {
                        transcriber.wake();
                    }
                }
                Err(e) => {
                    {
                        let mut phase = phase.lock().unwrap();
                        // A stop may already be waiting if the key was released
                        // before the stream opened. Let that command return to idle.
                        if matches!(*phase, Phase::Recording) {
                            *phase = Phase::Idle;
                        }
                    }
                    on_event(EngineEvent::Error(format!("{e:#}")));
                }
            },
            Command::Stop { reply } => {
                let recorded = current.take().map(Recorder::stop);
                let text = match (recorded, transcriber.as_mut()) {
                    (Some(audio), Some(transcriber)) => process(
                        transcriber,
                        &rt,
                        &mut config,
                        deliver_transcript,
                        &on_event,
                        audio,
                    ),
                    _ => String::new(),
                };
                *phase.lock().unwrap() = Phase::Idle;
                on_event(EngineEvent::Idle);
                if let Some(tx) = reply {
                    let _ = tx.send(text);
                }
            }
            Command::Process { audio, reply } => {
                let text = transcriber.as_mut().map_or_else(String::new, |transcriber| {
                    process(
                        transcriber,
                        &rt,
                        &mut config,
                        deliver_transcript,
                        &on_event,
                        audio,
                    )
                });
                *phase.lock().unwrap() = Phase::Idle;
                on_event(EngineEvent::Idle);
                let _ = reply.send(text);
            }
            Command::Shutdown => break,
        }
    }
}

/// Download/load the configured model, reporting progress, and set the phase
/// to `Idle` on success or `Unavailable` on failure.
fn load_model(
    rt: &tokio::runtime::Runtime,
    config: &Config,
    on_event: &EventCallback,
    phase: &Mutex<Phase>,
) -> Option<LoadedTranscriber> {
    let progress = |status| on_event(EngineEvent::Model(status));
    match rt.block_on(LoadedTranscriber::load(config, &progress)) {
        Ok(loaded) => {
            *phase.lock().unwrap() = Phase::Idle;
            on_event(EngineEvent::Idle);
            Some(loaded)
        }
        Err(e) => {
            *phase.lock().unwrap() = Phase::Unavailable;
            on_event(EngineEvent::ModelUnavailable(format!("{e:#}")));
            None
        }
    }
}

fn process(
    transcriber: &mut LoadedTranscriber,
    rt: &tokio::runtime::Runtime,
    config: &mut Config,
    deliver_transcript: bool,
    on_event: &EventCallback,
    audio: Vec<f32>,
) -> String {
    if audio.is_empty() {
        tracing::debug!("discarding empty audio clip");
        return String::new();
    }
    let secs = audio.len() as f32 / WHISPER_SAMPLE_RATE as f32;
    tracing::info!("processing {secs:.1}s clip");
    on_event(EngineEvent::Processing);

    if let Ok(latest) = Config::load() {
        *config = latest;
    }
    // A model change in settings is picked up here; show its download/load,
    // then return to the transcribing state.
    let progress = |status| on_event(EngineEvent::Model(status));
    if rt.block_on(transcriber.reload_if_changed(config, &progress)) {
        on_event(EngineEvent::Processing);
    }
    let started = Instant::now();
    let raw = match transcriber.transcribe(&audio) {
        Ok(t) => t,
        Err(e) => {
            on_event(EngineEvent::Error(format!("transcription failed: {e:#}")));
            return String::new();
        }
    };
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis(),
        "transcription finished"
    );

    // Reload from disk so edits made by the `--settings` process take effect
    // even if they were made while transcription was running.
    if let Ok(latest) = Config::load() {
        *config = latest;
    }
    let raw = if config.remove_fillers {
        crate::fillers::remove_fillers(&raw)
    } else {
        raw
    };
    let started = Instant::now();
    let text = rt.block_on(enhance::maybe_enhance(config, raw));
    // After the Ollama pass, which may rewrite numbers its own way.
    let text =
        crate::numbers::format_numbers(&text, config.format_numbers, config.format_dates);
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis(),
        "cleanup finished"
    );

    if deliver_transcript && !text.is_empty() {
        let started = Instant::now();
        inject::deliver_text(&text, |error| on_event(EngineEvent::Error(error)));
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis(),
            "transcript delivery finished"
        );
    }
    on_event(EngineEvent::Transcript(text.clone()));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires cached tiny.en and base.en models and a WAV they transcribe differently"]
    fn changes_speech_model_between_dictations() {
        // Run with fresh XDG_CONFIG_HOME, a scratch XDG_DATA_HOME containing
        // both model files, and FLUIDSIREN_RELOAD_TEST_WAV pointing to the clip.
        assert!(std::env::var_os("XDG_CONFIG_HOME").is_some());
        assert!(std::env::var_os("XDG_DATA_HOME").is_some());
        assert!(!Config::config_path().unwrap().exists());
        let clip = std::env::var_os("FLUIDSIREN_RELOAD_TEST_WAV").unwrap();
        let audio = crate::audio::load_wav(std::path::Path::new(&clip)).unwrap();
        let mut config = Config {
            provider: "whisper".into(),
            whisper_model: "tiny.en".into(),
            ..Config::default()
        };
        assert!(config.model_path().unwrap().is_file());
        config.save().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let model = rt.block_on(LoadedTranscriber::load(&config, &|_| {})).unwrap();
        let engine = DictationEngine::spawn(
            Arc::new(Mutex::new(config.clone())),
            Some(model),
            Box::new(|_| {}),
            false,
        );

        let tiny = engine.process_blocking(audio.clone());
        config.whisper_model = "base.en".into();
        assert!(config.model_path().unwrap().is_file());
        config.save().unwrap();
        let base = engine.process_blocking(audio.clone());
        assert!(!tiny.is_empty() && !base.is_empty());
        assert_ne!(tiny, base);

        config.whisper_model = "invalid-for-reload-test".into();
        std::fs::write(config.model_path().unwrap(), b"not a Whisper model").unwrap();
        config.save().unwrap();
        assert_eq!(engine.process_blocking(audio.clone()), base);

        config.whisper_model = "tiny.en".into();
        config.save().unwrap();
        assert_eq!(engine.process_blocking(audio), tiny);
        engine.shutdown();
    }

    /// A model that takes a while to free, as GPU models do.
    struct SlowToFree(Arc<std::sync::atomic::AtomicBool>);

    impl crate::asr::Transcriber for SlowToFree {
        fn transcribe(&self, _: &[f32]) -> anyhow::Result<String> {
            Ok(String::new())
        }
    }

    impl Drop for SlowToFree {
        fn drop(&mut self) {
            std::thread::sleep(std::time::Duration::from_millis(200));
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// The process exits right after `shutdown()`. If the model is still being
    /// freed then, the Vulkan driver can crash (SIGSEGV in whisper_free_state).
    #[test]
    fn shutdown_waits_until_the_model_is_freed() {
        let freed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let model =
            LoadedTranscriber::from_parts(Config::default(), Box::new(SlowToFree(freed.clone())));
        let engine = DictationEngine::spawn(
            Arc::new(Mutex::new(Config::default())),
            Some(model),
            Box::new(|_| {}),
            false,
        );
        engine.shutdown();
        assert!(freed.load(std::sync::atomic::Ordering::SeqCst));
    }

    /// Counts how often the model was released.
    struct Released(Arc<AtomicU32>);

    impl crate::asr::Transcriber for Released {
        fn transcribe(&self, _: &[f32]) -> anyhow::Result<String> {
            Ok(String::new())
        }
        fn release(&self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Reported 2026-12-23: the idle app held 8 GB of GPU memory.
    #[test]
    fn idle_model_is_released_once_and_only_when_asked() {
        for (unload_after_secs, expected) in [(1, 1), (0, 0)] {
            let config = Config { unload_after_secs, ..Config::default() };
            let released = Arc::new(AtomicU32::new(0));
            let model =
                LoadedTranscriber::from_parts(config.clone(), Box::new(Released(released.clone())));
            let engine = DictationEngine::spawn(
                Arc::new(Mutex::new(config)),
                Some(model),
                Box::new(|_| {}),
                false,
            );
            std::thread::sleep(Duration::from_millis(2500));
            assert_eq!(released.load(std::sync::atomic::Ordering::SeqCst), expected);
            engine.shutdown();
        }
    }

    #[test]
    fn controls_during_processing_do_not_queue_a_recording() {
        let (cmd_tx, rx) = mpsc::channel();
        let engine = DictationEngine {
            cmd_tx,
            stopped: Arc::default(),
            phase: Arc::new(Mutex::new(Phase::Idle)),
        };

        engine.toggle();
        engine.toggle();
        assert!(matches!(rx.try_recv(), Ok(Command::Start)));
        assert!(matches!(rx.try_recv(), Ok(Command::Stop { .. })));

        engine.toggle();
        engine.toggle();
        engine.start();
        engine.stop();
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));

        *engine.phase.lock().unwrap() = Phase::Idle;
        engine.toggle();
        assert!(matches!(rx.try_recv(), Ok(Command::Start)));
    }

    #[test]
    fn controls_wait_for_the_model_and_retry_after_a_failure() {
        let (cmd_tx, rx) = mpsc::channel();
        let engine = DictationEngine {
            cmd_tx,
            stopped: Arc::default(),
            phase: Arc::new(Mutex::new(Phase::Loading)),
        };

        // Presses while the model loads must not queue a late recording.
        engine.toggle();
        engine.start();
        engine.stop();
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));

        // With no model, stopping does nothing and starting retries the load.
        *engine.phase.lock().unwrap() = Phase::Unavailable;
        engine.stop();
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        engine.toggle();
        assert!(matches!(rx.try_recv(), Ok(Command::LoadModel)));
        engine.toggle();
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }
}
