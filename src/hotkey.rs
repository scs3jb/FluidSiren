//! Global-hotkey driver (M2).
//!
//! Lets the user trigger dictation from anywhere on Wayland/Plasma, independent
//! of where focus is. Two trigger *modes* are supported:
//!
//!   * [`HotkeyMode::Toggle`]      — press once to start, press again to stop.
//!   * [`HotkeyMode::PushToTalk`]  — record while held, stop on release.
//!
//! and two *backends*:
//!
//!   1. [`HotkeyBackend::Portal`] — the XDG `GlobalShortcuts` portal via `ashpd`.
//!      This is the correct, sandbox-friendly Wayland mechanism. The compositor
//!      (KWin) owns the key grab; the user binds the *actual* key combo in
//!      **KDE System Settings → Shortcuts** (see module docs / the project README).
//!      We only register a named, abstract shortcut ("toggle_dictation").
//!
//!   2. [`HotkeyBackend::Evdev`] — raw `/dev/input/event*` reading via `evdev`.
//!      This is a true global key listener that works without any portal, and is
//!      the only backend that gives reliable *push-to-talk* key-up events today.
//!      It needs read access to the input devices — typically membership of the
//!      `input` group (`sudo usermod -aG input $USER` + re-login).
//!
//! The default backend is [`HotkeyBackend::Auto`]: try the portal first on
//! Hyprland and evdev first elsewhere. Failures leave the tray usable.
//!
//! Entry points:
//!   * [`spawn`]      — convenience: `Auto` backend, default evdev key.
//!   * [`spawn_with`] — full control over backend + evdev key.
//!
//! Both return immediately with a [`HotkeyHandle`]; the listener runs on its own
//! thread (the portal backend drives a private current-thread tokio runtime, so
//! it does not depend on the caller already being inside a runtime).

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, Result};

use crate::engine::DictationEngine;

/// The application-side identifier we register with the GlobalShortcuts portal.
/// KDE shows the `description` (below) to the user when they bind a key to it.
const SHORTCUT_ID: &str = "toggle_dictation";
const SHORTCUT_DESCRIPTION: &str = "Toggle / hold FluidSiren dictation";

/// How the key drives recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyMode {
    /// Press once to start, press again to stop.
    Toggle,
    /// Record while the key is held; stop on release.
    PushToTalk,
}

impl Default for HotkeyMode {
    fn default() -> Self {
        HotkeyMode::Toggle
    }
}

impl FromStr for HotkeyMode {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s
            .trim()
            .to_ascii_lowercase()
            .replace(['-', ' '], "_")
            .as_str()
        {
            "toggle" => Ok(HotkeyMode::Toggle),
            "push_to_talk" | "ptt" | "hold" => Ok(HotkeyMode::PushToTalk),
            other => Err(anyhow!(
                "unknown hotkey mode '{other}' (use 'toggle' or 'push_to_talk')"
            )),
        }
    }
}

/// Which listener implementation to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyBackend {
    /// Prefer the compositor binding on Hyprland and evdev elsewhere.
    Auto,
    /// XDG GlobalShortcuts portal only.
    Portal,
    /// Raw evdev `/dev/input` only.
    Evdev,
}

impl Default for HotkeyBackend {
    fn default() -> Self {
        HotkeyBackend::Auto
    }
}

impl FromStr for HotkeyBackend {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Ok(HotkeyBackend::Auto),
            "portal" | "xdg" | "globalshortcuts" => Ok(HotkeyBackend::Portal),
            "evdev" | "input" => Ok(HotkeyBackend::Evdev),
            other => Err(anyhow!(
                "unknown hotkey backend '{other}' (use 'auto', 'portal' or 'evdev')"
            )),
        }
    }
}

/// Handle to a running hotkey listener. Dropping it (or calling [`stop`]) asks
/// the listener to wind down. Keep it alive for as long as the hotkey should
/// work — usually the whole lifetime of the app.
///
/// [`stop`]: HotkeyHandle::stop
pub struct HotkeyHandle {
    inner: Arc<Shared>,
    #[allow(dead_code)] // read by `stop()`; also keeps the controller thread joinable
    thread: Option<JoinHandle<()>>,
}

