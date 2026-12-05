//! DictationEngine — the core capture→transcribe→enhance→inject pipeline, run on
//! a dedicated thread so it can own the non-`Send` cpal stream and the whisper
//! context. Drivers (CLI, global hotkey, UI) talk to it through a cheap,
//! `Clone`-able, `Send` handle by sending commands; it reports progress through
//! an event callback.

use crate::asr::Transcriber;
use crate::audio::{Recorder, WHISPER_SAMPLE_RATE};
use crate::config::Config;
use crate::{enhance, inject};
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// State changes emitted by the engine (drive an overlay/tray in the UI milestone).
#[derive(Clone, Debug)]
pub enum EngineEvent {
    Recording(Arc<AtomicU32>),
    Processing,
    #[allow(dead_code)] // carried for the future live overlay; UI ignores it now
    Transcript(String),
    Idle,
    Error(String),
}

pub type EventCallback = Box<dyn Fn(EngineEvent) + Send + 'static>;

enum Command {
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
    Idle,
    Recording,
    Processing,
}

/// Cheap, clone-able handle to the engine. Safe to share across threads.
#[derive(Clone)]
pub struct DictationEngine {
    cmd_tx: Sender<Command>,
    phase: Arc<Mutex<Phase>>,
}

impl DictationEngine {
    /// Spawn the engine thread. `cfg` is shared so the UI can change settings
    /// (e.g. toggle enhancement) live. Changing the whisper model still needs a
    /// reload (not yet wired).
    pub fn spawn(
        cfg: Arc<Mutex<Config>>,
        transcriber: Box<dyn Transcriber>,
        on_event: EventCallback,
        deliver_transcript: bool,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
        let phase = Arc::new(Mutex::new(Phase::Idle));
        let worker_phase = phase.clone();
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
                )
            })
            .expect("spawn engine thread");
        Self { cmd_tx, phase }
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

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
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
    transcriber: Box<dyn Transcriber>,
    deliver_transcript: bool,
    cmd_rx: mpsc::Receiver<Command>,
    on_event: EventCallback,
    phase: Arc<Mutex<Phase>>,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("engine tokio runtime");
    let mut current: Option<Recorder> = None;

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            Command::Start => match Recorder::start() {
                Ok(r) => {
                    let level = r.level();
                    current = Some(r);
                    on_event(EngineEvent::Recording(level));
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
                let text = current.take().map_or_else(String::new, |recorder| {
                    process(
                        &*transcriber,
                        &rt,
                        &cfg,
                        deliver_transcript,
                        &on_event,
                        recorder.stop(),
                    )
                });
                *phase.lock().unwrap() = Phase::Idle;
                on_event(EngineEvent::Idle);
                if let Some(tx) = reply {
                    let _ = tx.send(text);
                }
            }
            Command::Process { audio, reply } => {
                let text = process(
                    &*transcriber,
                    &rt,
                    &cfg,
                    deliver_transcript,
                    &on_event,
                    audio,
                );
                *phase.lock().unwrap() = Phase::Idle;
                on_event(EngineEvent::Idle);
                let _ = reply.send(text);
            }
            Command::Shutdown => break,
        }
    }
}

fn process(
    transcriber: &dyn Transcriber,
    rt: &tokio::runtime::Runtime,
    cfg: &Arc<Mutex<Config>>,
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
    // (enhancement toggle, Ollama settings). Falls back to the in-memory copy.
    let snapshot = Config::load().unwrap_or_else(|_| cfg.lock().unwrap().clone());
    let started = Instant::now();
    let text = rt.block_on(enhance::maybe_enhance(&snapshot, raw));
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
    fn controls_during_processing_do_not_queue_a_recording() {
        let (cmd_tx, rx) = mpsc::channel();
        let engine = DictationEngine {
            cmd_tx,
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
}
