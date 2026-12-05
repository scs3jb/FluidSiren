//! Tray, settings, and recording overlay for FluidSiren.
//!
//! The tray and overlay run on background threads. Only the settings process
//! needs Slint and its Wayland window loop.

use crate::config::Config;
use crate::engine::{DictationEngine, EngineEvent, EventCallback};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use ksni::blocking::TrayMethods; // brings `.spawn()` into scope
use slint::ComponentHandle;

// Pull in the Rust generated from `ui/main.slint` (Overlay + Settings).
slint::include_modules!();

/// Coarse state used to drive the tray icon / tooltip and overlay dot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TrayState {
    Idle,
    Recording,
    Processing,
}

impl TrayState {
    fn label(self) -> &'static str {
        match self {
            TrayState::Idle => "Idle",
            TrayState::Recording => "Recording",
            TrayState::Processing => "Transcribing",
        }
    }

    /// Freedesktop icon names present in standard KDE/Plasma icon themes.
    fn icon(self) -> &'static str {
        match self {
            TrayState::Idle => "audio-input-microphone",
            TrayState::Recording => "media-record",
            TrayState::Processing => "view-refresh",
        }
    }
}

/// The StatusNotifierItem runs on the `ksni` background thread.
struct FluidTray {
    state: TrayState,
    engine: DictationEngine,
    quit: Sender<()>,
}

impl ksni::Tray for FluidTray {
    fn id(&self) -> String {
        "fluidsiren".into()
    }

    fn title(&self) -> String {
        "FluidSiren".into()
    }