/// Shared state between the public handle and the listener thread(s).
struct Shared {
    /// Cleared to `false` to request shutdown. Listener loops observe this.
    running: AtomicBool,
    /// Wakes the async portal loop so it can shut down promptly.
    notify: tokio::sync::Notify,
}

impl HotkeyHandle {
    /// Request shutdown and join the controller thread.
    /// (`main` keeps the handle for the process lifetime; Drop also signals stop.)
    #[allow(dead_code)]
    pub fn stop(mut self) {
        self.signal_stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    fn signal_stop(&self) {
        self.inner.running.store(false, Ordering::SeqCst);
        self.inner.notify.notify_one();
    }
}

impl Drop for HotkeyHandle {
    fn drop(&mut self) {
        // Best-effort: detach rather than block on drop. The controller thread
        // observes `running == false`, joins its evdev reader threads (each of
        // which wakes from its poll within ~250ms) and exits on its own.
        self.signal_stop();
    }
}

/// Convenience entry point: `Auto` backend, default evdev key (`KEY_F12`).
#[allow(dead_code)] // `main` uses `spawn_with`; this is the simple public entry
pub fn spawn(engine: DictationEngine, mode: HotkeyMode) -> Result<HotkeyHandle> {
    spawn_with(engine, mode, HotkeyBackend::Auto, "KEY_F12")
}

/// Spawn the hotkey listener with an explicit backend and evdev key name.
///
/// `evdev_key` is only used by the evdev backend (e.g. `"KEY_F12"`,
/// `"KEY_RIGHTCTRL"`); it is ignored by the portal backend, where the key is
/// chosen by the user in KDE System Settings.
///
/// Returns immediately; the listener runs on a background thread. An `Err` is
/// only returned for set-up problems we can detect synchronously (e.g. spawning
/// the thread). Backend-selection failures (portal missing, no input access) are
/// logged and — for `Auto` — fall through to the next backend.
pub fn spawn_with(
    engine: DictationEngine,
    mode: HotkeyMode,
    backend: HotkeyBackend,
    evdev_key: &str,
) -> Result<HotkeyHandle> {
    let inner = Arc::new(Shared {
        running: AtomicBool::new(true),
        notify: tokio::sync::Notify::new(),
    });
    let evdev_key = evdev_key.to_string();
    let thread_inner = inner.clone();

    let thread = std::thread::Builder::new()
        .name("hotkey-controller".into())
        .spawn(move || run_controller(thread_inner, engine, mode, backend, evdev_key))
        .map_err(|e| anyhow!("failed to spawn hotkey thread: {e}"))?;

    Ok(HotkeyHandle {
        inner,
        thread: Some(thread),
    })
}

/// Controller thread body: selects a backend and runs its listener.
fn run_controller(
    shared: Arc<Shared>,
    engine: DictationEngine,
    mode: HotkeyMode,
    backend: HotkeyBackend,
    evdev_key: String,
) {
    // Portal trigger = the configured hotkey in canonical form (e.g. "Ctrl+Shift+D").
    let normalized = Shortcut::parse(&evdev_key)
        .map(|sc| sc.display())
        .unwrap_or_else(|| evdev_key.clone());
    let trigger = normalized.as_str();
    match backend {
        HotkeyBackend::Portal => {
            if let Err(e) = run_portal(&shared, &engine, mode, Some(trigger)) {
                tracing::error!("global-shortcuts portal hotkey unavailable: {e:#}");
            }
        }
        HotkeyBackend::Evdev => {
            if let Err(e) = run_evdev(&shared, &engine, mode, &evdev_key) {
                tracing::error!("evdev hotkey unavailable: {e:#}");
            }
        }
        HotkeyBackend::Auto if crate::is_hyprland() => {
            if let Err(e_portal) = run_portal(&shared, &engine, mode, Some(trigger)) {
                if shared.running.load(Ordering::SeqCst) {
                    tracing::warn!(
                        "Hyprland GlobalShortcuts portal unavailable ({e_portal:#}); trying evdev"
                    );
                    if let Err(e_evdev) = run_evdev(&shared, &engine, mode, &evdev_key) {
                        tracing::error!(
                            "no global hotkey available (portal: {e_portal:#}; evdev: {e_evdev})"
                        );
                    }
                }
            }
        }
        HotkeyBackend::Auto => {
            // Try evdev first: when /dev/input is readable (you're in the `input`
            // group) it grabs the key directly and "just works" with no KDE setup.
            // Otherwise fall back to the GlobalShortcuts portal, which on KDE needs
            // a one-time binding in System Settings (the preferred trigger pre-fills
            // it) — the portal will not relay a key bound any other way.
            match run_evdev(&shared, &engine, mode, &evdev_key) {
                Ok(()) => {}
                Err(e_evdev) => {
                    if !shared.running.load(Ordering::SeqCst) {
                        return; // shutdown requested while probing evdev
                    }
                    tracing::info!(
                        "evdev hotkey unavailable ({e_evdev}); using the GlobalShortcuts portal. \
                         If the key does nothing, bind it in System Settings → Shortcuts → \
                         FluidSiren, or add yourself to the 'input' group for a direct hotkey."
                    );
                    if let Err(e_portal) = run_portal(&shared, &engine, mode, Some(trigger)) {
                        tracing::error!(
                            "no global hotkey available (evdev: {e_evdev}; portal: {e_portal:#})"
                        );
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Backend 1: XDG GlobalShortcuts portal (ashpd, async).
// ---------------------------------------------------------------------------

/// Run the portal listener to completion (blocks the controller thread).
///
/// Builds a private current-thread tokio runtime so it works whether or not the
/// caller is already inside a runtime. Returns `Err` if the portal can't be
/// reached or the shortcut can't be registered.
fn run_portal(
    shared: &Arc<Shared>,
    engine: &DictationEngine,
    mode: HotkeyMode,
    trigger: Option<&str>,
) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| anyhow!("portal tokio runtime: {e}"))?;
    rt.block_on(portal_loop(shared, engine, mode, trigger))
}

async fn portal_loop(
    shared: &Arc<Shared>,
    engine: &DictationEngine,
    mode: HotkeyMode,
    trigger: Option<&str>,
) -> Result<()> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_util::StreamExt;

    let shortcuts = GlobalShortcuts::new()
        .await
        .map_err(|e| anyhow!("connect to GlobalShortcuts portal: {e}"))?;

    // A session scopes our shortcut registrations and the Activated/Deactivated
    // signals we receive.
    let session = shortcuts
        .create_session()
        .await
        .map_err(|e| anyhow!("create portal session: {e}"))?;

    // Subscribe to the signal streams *before* binding, so we can't miss an
    // early activation.
    let mut activated = shortcuts
        .receive_activated()
        .await
        .map_err(|e| anyhow!("subscribe Activated: {e}"))?;
    let mut deactivated = shortcuts
        .receive_deactivated()
        .await
        .map_err(|e| anyhow!("subscribe Deactivated: {e}"))?;

    // Register the abstract shortcut with a preferred trigger (e.g. "F12") so KDE
    // binds it automatically on first registration. The user can still rebind it
    // in System Settings. Note: KDE only applies this when the shortcut has no
    // stored binding yet, so a previously-registered "none" must be cleared first.
    let new = NewShortcut::new(SHORTCUT_ID, SHORTCUT_DESCRIPTION).preferred_trigger(trigger);
    let request = shortcuts
        .bind_shortcuts(&session, &[new], None)
        .await
        .map_err(|e| anyhow!("bind_shortcuts call: {e}"))?;
    // `.response()` errors if the user cancelled the (KDE: automatic) dialog.
    let bound = request
        .response()
        .map_err(|e| anyhow!("bind_shortcuts response: {e}"))?;
    tracing::info!(
        "registered GlobalShortcuts: {} shortcut(s)",
        bound.shortcuts().len(),
    );
    // Self-bind the configured key so the hotkey works out of the box. KDE's
    // portal otherwise leaves a registered shortcut unassigned (the user would
    // have to bind it in System Settings); `setForeignShortcut` is the same call
    // that UI makes, and a real keypress on the bound key then fires dictation.
    if crate::is_hyprland() {
        tracing::info!("Hyprland shortcut registered as dev.altic.FluidSiren:{SHORTCUT_ID}; bind it with Hyprland's global dispatcher");
    } else if let Some(t) = trigger {
        set_portal_shortcut(t);
    }

    while shared.running.load(Ordering::SeqCst) {
        tokio::select! {
            // Shutdown requested via the handle.
            _ = shared.notify.notified() => {
                break;
            }
            ev = activated.next() => {
                match ev {
                    Some(a) if a.shortcut_id() == SHORTCUT_ID => {
                        match mode {
                            HotkeyMode::Toggle => engine.toggle(),
                            HotkeyMode::PushToTalk => {
                                engine.start();
                            }
                        }
                    }
                    Some(_) => {} // some other shortcut id — ignore
                    None => break, // stream ended (portal went away)
                }
            }
            ev = deactivated.next() => {
                match ev {
                    Some(d) if d.shortcut_id() == SHORTCUT_ID => {
                        // Deactivated == key released. Only meaningful for
                        // push-to-talk; in toggle mode we drive everything from
                        // Activated and ignore the release.
                        if mode == HotkeyMode::PushToTalk {
                            engine.stop();
                        }
                    }
                    Some(_) => {}
                    None => break,
                }
            }
        }
    }

    // Tidy up; ignore errors on the way out.
    let _ = session.close().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Backend 2: raw evdev /dev/input (true global key grab, real push-to-talk).
// ---------------------------------------------------------------------------

/// Run the evdev listener. Spawns one reader thread per keyboard device that
/// reports the target key, then blocks the controller thread until shutdown.
fn run_evdev(
    shared: &Arc<Shared>,
    engine: &DictationEngine,
    mode: HotkeyMode,
    key_name: &str,
) -> Result<()> {
    use evdev::Key;

    // evdev is single-key only; modifier combos are handled by the portal backend.
    let sc = Shortcut::parse(key_name).ok_or_else(|| anyhow!("invalid hotkey '{key_name}'"))?;
    if sc.has_modifier() {
        return Err(anyhow!("modifier combos use the portal backend, not evdev"));
    }
    let key: Key = key_from_name(&sc.key)
        .ok_or_else(|| anyhow!("evdev can't grab key '{}' (use the portal backend)", sc.key))?;

    // Find devices that can emit our key. Reading /dev/input needs `input` group
    // membership (or root). We enumerate /dev/input ourselves rather than using
    // evdev::enumerate(), which silently drops devices it cannot open — that hides
    // a *partial* grab, which is worse than no grab at all: we would listen on some
    // devices and miss the keyboard the user actually types on.
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir("/dev/input")
        .map_err(|e| anyhow!("read /dev/input: {e}"))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("event"))
        })
        .collect();
    paths.sort();

    let mut matched: Vec<(std::path::PathBuf, evdev::Device)> = Vec::new();
    let mut unreadable: Vec<std::path::PathBuf> = Vec::new();
    for path in paths {
        match evdev::Device::open(&path) {
            Ok(device) => {
                let supports = device
                    .supported_keys()
                    .map(|keys| keys.contains(key))
                    .unwrap_or(false);
                if supports {
                    matched.push((path, device));
                }
            }
            Err(e) => {
                // We cannot open it, but sysfs still tells us what it can emit, so
                // we can spot a device the user types on that we would have missed.
                if sysfs_advertises_key(&path, key) {
                    unreadable.push(path.clone());
                }
                tracing::debug!("evdev: cannot open {}: {e}", path.display());
            }
        }
    }

    // Bail out on partial coverage so `Auto` falls back to the portal, which the
    // compositor feeds from every device. This is not hypothetical: a YubiKey gets
    // a uaccess ACL from logind and advertises the whole key range, so on a machine
    // whose real keyboards are not readable it can be the *only* match.
    if !unreadable.is_empty() {
        let names: Vec<String> = unreadable.iter().map(|p| p.display().to_string()).collect();
        return Err(anyhow!(
            "{} input device(s) that can emit {key_name} are not readable ({}); \
             grabbing only the rest would miss the keyboard you type on. Add yourself \
             to the 'input' group (sudo usermod -aG input $USER) and re-login for a \
             direct hotkey.",
            names.len(),
            names.join(", ")
        ));
    }

    // Keep the reader handles so we can join them on shutdown — otherwise a rebind
    // (which drops the old handle and spawns a fresh listener) would leak the old
    // readers.
    let mut handles: Vec<JoinHandle<()>> = Vec::new();

    for (path, device) in matched {
        let shared = shared.clone();
        let engine = engine.clone();
        let path_dbg = path.clone();
        let spawn_res = std::thread::Builder::new()
            .name("hotkey-evdev".into())
            .spawn(move || evdev_reader(shared, engine, mode, key, device));
        match spawn_res {
            Ok(h) => {
                tracing::info!(
                    "evdev hotkey: watching {} for {:?}",
                    path_dbg.display(),
                    key
                );
                handles.push(h);
            }
            Err(e) => tracing::warn!(
                "evdev: could not spawn reader for {}: {e}",
                path_dbg.display()
            ),
        }
    }

    if handles.is_empty() {
        return Err(anyhow!(
            "no readable input device exposes {key_name}. Add yourself to the 'input' group \
             (sudo usermod -aG input $USER) and re-login, or pick a key your keyboard has."
        ));
    }

    // Park the controller thread until shutdown is requested. The reader threads do
    // the real work; each observes `running == false` within one poll timeout.
    while shared.running.load(Ordering::SeqCst) {
        std::thread::park_timeout(std::time::Duration::from_millis(250));
    }
    // Reap every reader so none outlives this listener (e.g. across a rebind).
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}

/// Does the device behind `/dev/input/eventN` advertise `key`?
///
/// Reads the sysfs key bitmap, which is world-readable, so this answers for
/// devices we have no permission to open.
fn sysfs_advertises_key(dev_path: &std::path::Path, key: evdev::Key) -> bool {
    let Some(name) = dev_path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let caps = format!("/sys/class/input/{name}/device/capabilities/key");
    match std::fs::read_to_string(caps) {
        Ok(bitmap) => key_bitmap_contains(&bitmap, key.code()),
        Err(_) => false,
    }
}

/// Test one key code against a sysfs `capabilities/key` bitmap.
///
/// The kernel prints the bitmap as space-separated 64-bit hex words, most
/// significant word first, so we index from the end.
fn key_bitmap_contains(bitmap: &str, code: u16) -> bool {
    let word = usize::from(code) / 64;
    let bit = u32::from(code) % 64;
    bitmap
        .split_whitespace()
        .rev()
        .nth(word)
        .and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|v| (v >> bit) & 1 == 1)
}

/// A parsed hotkey: optional modifiers + a base key (uppercased name, e.g. "F12",
/// "D", "SPACE"). Config stores the display form ("Ctrl+Shift+D", "F12").
#[derive(Default, Clone)]
pub struct Shortcut {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub key: String,
}

impl Shortcut {
    /// Parse "Ctrl+Shift+D", "F12", "Meta+Space", or a bare evdev name "KEY_F12".
    /// A single control character (Ctrl+letter capture) is decoded back to the letter.
    pub fn parse(s: &str) -> Option<Shortcut> {
        let parts: Vec<&str> = s
            .split('+')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        let (mods, key) = parts.split_at(parts.len().checked_sub(1)?);
        let mut sc = Shortcut::default();
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => sc.ctrl = true,
                "shift" => sc.shift = true,
                "alt" | "option" => sc.alt = true,
                "meta" | "super" | "win" | "logo" | "cmd" => sc.meta = true,
                _ => return None,
            }
        }
        let raw = key.first()?;
        let raw = raw
            .strip_prefix("KEY_")
            .or_else(|| raw.strip_prefix("key_"))
            .unwrap_or(raw);
        sc.key = normalize_base_key(raw);
        if sc.key.is_empty() {
            return None;
        }
        Some(sc)
    }

    /// Canonical display / config form, e.g. "Ctrl+Shift+D".
    pub fn display(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.meta {
            s.push_str("Meta+");
        }
        s.push_str(&display_key(&self.key));
        s
    }

    pub fn has_modifier(&self) -> bool {
        self.ctrl || self.shift || self.alt || self.meta
    }
}

