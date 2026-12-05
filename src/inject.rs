//! Deliver dictation through the Wayland clipboard and the focused window.

use anyhow::{bail, Context, Result};
use std::io::{self, Write};
use std::process::{Command, Output, Stdio};

/// Keep the transcript on the clipboard and deliver it to the focused app.
pub fn deliver_text(text: &str, on_error: impl Fn(String)) {
    let clipboard_ready = match copy_text(text) {
        Ok(()) => true,
        Err(e) => {
            on_error(format!("clipboard copy failed: {e:#}"));
            false
        }
    };
    if let Err(e) = insert_text(text, clipboard_ready) {
        on_error(format!("injection failed: {e:#}"));
    }
}

fn copy_text(text: &str) -> Result<()> {
    // wl-copy forks a process to serve the selection. A stderr pipe inherited
    // by that process would keep wait_with_output blocked until the next copy.
    let output = write_text(
        Command::new("wl-copy")
            .args(["--type", "text/plain;charset=utf-8"])
            .stderr(Stdio::null()),
        text,
    )
    .context("running wl-copy (install wl-clipboard for transcript copying)")?;
    check_output("wl-copy", output)
}

/// Insert the transcript into the focused window. Never paste a stale selection
/// if copying the new transcript failed.
fn insert_text(text: &str, clipboard_ready: bool) -> Result<()> {
    if text.is_empty() || std::env::var_os("FLUIDSIREN_NO_INJECT").is_some() {
        return Ok(());
    }

    if crate::is_hyprland() {
        return if clipboard_ready {
            paste_hyprland()
        } else {
            Ok(())
        };
    }

    let output = Command::new("ydotool")
        .args(["type", "--", text])
        .output()
        .context("running ydotool (install ydotool and start ydotoold)")?;
    check_output("ydotool", output)
}

fn paste_hyprland() -> Result<()> {
    // Virtual keymaps and rapid per-character key events can corrupt text in
    // clients such as Chromium. Send one real paste shortcut instead.
    let output = hyprctl(["-j", "activewindow"])?;
    if !output.status.success() {
        return check_output("hyprctl", output);
    }
    let window: ActiveWindow =
        serde_json::from_slice(&output.stdout).context("reading Hyprland's focused window")?;
    let address = window.address.strip_prefix("0x").unwrap_or_default();
    if address.is_empty() || !address.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("no focused Hyprland window to paste into");
    }
    let target = format!("address:0x{address}");
    let mods = paste_modifiers(&window.class);
    let lua = format!(r#"hl.dsp.send_shortcut({{window="{target}",mods="{mods}",key="v"}})"#);
    if hyprctl_dispatch(["dispatch", lua.as_str()]).is_ok() {
        return Ok(());
    }
    // Older Hyprland releases use the hyprland.conf dispatcher syntax.
    let legacy = format!("{mods},v,{target}");
    hyprctl_dispatch(["dispatch", "sendshortcut", legacy.as_str()])
        .context("pasting the transcript via Hyprland (it is still on the clipboard)")
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct ActiveWindow {
    address: String,
    class: String,
}

fn paste_modifiers(class: &str) -> &'static str {
    match class.to_ascii_lowercase().as_str() {
        "alacritty"
        | "com.mitchellh.ghostty"
        | "foot"
        | "footclient"
        | "kitty"
        | "org.gnome.terminal"
        | "org.gnome.console"
        | "org.kde.konsole"
        | "org.wezfurlong.wezterm"
        | "xfce4-terminal" => "CTRL SHIFT",
        _ => "CTRL",
    }
}

fn hyprctl<const N: usize>(args: [&str; N]) -> Result<Output> {
    Command::new("hyprctl")
        .args(args)
        .output()
        .context("running hyprctl")
}

fn hyprctl_dispatch<const N: usize>(args: [&str; N]) -> Result<()> {
    let output = hyprctl(args)?;
    let reply = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    check_output("hyprctl", output)?;
    if reply.lines().last() != Some("ok") {
        bail!("hyprctl rejected the paste shortcut: {reply}");
    }
    Ok(())
}

fn write_text(command: &mut Command, text: &str) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(text.as_bytes());
    let output = child.wait_with_output()?;
    // Prefer the tool's own error if it exited without reading all of stdin.
    if output.status.success() {
        written?;
    }
    Ok(output)
}

