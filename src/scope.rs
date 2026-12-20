//! Self-heal the app's systemd scope so the KDE GlobalShortcuts portal identifies
//! us correctly.
//!
//! xdg-desktop-portal identifies a non-sandboxed app by its systemd unit
//! (cgroup). A process launched from a terminal inherits that terminal's scope —
//! so if FluidSiren is started from a terminal living inside another app's scope
//! (e.g. a terminal multiplexer), the GlobalShortcuts portal would register our
//! shortcut under THAT app and hijack its shortcuts.
//!
//! To avoid this we re-exec ourselves inside a dedicated transient scope named
//! `app-dev.altic.FluidSiren-<pid>.scope`, from which the portal derives the app
//! id `dev.altic.FluidSiren`. The matching `.desktop` file must be installed for
//! the portal to accept that id (otherwise it returns NotAllowed and we fall back
//! to evdev). Best-effort: any failure logs and continues.

pub const APP_ID: &str = "dev.altic.FluidSiren";

/// Path to run this same program again (Settings window, timing children).
/// `/proc/self/exe` works after an install renamed a new binary over ours;
/// `current_exe()` then names "<path> (deleted)", which does not exist, and
/// Settings would not open.
pub fn self_exe() -> std::path::PathBuf {
    let proc = std::path::PathBuf::from("/proc/self/exe");
    if proc.exists() {
        proc
    } else {
        std::env::current_exe().unwrap_or(proc)
    }
}

/// Re-exec into our own systemd scope unless we're already in one. No-op without
/// systemd / on the re-exec'd child (loop-guarded) / when already correct.
pub fn reexec_in_own_scope_if_needed(forwarded_args: &[String]) {
    use std::os::unix::process::CommandExt;

    // Loop guard: the re-exec'd child carries this env var.
    if std::env::var_os("FLUIDSIREN_REEXEC").is_some() {
        return;
    }
    // Already in our own scope? (also matches a KDE-launched app-<id>@<n>.scope)
    match std::fs::read_to_string("/proc/self/cgroup") {
        Ok(c) if c.contains(APP_ID) => return,
        Ok(_) => {}
        Err(_) => return, // no cgroup info (not Linux/systemd) — nothing to do
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return,
    };
    let unit = format!("app-{APP_ID}-{}", std::process::id());
    tracing::info!("re-executing in own systemd scope '{unit}' for a correct portal app id");

    // `exec` replaces this process image; it only returns on failure.
    let err = std::process::Command::new("systemd-run")
        .args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--unit",
            &unit,
            "--",
        ])
        .arg(&exe)
        .args(forwarded_args)
        .env("FLUIDSIREN_REEXEC", "1")
        .exec();
    tracing::warn!(
        "could not re-exec into own scope ({err}); continuing. The global shortcut \
         may attach to the launching app's id — install systemd-run, or launch via \
         the installed FluidSiren .desktop entry."
    );
}

#[cfg(test)]
mod tests {
    use super::self_exe;

    /// Reported 2026-12-20: Settings did not open after an install replaced the
    /// running binary. A copy of this test binary replaces its own file the way
    /// scripts/replace-files.sh does, then starts itself again.
    #[test]
    fn starts_itself_after_its_file_is_replaced() {
        if std::env::var_os("FLUIDSIREN_SELF_EXE_PROBE").is_some() {
            let bin = std::env::current_exe().unwrap();
            let new = bin.with_extension("new");
            std::fs::copy(&bin, &new).unwrap();
            std::fs::rename(&new, &bin).unwrap();
            let old_way = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--list")
                .output();
            assert!(old_way.is_err(), "current_exe() should fail here");
            let out = std::process::Command::new(self_exe()).arg("--list").output().unwrap();
            assert!(out.status.success());
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let copy = tmp.path().join("fluidsiren-test");
        std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let out = std::process::Command::new(&copy)
            .args(["--exact", "scope::tests::starts_itself_after_its_file_is_replaced"])
            .env("FLUIDSIREN_SELF_EXE_PROBE", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}