/// Prettify the (uppercased) base key for display: letters/digits/F-keys as-is,
/// named keys title-cased (SPACE → Space, PAUSE → Pause).
fn display_key(key: &str) -> String {
    if key.chars().count() <= 1 {
        return key.to_string();
    }
    if key.starts_with('F') && key[1..].chars().all(|c| c.is_ascii_digit()) {
        return key.to_string();
    }
    let mut c = key.chars();
    let first = c.next().unwrap();
    format!("{first}{}", c.as_str().to_ascii_lowercase())
}

/// Normalize a base-key token: single printable char → uppercase; single control
/// char (1–26, i.e. Ctrl+letter) → its letter; named key → uppercased name.
fn normalize_base_key(k: &str) -> String {
    if k.chars().count() == 1 {
        let c = k.chars().next().unwrap();
        let code = c as u32;
        if (1..=26).contains(&code) {
            return ((b'A' + code as u8 - 1) as char).to_string();
        }
        return c.to_ascii_uppercase().to_string();
    }
    k.to_ascii_uppercase()
}

/// Bind the KDE GlobalShortcuts (portal) `toggle_dictation` shortcut to the given
/// hotkey string (e.g. "Ctrl+Shift+D"), via kglobalaccel's `setForeignShortcut`
/// — the same call System Settings makes. Makes a settings rebind / startup
/// self-bind take effect on a real keypress. Best-effort and non-fatal.
pub fn set_portal_shortcut(shortcut: &str) {
    if crate::is_hyprland() {
        return;
    }
    let Some(qt) = Shortcut::parse(shortcut).and_then(|sc| qt_keycode(&sc)) else {
        tracing::warn!("no Qt keycode for hotkey '{shortcut}'; portal binding not updated");
        return;
    };
    let action =
        format!("['dev.altic.FluidSiren','{SHORTCUT_ID}','FluidSiren','{SHORTCUT_DESCRIPTION}']");
    let result = std::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.kde.kglobalaccel",
            "--object-path",
            "/kglobalaccel",
            "--method",
            "org.kde.KGlobalAccel.setForeignShortcut",
            &action,
            &format!("[{qt}]"),
        ])
        .output();
    match result {
        Ok(o) if o.status.success() => tracing::info!("portal shortcut set to {shortcut}"),
        Ok(o) => tracing::warn!(
            "setForeignShortcut failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => tracing::warn!("could not run gdbus to set portal shortcut: {e}"),
    }
}