fn check_output(name: &str, output: Output) -> Result<()> {
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            bail!("{name} exited with {}", output.status);
        }
        bail!("{name} exited with {}: {detail}", output.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    const TRANSCRIPT: &str = "I hadn't been stuck on a plateau.  Café déjà vu!\n";

    #[test]
    fn hyprland_delivery_isolated_from_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, script) in [
            (
                "wl-copy",
                r#"#!/bin/sh
set -eu
[ "$#" = 2 ] && [ "$1" = --type ] && [ "$2" = 'text/plain;charset=utf-8' ] || exit 1
[ "$SCENARIO" != copy-failed ] || exit 1
/bin/cat > clipboard
"#,
            ),
            (
                "hyprctl",
                r#"#!/bin/sh
set -eu
[ -f clipboard ] || exit 1
if [ "$*" = '-j activewindow' ]; then
    printf '%s\n' activewindow >> calls
    printf '%s\n' '{"address":"0xabc","class":"google-chrome"}'
elif [ "$#" = 2 ] && [ "$1" = dispatch ] &&
     [ "$2" = 'hl.dsp.send_shortcut({window="address:0xabc",mods="CTRL",key="v"})' ]; then
    printf '%s\n' paste >> calls
    printf '%s\n' ok
else
    exit 1
fi
"#,
            ),
        ] {
            let path = root.join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let expected = TRANSCRIPT.repeat(32);
        for scenario in ["paste", "copy-only", "copy-failed"] {
            let clipboard = root.join("clipboard");
            let calls = root.join("calls");
            fs::write(&clipboard, "stale").unwrap();
            fs::write(&calls, "").unwrap();
            // No inherited display, session bus, input socket, or executable
            // search path. No desktop helpers can run, even on test failure.
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args(["--ignored", "--exact", "inject::tests::delivery_fixture"])
                .env_clear()
                .env("PATH", root)
                .env("HOME", root)
                .env("XDG_RUNTIME_DIR", root)
                .env("XDG_CURRENT_DESKTOP", "Hyprland")
                .env("SCENARIO", scenario)
                .current_dir(root);
            if scenario == "copy-only" {
                child.env("FLUIDSIREN_NO_INJECT", "1");
            }
            let output = child.output().unwrap();
            assert!(output.status.success(), "{scenario}: {output:?}");
            assert_eq!(
                fs::read_to_string(&clipboard).unwrap(),
                if scenario == "copy-failed" {
                    "stale"
                } else {
                    expected.as_str()
                },
                "{scenario}"
            );
            assert_eq!(
                fs::read_to_string(&calls).unwrap(),
                if scenario == "paste" {
                    "activewindow\npaste\n"
                } else {
                    ""
                },
                "{scenario}"
            );
        }
    }

    #[test]
    #[ignore = "child process of hyprland_delivery_isolated_from_desktop"]
    fn delivery_fixture() {
        let scenario = std::env::var("SCENARIO").expect("run the parent test instead");
        // Refuse to run if anyone invoked the ignored test directly with their
        // normal environment. The child may use only the two local stand-ins.
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(std::env::var_os("PATH").as_deref(), Some(cwd.as_os_str()));
        assert_eq!(
            std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
            Some(cwd.as_os_str())
        );
        for var in [
            "WAYLAND_DISPLAY",
            "WAYLAND_SOCKET",
            "DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
            "HYPRLAND_INSTANCE_SIGNATURE",
            "YDOTOOL_SOCKET",
        ] {
            assert!(std::env::var_os(var).is_none(), "unexpected {var}");
        }
        let errors = std::cell::RefCell::new(Vec::new());
        deliver_text(&TRANSCRIPT.repeat(32), |e| errors.borrow_mut().push(e));
        let errors = errors.into_inner();
        if scenario == "copy-failed" {
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].starts_with("clipboard copy failed:"));
        } else {
            assert!(errors.is_empty(), "{errors:?}");
        }
    }

    #[test]
    fn hyprland_paste_uses_terminal_shortcut_only_for_known_terminals() {
        let terminal: ActiveWindow = serde_json::from_str(
            r#"{"address":"0x123","class":"com.mitchellh.ghostty","title":"Terminal"}"#,
        )
        .unwrap();
        assert_eq!(paste_modifiers(&terminal.class), "CTRL SHIFT");
        assert_eq!(paste_modifiers("Alacritty"), "CTRL SHIFT");
        assert_eq!(paste_modifiers("google-chrome"), "CTRL");
    }
}