    fn icon_name(&self) -> String {
        self.state.icon().into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "FluidSiren".into(),
            description: format!("Status: {}", self.state.label()),
            icon_name: self.state.icon().into(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let recording = self.state != TrayState::Idle;
        vec![
            StandardItem {
                enabled: self.state != TrayState::Processing,
                label: if recording {
                    "Stop dictation".into()
                } else {
                    "Start dictation".into()
                },
                icon_name: if recording {
                    "media-playback-stop".into()
                } else {
                    "media-record".into()
                },
                activate: Box::new(|this: &mut Self| {
                    if this.state == TrayState::Idle {
                        this.engine.start();
                    } else {
                        this.engine.stop();
                    }
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Settings…".into(),
                icon_name: "configure".into(),
                activate: Box::new(|_this: &mut Self| {
                    // Launch the settings UI as a separate process: winit/Wayland
                    // can't map a window shown after this loop started, but a fresh
                    // process shows its window before its own loop, so it maps.
                    match std::env::current_exe() {
                        Ok(exe) => {
                            if let Err(e) =
                                std::process::Command::new(exe).arg("--settings").spawn()
                            {
                                tracing::error!("[tray] could not launch settings: {e}");
                            }
                        }
                        Err(e) => tracing::error!("[tray] current_exe failed: {e}"),
                    }
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.quit.send(());
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Wire the tray and overlay to the engine and wait for the user to quit.
pub fn run(build_engine: impl FnOnce(EventCallback) -> DictationEngine) -> anyhow::Result<()> {
    // 2. A slot for the tray handle. Breaks the cycle: the engine callback needs
    //    the handle to refresh the tray, but the tray needs the engine.
    let tray_slot: Arc<Mutex<Option<ksni::blocking::Handle<FluidTray>>>> =
        Arc::new(Mutex::new(None));

    // 3. Engine, built with a callback that updates the tray icon/tooltip and the
    //    bottom-center recording overlay (a separate GTK4 layer-shell process).
    let cb_slot = tray_slot.clone();
    let overlay = std::sync::Arc::new(crate::overlay::OverlayController::new());
    let callback: EventCallback = Box::new(move |ev: EngineEvent| {
        let tray_state = match &ev {
            EngineEvent::Recording(_) => TrayState::Recording,
            EngineEvent::Processing | EngineEvent::Transcript(_) => TrayState::Processing,
            EngineEvent::Idle | EngineEvent::Error(_) => TrayState::Idle,
        };
        match &ev {
            EngineEvent::Recording(level) => overlay.show_recording(level.clone()),
            EngineEvent::Processing => overlay.set_transcribing(),
            EngineEvent::Error(error) => {
                tracing::error!("{error}");
                overlay.hide();
            }
            EngineEvent::Idle => overlay.hide(),
            EngineEvent::Transcript(_) => {}
        }
        if let Some(h) = cb_slot.lock().unwrap().as_ref() {
            h.update(|t| t.state = tray_state);
        }
    });

    let engine = build_engine(callback);

    // 4. Spawn the tray (its own background thread; non-fatal if SNI is absent).
    let (quit, wait_for_quit) = mpsc::channel();
    let tray = FluidTray {
        state: TrayState::Idle,
        engine: engine.clone(),
        quit: quit.clone(),
    };
    match tray.spawn() {
        Ok(h) => *tray_slot.lock().unwrap() = Some(h),
        Err(e) => eprintln!(
            "FluidSiren: system tray unavailable ({e}). \
             Dictation still works via the global hotkey."
        ),
    }

    // Retain a sender so the hotkey remains usable if there's no tray host.
    let _ = wait_for_quit.recv();
    drop(quit);

    engine.shutdown();
    Ok(())
}

/// Read the settings form into the shared config and persist it to disk.
fn persist_settings(s: &Settings, cfg: &Arc<Mutex<Config>>) {
    let mut c = cfg.lock().unwrap();
    c.provider = s.get_provider().to_string();
    c.whisper_model = s.get_whisper_model().to_string();
    c.language = s.get_language().to_string();
    c.enhance = s.get_enhance();
    c.ollama_model = s.get_ollama_model().to_string();
    c.ollama_url = s.get_ollama_url().to_string();
    c.ollama_keep_alive = s.get_ollama_keep_alive().to_string();
    c.hotkey_key = s.get_hotkey_key().to_string();
    if let Err(e) = c.save() {
        eprintln!("FluidSiren: failed to save config: {e:#}");
    }
}

/// Run ONLY the settings window — the `fluidsiren --settings` subprocess. Its
/// window is shown *before* this process's event loop, so it maps correctly even
/// though the main app cannot show a window on demand. Edits are written to the
/// shared config file; the main app reloads config from disk per transcription.
pub fn run_settings(cfg: Arc<Mutex<Config>>) -> anyhow::Result<()> {
    let settings = Settings::new()?;
    {
        let c = cfg.lock().unwrap();
        settings.set_provider(c.provider.clone().into());
        settings.set_whisper_model(c.whisper_model.clone().into());
        settings.set_language(c.language.clone().into());
        settings.set_enhance(c.enhance);
        settings.set_ollama_model(c.ollama_model.clone().into());
        settings.set_ollama_url(c.ollama_url.clone().into());
        settings.set_ollama_keep_alive(c.ollama_keep_alive.clone().into());
        settings.set_hotkey_key(c.hotkey_key.clone().into());
    }
    // Save → write the form into the config file.
    {
        let weak = settings.as_weak();
        let cfg = cfg.clone();
        settings.on_save(move || {
            if let Some(s) = weak.upgrade() {
                persist_settings(&s, &cfg);
            }
            let _ = slint::quit_event_loop(); // Save closes the window
        });
    }
    // Captured (in-window keypress) → store the new key, persist it (the running
    // app re-binds evdev live), and update the compositor's portal binding.
    {
        let weak = settings.as_weak();
        let cfg = cfg.clone();
        settings.on_captured(move |raw| {
            // Canonicalize ("ctrl+d" / control chars → "Ctrl+D").
            let Some(s) = weak.upgrade() else { return };
            let Some(sc) = crate::hotkey::Shortcut::parse(raw.as_str()) else {
                s.set_hotkey_status("Unsupported key combination.".into());
                return;
            };
            let shortcut = sc.display();
            if crate::is_hyprland() && crate::hyprland::uses_portal(&cfg.lock().unwrap()) {
                match crate::hyprland::rebind(&sc) {
                    Ok(crate::hyprland::Binding::Managed) => {
                        s.set_hotkey_status("Updated the Hyprland binding.".into());
                    }
                    Ok(_) => {
                        s.set_hotkey_status(
                            "Kept your existing binding. Change it in Hyprland's config.".into(),
                        );
                        return;
                    }
                    Err(e) => {
                        s.set_hotkey_status(format!("Could not bind hotkey: {e:#}").into());
                        return;
                    }
                }
            } else {
                s.set_hotkey_status("".into());
                crate::hotkey::set_portal_shortcut(&shortcut);
            }
            s.set_hotkey_key(shortcut.into());
            persist_settings(&s, &cfg);
        });
    }
    // Enhancement checkbox: starting Ollama "automatically when checked" means the
    // moment it's ticked here (in addition to app launch — see `main`). Persist the
    // flag so the running app enhances, and start the server now when enabling.
    {
        let cfg = cfg.clone();
        settings.on_enhance_toggled(move |checked| {
            {
                let mut c = cfg.lock().unwrap();
                c.enhance = checked;
                if let Err(e) = c.save() {
                    eprintln!("FluidSiren: failed to save enhance flag: {e:#}");
                }
            }
            if checked {
                if let Err(e) = crate::ollama::start() {
                    eprintln!("FluidSiren: could not start Ollama: {e:#}");
                }
            }
        });
    }
    // Manual Ollama controls: start/stop the local server by hand. When "Enhance"
    // is enabled the main app starts it automatically (see `main`); these let the
    // user manage it otherwise. The live status text updates on the next poll tick.
    settings.set_ollama_installed(crate::ollama::installed());
    settings.on_start_ollama(|| {
        if let Err(e) = crate::ollama::start() {
            eprintln!("FluidSiren: could not start Ollama: {e:#}");
        }
    });
    settings.on_stop_ollama(|| {
        if let Err(e) = crate::ollama::stop() {
            eprintln!("FluidSiren: could not stop Ollama: {e:#}");
        }
    });
    // Warm up now: preload the model using the form's current Ollama fields (no
    // save required) so the user can feel the speed-up immediately. Runs off-thread
    // since a cold load can take tens of seconds.
    {
        let weak = settings.as_weak();
        settings.on_warm_up_ollama(move || {
            let Some(s) = weak.upgrade() else { return };
            let mut c = Config::load().unwrap_or_default();
            c.enhance = true; // warming up implies enhancement intent
            c.ollama_model = s.get_ollama_model().to_string();
            c.ollama_url = s.get_ollama_url().to_string();
            c.ollama_keep_alive = s.get_ollama_keep_alive().to_string();
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    match rt.block_on(crate::enhance::warm_up(&c)) {
                        Ok(()) => {
                            println!("Ollama warmed up (kept alive for {}).", c.ollama_keep_alive)
                        }
                        Err(e) => eprintln!("FluidSiren: Ollama warm-up failed: {e:#}"),
                    }
                }
            });
        });
    }
    // Poll Ollama reachability in the background and push the green/red status into
    // the window. Reads the config each tick so edits to `ollama-url` take effect.
    spawn_ollama_probe(settings.as_weak());

    // Close button → quit this process.
    settings.on_close_requested(|| {
        let _ = slint::quit_event_loop();
    });
    // Titlebar close (X) → also quit.
    settings.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });

    settings.show()?; // shown before run_event_loop → maps correctly
    slint::run_event_loop()?;
    Ok(())
}

/// Poll the local Ollama server every few seconds and push the result into the
/// settings window's `ollama-running` property (drives the green/red status).
///
/// Runs on its own thread with a small tokio runtime so the network probe never
/// blocks the UI thread; it reloads config only when the file changes so changing
/// `ollama-url` re-points the probe. The thread exits with the process when the
/// window closes.
fn spawn_ollama_probe(weak: slint::Weak<Settings>) {
    std::thread::Builder::new()
        .name("ollama-probe".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let mut last_mtime = None;
            let mut cfg = Config::default();
            loop {
                // Re-parse the config only when it changed; the network probe still
                // runs every tick to keep the reachable status live.
                let mtime = Config::config_mtime();
                if mtime != last_mtime {
                    last_mtime = mtime;
                    cfg = Config::load().unwrap_or_default();
                }
                let reachable = rt.block_on(crate::enhance::is_available(&cfg));
                // Bail out once the window is gone (process about to exit).
                if weak
                    .upgrade_in_event_loop(move |s| s.set_ollama_running(reachable))
                    .is_err()
                {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        })
        .expect("spawn ollama-probe thread");
}