/// `Qt::Key` value for a shortcut: base key OR'd with modifier flags.
fn qt_keycode(sc: &Shortcut) -> Option<i32> {
    let mut code = qt_base_key(&sc.key)?;
    if sc.shift {
        code |= 0x0200_0000;
    }
    if sc.ctrl {
        code |= 0x0400_0000;
    }
    if sc.alt {
        code |= 0x0800_0000;
    }
    if sc.meta {
        code |= 0x1000_0000;
    }
    Some(code)
}

/// `Qt::Key` for a base key name (no modifiers).
fn qt_base_key(key: &str) -> Option<i32> {
    // Function keys: Qt::Key_F1 = 0x01000030.
    if let Some(n) = key.strip_prefix('F').and_then(|s| s.parse::<i32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x0100_0030 + (n - 1));
        }
    }
    // Single ASCII letter / digit: Qt key == uppercase ASCII code.
    if key.chars().count() == 1 {
        let c = key.chars().next().unwrap();
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase() as i32);
        }
    }
    Some(match key {
        "SPACE" => 0x20,
        "TAB" => 0x0100_0001,
        "RETURN" | "ENTER" => 0x0100_0004,
        "ESC" | "ESCAPE" => 0x0100_0000,
        "BACKSPACE" => 0x0100_0003,
        "INSERT" => 0x0100_0006,
        "DELETE" => 0x0100_0007,
        "HOME" => 0x0100_0010,
        "END" => 0x0100_0011,
        "PAGEUP" => 0x0100_0016,
        "PAGEDOWN" => 0x0100_0017,
        "UP" => 0x0100_0013,
        "DOWN" => 0x0100_0015,
        "LEFT" => 0x0100_0012,
        "RIGHT" => 0x0100_0014,
        "PAUSE" => 0x0100_0008,
        "SCROLLLOCK" => 0x0100_0026,
        "PRINT" => 0x0100_0009,
        "MENU" => 0x0100_0055,
        _ => return None,
    })
}

