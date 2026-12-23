//! FluidSiren for Linux.
//!
//! The capture→transcribe→enhance→inject pipeline lives in `engine`. In normal
//! use the tray and overlay show the engine state, and the global hotkey
//! (`hotkey`) triggers dictation from anywhere.
//! `--file` / `--seconds` are non-interactive test modes that bypass the UI.

mod asr;
mod audio;
mod config;
mod engine;
mod enhance;
mod fillers;
mod hotkey;
mod hyprland;
mod inject;
mod numbers;
mod ollama;
mod overlay;
#[cfg(feature = "parakeet")]
mod parakeet;
mod parakeet_cpp;
mod scope;
mod ui;
mod worker;

use anyhow::{anyhow, Result};
use config::Config;
use engine::{DictationEngine, EngineEvent};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn is_hyprland() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
        || std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop
                .split(':')
                .any(|name| name.eq_ignore_ascii_case("Hyprland"))
        })
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                // ashpd/zbus emit noisy (harmless) portal property-cache warnings.
                .unwrap_or_else(|_| "info,ashpd=error,zbus=error".into()),
        )
        .with_target(false)
        .init();

    // Parse mode early. UI mode needs its own systemd scope so the GlobalShortcuts
    // portal attributes our shortcut to FluidSiren — not to whatever launched us
    // (a terminal inside another app's scope would otherwise be hijacked). This
    // may re-exec the process; do it before any heavy work like model loading.
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Child process used by parakeet_cpp to time GPU against CPU.
    if args.first().map(String::as_str) == Some("--time-parakeet") {
        let (Some(kind), Some(model)) = (args.get(1), args.get(2)) else {
            return Err(anyhow!("usage: fluidsiren --time-parakeet gpu|cpu <model.gguf>"));
        };
        return parakeet_cpp::time_main(kind, std::path::Path::new(model));
    }

    // Child process that holds the speech model (`worker.rs`).
    if args.first().map(String::as_str) == Some("--speech-worker") {
        return worker::worker_main();
    }

    // Installer step: download the model "auto" picks and time GPU against CPU.
    if args.first().map(String::as_str) == Some("--prepare") {
        return parakeet_cpp::prepare_main();
    }

    if args.first().map(String::as_str) == Some("--ensure-hyprland-hotkey") {
        match hyprland::ensure_configured()? {
            hyprland::Binding::Managed => {
                println!("==> FluidSiren Hyprland binding is configured.")
            }
            hyprland::Binding::Manual => {
                println!("==> Keeping the existing manual FluidSiren Hyprland binding.")
            }
            hyprland::Binding::Skipped => (),
        }
        return Ok(());
    }

    // Settings UI runs as its own process (own event loop) — no model/hotkey/scope.
    let cfg = Arc::new(Mutex::new(Config::load()?));
    if args.first().map(String::as_str) == Some("--settings") {
        return ui::run_settings(cfg);
    }

    println!(
        "FluidSiren (Linux) — config: {}",
        Config::config_path()?.display()
    );
    let test_mode = matches!(
        args.first().map(String::as_str),
        Some("--file") | Some("--seconds")
    );
    if !test_mode {
        scope::reexec_in_own_scope_if_needed(&args);
    }

    let snapshot = cfg.lock().unwrap().clone();

    // Start and warm Ollama in the background so neither service activation
    // nor model loading delays the hotkey.
    if snapshot.enhance {
        let warm_cfg = snapshot.clone();
        std::thread::spawn(move || {
            match ollama::start() {
                Ok(()) => println!("Ollama enhancement enabled — local server ensured running."),
                Err(e) => eprintln!(
                    "Ollama enhancement enabled, but the server could not be started: {e:#}"
                ),
            }
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                match rt.block_on(enhance::warm_up(&warm_cfg)) {
                    Ok(()) => println!(
                        "Ollama model warmed up (kept alive for {}).",
                        warm_cfg.ollama_keep_alive
                    ),
                    Err(e) => eprintln!("Ollama warm-up failed: {e:#}"),
                }
            }
        });
    }

    // Non-interactive test/automation modes — never touch the UI or hotkey.
    if test_mode {
        // Load the model up front so a failure exits with an error.
        let rt = tokio::runtime::Runtime::new()?;
        let transcriber = rt.block_on(asr::LoadedTranscriber::load(&snapshot, &|_| {}))?;
        drop(rt); // the engine builds its own runtime; release this one.
        let deliver_transcript = args.iter().any(|a| a == "--inject");
        if !deliver_transcript {
            eprintln!("(test mode: pass --inject to type and copy the transcript)");
        }
        let engine = DictationEngine::spawn(
            cfg.clone(),
            Some(transcriber),
            Box::new(|ev| {
                if let EngineEvent::Error(e) = ev {
                    eprintln!("Engine error: {e}");
                }
            }),
            deliver_transcript,
        );
        match args.first().map(String::as_str) {
            Some("--file") => {
                let path = args
                    .get(1)
                    .map(PathBuf::from)
                    .ok_or_else(|| anyhow!("usage: fluidsiren --file <path.wav>"))?;
                print_transcript(engine.process_blocking(audio::load_wav(&path)?));
            }
            Some("--seconds") => {
                let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5.0);
                println!("Recording {secs}s from default mic...");
                print_transcript(engine.process_blocking(audio::record_for(secs)?));
            }
            _ => {}
        }
        engine.shutdown();
        return Ok(());
    }

    // The tray and overlay update through the engine's callback. Start the
    // global hotkey here so it can drive that same engine. The engine downloads
    // and loads the speech model in the background so the tray appears at once.
    let cfg_for_engine = cfg.clone();
    let cfg_for_hotkey = cfg.clone();

    ui::run(move |callback| {
        let engine = DictationEngine::spawn(cfg_for_engine, None, callback, true);
        spawn_hotkey_watcher(engine.clone(), cfg_for_hotkey);
        engine
    })
}

