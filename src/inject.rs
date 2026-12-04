//! Deliver dictation through the Wayland clipboard and the focused window.

use anyhow::{bail, Context, Result};
use std::io::{self, Write};
use std::process::{Command, Output, Stdio};

/// Keep the final transcript available for repeated pastes.
pub fn copy_text(text: &str) -> Result<()> {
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

/// Type into the focused window using the compositor's native path on Hyprland.
pub fn type_text(text: &str) -> Result<()> {
    if std::env::var_os("FLUIDSIREN_NO_INJECT").is_some() {
        return Ok(());
    }

    if crate::is_hyprland() {
        match type_wayland(text) {
            Ok(()) => return Ok(()),
            Err(e) if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::NotFound) => {
                tracing::warn!("wtype is missing; trying ydotool (install wtype for Hyprland)");
            }
            Err(e) => return Err(e),
        }
    }

    let output = Command::new("ydotool")
        .args(["type", "--", text])
        .output()
        .context("running ydotool (install ydotool and start ydotoold)")?;
    check_output("ydotool", output)
}

fn type_wayland(text: &str) -> Result<()> {
    // Preserve wtype's text handling for non-printing characters.
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        let output = write_text(Command::new("wtype").arg("-").stderr(Stdio::piped()), text)
            .context("running wtype")?;
        return check_output("wtype", output);
    }

    // wtype's text mode sleeps after every press and release. Its explicit
    // key commands retain the compositor round trips without those sleeps.
    let mut chars = text.chars().peekable();
    let mut sent = false;
    while chars.peek().is_some() {
        let mut cmd = Command::new("wtype");
        // Bound the size of each keymap and command line for long dictations.
        for c in chars.by_ref().take(128) {
            let key = format!("U{:04X}", c as u32);
            cmd.args(["-P", &key, "-p", &key]);
        }
        let output = match cmd.output() {
            Err(e) if sent => anyhow::bail!("wtype stopped after typing part of the transcript: {e}"),
            result => result.context("running wtype")?,
        };
        check_output("wtype", output)?;
        sent = true;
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