/// Per-device read loop, one thread per device. `fetch_events` is a *blocking*
/// read that can't be interrupted, so a naive loop would strand this thread until
/// the next keystroke — leaking it across a hotkey rebind and letting a stale
/// binding fire once more. Instead we `poll(2)` the device fd with a timeout and
/// only read when it's actually readable, so the loop re-checks `running` at least
/// every `POLL_TIMEOUT_MS` and exits promptly on shutdown.
fn evdev_reader(
    shared: Arc<Shared>,
    engine: DictationEngine,
    mode: HotkeyMode,
    key: evdev::Key,
    mut device: evdev::Device,
) {
    use evdev::InputEventKind;
    use std::os::unix::io::AsRawFd;

    // How long a poll blocks before we loop back to re-check `running`. Also the
    // worst-case shutdown latency for this reader.
    const POLL_TIMEOUT_MS: libc::c_int = 250;
    let fd = device.as_raw_fd();

    while shared.running.load(Ordering::SeqCst) {
        // Wait for input OR the timeout. This keeps the fd blocking (we only call
        // fetch_events once poll reports it readable) while never stranding the
        // thread past a shutdown request.
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ret = unsafe { libc::poll(&mut pfd, 1, POLL_TIMEOUT_MS) };
        if ret < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue; // EINTR — re-check running and poll again
            }
            tracing::warn!("evdev: poll error, dropping reader: {err}");
            return;
        }
        if ret == 0 {
            continue; // timeout — loop re-checks `running`
        }
        // A device unplugged mid-read surfaces as POLLHUP/POLLERR; stop cleanly
        // instead of spinning (poll would return those flags immediately forever).
        if pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            tracing::warn!(
                "evdev: device gone (poll revents {}), dropping reader",
                pfd.revents
            );
            return;
        }
        if pfd.revents & libc::POLLIN == 0 {
            continue;
        }

        let events = match device.fetch_events() {
            Ok(ev) => ev,
            Err(e) => {
                // A device can be unplugged between poll and read. Log and stop.
                tracing::warn!("evdev: device read error, dropping reader: {e}");
                return;
            }
        };

        for event in events {
            if !matches!(event.kind(), InputEventKind::Key(k) if k == key) {
                continue;
            }
            // value: 1 = press (key-down), 0 = release (key-up), 2 = autorepeat.
            match event.value() {
                1 => match mode {
                    HotkeyMode::Toggle => engine.toggle(),
                    HotkeyMode::PushToTalk => engine.start(),
                },
                0 => {
                    if mode == HotkeyMode::PushToTalk {
                        engine.stop();
                    }
                }
                _ => {} // ignore autorepeat
            }
        }
    }
}