/// Spawn the hotkey listener from the current config; `None` if it couldn't start.
fn spawn_hotkey(engine: &DictationEngine, cfg: &Config) -> Option<hotkey::HotkeyHandle> {
    let mode = cfg
        .hotkey_mode
        .parse::<hotkey::HotkeyMode>()
        .unwrap_or_default();
    let backend = cfg
        .hotkey_backend
        .parse::<hotkey::HotkeyBackend>()
        .unwrap_or_default();
    match hotkey::spawn_with(engine.clone(), mode, backend, &cfg.hotkey_key) {
        Ok(handle) => {
            println!("Starting global hotkey listener ({mode:?} / {backend:?}).");
            Some(handle)
        }
        Err(e) => {
            eprintln!("Global hotkey unavailable ({e:#}) — tray still works.");
            None
        }
    }
}

/// Own the hotkey listener on a background thread and re-bind it when the
/// config's hotkey fields change (e.g. via the settings "Rebind" button).
fn spawn_hotkey_watcher(engine: DictationEngine, cfg: Arc<Mutex<Config>>) {
    std::thread::Builder::new()
        .name("hotkey-watcher".into())
        .spawn(move || {
            let mut current = cfg.lock().unwrap().clone();
            let mut _handle = spawn_hotkey(&engine, &current);
            let mut last_mtime = Config::config_mtime();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                // Skip the read+parse unless the file actually changed on disk.
                let mtime = Config::config_mtime();
                if mtime == last_mtime {
                    continue;
                }
                last_mtime = mtime;
                let Ok(latest) = Config::load() else { continue };
                let changed = latest.hotkey_key != current.hotkey_key
                    || latest.hotkey_mode != current.hotkey_mode
                    || latest.hotkey_backend != current.hotkey_backend;
                if changed {
                    println!(
                        "Hotkey config changed ({} → {}); re-binding.",
                        current.hotkey_key, latest.hotkey_key
                    );
                    _handle = None; // stop the old listener before starting the new one
                    _handle = spawn_hotkey(&engine, &latest);
                    current = latest;
                }
            }
        })
        .expect("spawn hotkey-watcher thread");
}

fn print_transcript(text: String) {
    if text.is_empty() {
        println!("(no speech detected)");
    } else {
        println!("Transcript: {text}");
    }
}
