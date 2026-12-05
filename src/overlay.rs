//! Keep the GTK layer-shell overlay ready while the dictation app is running.

use std::io::{self, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

pub struct OverlayController {
    tx: Sender<Update>,
}

enum Update {
    Recording(Arc<AtomicU32>),
    Transcribing,
    Idle,
}

impl OverlayController {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("overlay-controller".into())
            .spawn(move || run(rx))
            .expect("spawn overlay controller");
        Self { tx }
    }

    pub fn show_recording(&self, level: Arc<AtomicU32>) {
        let _ = self.tx.send(Update::Recording(level));
    }

    pub fn set_transcribing(&self) {
        let _ = self.tx.send(Update::Transcribing);
    }

    pub fn hide(&self) {
        let _ = self.tx.send(Update::Idle);
    }
}

struct Overlay {
    child: Child,
    stdin: ChildStdin,
}

impl Overlay {
    fn spawn() -> io::Result<Self> {
        let exe = std::env::current_exe()?;
        let mut child = Command::new(exe.with_file_name("fluidsiren-overlay"))
            .arg("--hidden")
            .stdin(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take().expect("overlay stdin is piped");
        Ok(Self { child, stdin })
    }

    fn send(&mut self, message: std::fmt::Arguments<'_>) -> io::Result<()> {
        writeln!(self.stdin, "{message}")
    }
}

fn spawn_overlay() -> Option<Overlay> {
    Overlay::spawn()
        .map_err(|error| tracing::warn!("overlay start failed: {error}"))
        .ok()
}

fn run(rx: Receiver<Update>) {
    let mut overlay = spawn_overlay();
    let mut level: Option<Arc<AtomicU32>> = None;
    loop {
        let update = if level.is_some() {
            rx.recv_timeout(Duration::from_millis(33))
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        let result = match update {
            Ok(Update::Recording(new_level)) => {
                if let Some(old) = overlay.as_mut() {
                    if !matches!(old.child.try_wait(), Ok(None)) {
                        overlay = None;
                    }
                }
                if overlay.is_none() {
                    overlay = spawn_overlay();
                }
                level = overlay.as_ref().map(|_| new_level);
                overlay.as_mut().map(|o| o.send(format_args!("recording")))
            }
            Ok(Update::Transcribing) => {
                level = None;
                overlay
                    .as_mut()
                    .map(|o| o.send(format_args!("transcribing")))
            }
            Ok(Update::Idle) => {
                level = None;
                overlay.as_mut().map(|o| o.send(format_args!("idle")))
            }
            Err(RecvTimeoutError::Timeout) => {
                overlay.as_mut().zip(level.as_ref()).map(|(o, level)| {
                    let amplitude = f32::from_bits(level.load(Ordering::Relaxed));
                    o.send(format_args!("level {amplitude}"))
                })
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if let Some(Err(error)) = result {
            tracing::warn!("overlay command failed: {error}");
            level = None;
            if let Some(Overlay { mut child, stdin }) = overlay.take() {
                drop(stdin);
                let _ = child.wait();
            }
        }
    }
    if let Some(Overlay { mut child, stdin }) = overlay {
        drop(stdin);
        let _ = child.wait();
    }
}