/// Map a small set of human key names to `evdev::Key`. Covers the keys people
/// actually pick for a dictation hotkey (function keys, modifiers, and a few
/// odds). Returns `None` for anything unrecognised.
fn key_from_name(name: &str) -> Option<evdev::Key> {
    use evdev::Key;
    // Accept "F12", "KEY_F12", "key_f12" etc.
    let up = name.trim().to_ascii_uppercase();
    let up = up.strip_prefix("KEY_").unwrap_or(&up);
    Some(match up {
        "F1" => Key::KEY_F1,
        "F2" => Key::KEY_F2,
        "F3" => Key::KEY_F3,
        "F4" => Key::KEY_F4,
        "F5" => Key::KEY_F5,
        "F6" => Key::KEY_F6,
        "F7" => Key::KEY_F7,
        "F8" => Key::KEY_F8,
        "F9" => Key::KEY_F9,
        "F10" => Key::KEY_F10,
        "F11" => Key::KEY_F11,
        "F12" => Key::KEY_F12,
        "RIGHTCTRL" | "RCTRL" => Key::KEY_RIGHTCTRL,
        "LEFTCTRL" | "LCTRL" => Key::KEY_LEFTCTRL,
        "RIGHTALT" | "RALT" | "ALTGR" => Key::KEY_RIGHTALT,
        "LEFTALT" | "LALT" => Key::KEY_LEFTALT,
        "RIGHTSHIFT" | "RSHIFT" => Key::KEY_RIGHTSHIFT,
        "LEFTSHIFT" | "LSHIFT" => Key::KEY_LEFTSHIFT,
        "RIGHTMETA" | "RMETA" | "RSUPER" | "RWIN" => Key::KEY_RIGHTMETA,
        "LEFTMETA" | "LMETA" | "LSUPER" | "LWIN" | "SUPER" => Key::KEY_LEFTMETA,
        "CAPSLOCK" | "CAPS" => Key::KEY_CAPSLOCK,
        "SCROLLLOCK" => Key::KEY_SCROLLLOCK,
        "PAUSE" => Key::KEY_PAUSE,
        "INSERT" | "INS" => Key::KEY_INSERT,
        "MENU" | "COMPOSE" => Key::KEY_COMPOSE,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disp(s: &str) -> String {
        Shortcut::parse(s).unwrap().display()
    }
    fn qt(s: &str) -> i32 {
        qt_keycode(&Shortcut::parse(s).unwrap()).unwrap()
    }

    // Real sysfs `capabilities/key` bitmaps, copied off a live machine.
    const YUBIKEY: &str = "e080ffdf01cfffff fffffffffffffffe";
    const STREAM_DECK: &str = "1000000000000 0 0 0";

    #[test]
    fn key_bitmap_decodes_sysfs_words() {
        use evdev::Key;
        // A YubiKey is a HID keyboard: it claims F12 and the whole letter range,
        // which is why it can look like the only keyboard on the machine.
        assert!(key_bitmap_contains(YUBIKEY, Key::KEY_F12.code()));
        assert!(key_bitmap_contains(YUBIKEY, Key::KEY_A.code()));
        // A Stream Deck claims one key and nothing else.
        assert!(!key_bitmap_contains(STREAM_DECK, Key::KEY_F12.code()));
        // Codes past the end of the bitmap are absent, not a panic.
        assert!(!key_bitmap_contains(STREAM_DECK, 700));
        assert!(!key_bitmap_contains("", Key::KEY_F12.code()));
        assert!(!key_bitmap_contains("zzz", Key::KEY_F12.code()));
    }

    #[test]
    fn parse_and_display() {
        assert_eq!(disp("F12"), "F12");
        assert_eq!(disp("KEY_F12"), "F12"); // legacy evdev name
        assert_eq!(disp("ctrl+shift+d"), "Ctrl+Shift+D");
        assert_eq!(disp("Meta+space"), "Meta+Space");
        assert_eq!(disp("super+win+d"), "Meta+D"); // super/win → meta, dedup
    }

    #[test]
    fn control_char_decodes_to_letter() {
        // Ctrl+D captured in-window arrives as the control char \u{4}.
        assert_eq!(disp("ctrl+\u{4}"), "Ctrl+D");
        assert_eq!(disp("ctrl+\u{1}"), "Ctrl+A");
    }

    #[test]
    fn qt_keycodes() {
        assert_eq!(qt("F1"), 0x0100_0030);
        assert_eq!(qt("F12"), 0x0100_003B); // 16777275
        assert_eq!(qt("D"), 0x44); // Qt::Key_D
        assert_eq!(qt("Ctrl+Shift+D"), 0x44 | 0x0400_0000 | 0x0200_0000);
        assert_eq!(qt("Meta+Space"), 0x20 | 0x1000_0000);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Shortcut::parse("Hyper+D").is_none()); // unknown modifier
        assert!(Shortcut::parse("").is_none());
        assert!(qt_keycode(&Shortcut::parse("ScrollLock").unwrap()).is_some());
    }

    #[test]
    fn evdev_only_single_keys() {
        let combo = Shortcut::parse("Ctrl+D").unwrap();
        assert!(combo.has_modifier());
        let single = Shortcut::parse("F12").unwrap();
        assert!(!single.has_modifier());
    }
}
