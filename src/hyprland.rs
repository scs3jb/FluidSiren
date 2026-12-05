//! Persistent Hyprland portal binding. Only FluidSiren's fragment is replaced
//! on rebind; the compositor config gets a single include when needed.

use crate::{
    config::Config,
    hotkey::{HotkeyBackend, Shortcut},
};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

const ID: &str = "dev.altic.FluidSiren:toggle_dictation";
const LUA_FRAGMENT: &str = ".fluidsiren-hotkey.lua";
const CONF_FRAGMENT: &str = ".fluidsiren-hotkey.conf";
// Also used by the chezmoi-managed Hyprland config. Missing file is normal
// before FluidSiren is installed; propagate errors if the fragment exists.
const LUA_INCLUDE: &str = r#"do
    local path = (os.getenv("XDG_CONFIG_HOME") or (os.getenv("HOME") .. "/.config")) .. "/hypr/.fluidsiren-hotkey.lua"
    local file = io.open(path, "r")
    if file then
        file:close()
        dofile(path)
    end
end"#;
const CONF_INCLUDE: &str = "source = ./.fluidsiren-hotkey.conf";

#[derive(Debug, PartialEq, Eq)]
pub enum Binding {
    Managed,
    Manual,
    Skipped,
}

#[derive(Deserialize)]
struct ActiveBind {
    key: String,
    modmask: u32,
    #[serde(default)]
    submap: String,
    dispatcher: String,
    arg: String,
    description: String,
}

impl ActiveBind {
    fn fluid_siren(&self) -> bool {
        (self.dispatcher == "global" && self.arg == ID)
            || (self.dispatcher == "HL.Dispatcher(global)" && self.description == ID)
    }
}

fn config_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".config")))
        .context("could not locate the Hyprland configuration directory")?;
    Ok(base.join("hypr"))
}

pub fn uses_portal(cfg: &Config) -> bool {
    cfg.hotkey_backend.parse::<HotkeyBackend>().ok() != Some(HotkeyBackend::Evdev)
}

/// Install/setup command. Also works outside a running Hyprland session, e.g.
/// when installing from Plasma on a machine configured for both desktops.
pub fn ensure_configured() -> Result<Binding> {
    let dir = config_dir()?;
    if !crate::is_hyprland()
        && !dir.join("hyprland.lua").is_file()
        && !dir.join("hyprland.conf").is_file()
    {
        return Ok(Binding::Skipped);
    }
    let cfg = Config::load()?;
    if !uses_portal(&cfg) {
        return Ok(Binding::Skipped);
    }
    let sc = Shortcut::parse(&cfg.hotkey_key).context("invalid configured FluidSiren hotkey")?;
    ensure(&dir, &sc, false)
}

pub fn rebind(sc: &Shortcut) -> Result<Binding> {
    ensure(&config_dir()?, sc, true)
}

fn hyprctl(args: &[&str]) -> Result<String> {
    let out = Command::new("hyprctl")
        .args(args)
        .output()
        .context("running hyprctl")?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        bail!(
            "hyprctl {} failed: {} {}",
            args.join(" "),
            text.trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(text.into_owned())
}

fn binds() -> Result<Vec<ActiveBind>> {
    serde_json::from_str(&hyprctl(&["-j", "binds"])?).context("reading Hyprland's active bindings")
}

fn ensure(dir: &Path, sc: &Shortcut, replace: bool) -> Result<Binding> {
    let live = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some();
    // Respect an explicit --config path rather than silently changing an
    // unrelated standard config. Hyprland exposes the active PID via IPC.
    let root = if live { explicit_config()? } else { None };
    let active = if live { binds()? } else { Vec::new() };
    let (binding, changed) = configure(dir, root.as_deref(), sc, replace, &active)?;
    if live && binding == Binding::Managed {
        if changed || !active.iter().any(ActiveBind::fluid_siren) {
            let reply = hyprctl(&["reload", "config-only"])?;
            if reply.trim() != "ok" {
                bail!("Hyprland did not accept the reload: {}", reply.trim());
            }
        }
        if !binds()?.iter().any(ActiveBind::fluid_siren) {
            bail!("binding written, but Hyprland did not load it; check `hyprctl configerrors`");
        }
    }
    Ok(binding)
}

fn explicit_config() -> Result<Option<PathBuf>> {
    #[derive(Deserialize)]
    struct Instance {
        instance: String,
        pid: u32,
    }
    let current = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")?;
    let instances: Vec<Instance> = serde_json::from_str(&hyprctl(&["-j", "instances"])?)?;
    let instance = instances
        .iter()
        .find(|i| i.instance == current)
        .context("finding the active Hyprland instance")?;
    let proc = PathBuf::from(format!("/proc/{}", instance.pid));
    let cmdline = fs::read(proc.join("cmdline"))?;
    let mut args = cmdline.split(|b| *b == 0).skip(1);
    while let Some(arg) = args.next() {
        if let Some(path) = arg.strip_prefix(b"--config=").or_else(|| {
            (arg == b"--config" || arg == b"-c")
                .then(|| args.next())
                .flatten()
        }) {
            use std::os::unix::ffi::OsStrExt;
            let path = Path::new(std::ffi::OsStr::from_bytes(path));
            return Ok(Some(if path.is_absolute() {
                path.to_owned()
            } else {
                fs::read_link(proc.join("cwd"))?.join(path)
            }));
        }
    }
    Ok(None)
}

fn configure(
    dir: &Path,
    root: Option<&Path>,
    sc: &Shortcut,
    replace: bool,
    active: &[ActiveBind],
) -> Result<(Binding, bool)> {
    let default = if dir.join("hyprland.lua").is_file() {
        dir.join("hyprland.lua")
    } else {
        dir.join("hyprland.conf")
    };
    let root = root.unwrap_or(&default);
    let lua = root.extension().is_some_and(|ext| ext == "lua");
    let (fragment, include) = if lua {
        (LUA_FRAGMENT, LUA_INCLUDE)
    } else {
        (CONF_FRAGMENT, CONF_INCLUDE)
    };
    let fragment_path = if lua {
        dir.join(fragment)
    } else {
        root.with_file_name(fragment)
    };
    let body = fs::read_to_string(root).with_context(|| format!("reading {}", root.display()))?;
    let included = body
        .lines()
        .any(|line| !is_comment(line) && line.contains(fragment));
    if has_manual_bind(&body)
        || (root.parent() == Some(dir) && manual_in_dir(dir, root)?)
        || (!(included && fragment_path.is_file()) && active.iter().any(ActiveBind::fluid_siren))
    {
        return Ok((Binding::Manual, false));
    }
    let previous = match fs::read_to_string(&fragment_path) {
        Ok(text)
            if text.starts_with("-- Managed by FluidSiren\n")
                || text.starts_with("# Managed by FluidSiren\n") =>
        {
            Some(text)
        }
        Ok(_) => return Ok((Binding::Manual, false)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if !replace && included && previous.is_some() {
        return Ok((Binding::Managed, false));
    }
    let key = keysym(&sc.key).with_context(|| format!("unsupported Hyprland key: {}", sc.key))?;
    let mut mods = Vec::new();
    let mut mask = 0;
    for (present, name, bit) in [
        (sc.ctrl, "CTRL", 4),
        (sc.alt, "ALT", 8),
        (sc.shift, "SHIFT", 1),
        (sc.meta, "SUPER", 64),
    ] {
        if present {
            mods.push(name);
            mask |= bit;
        }
    }
    if active.iter().any(|b| {
        b.key.eq_ignore_ascii_case(&key)
            && b.modmask == mask
            && matches!(b.submap.as_str(), "" | "reset")
            && !b.fluid_siren()
    }) {
        bail!(
            "{} is already bound in Hyprland; choose a different key",
            sc.display()
        );
    }
    let text = if lua {
        mods.push(&key);
        format!("-- Managed by FluidSiren\nhl.bind(\"{}\", hl.dsp.global(\"{ID}\"), {{ desc = \"{ID}\" }})\n", mods.join(" + "))
    } else {
        format!(
            "# Managed by FluidSiren\nbind = {}, {key}, global, {ID}\n",
            mods.join(" ")
        )
    };
    let changed = previous.as_deref() != Some(text.as_str());
    if changed {
        atomic_write(&fragment_path, &text)?;
    }
    if !included {
        // Preserve a symlink to the user's config (e.g. a dotfile manager).
        atomic_write(
            &root.canonicalize()?,
            &format!("{}\n\n{include}\n", body.trim_end()),
        )?;
    }
    Ok((Binding::Managed, changed || !included))
}

fn is_comment(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("--") || line.starts_with('#')
}

fn has_manual_bind(text: &str) -> bool {
    let code: String = text
        .lines()
        .filter(|line| !is_comment(line))
        .collect::<Vec<_>>()
        .join("\n");
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains(&format!("hl.dsp.global(\"{ID}\""))
        || compact.contains(&format!("hl.dsp.global('{ID}'"))
        || code
            .lines()
            .filter_map(|line| line.split_once('='))
            .any(|(name, args)| {
                name.trim().starts_with("bind")
                    && args
                        .split('#')
                        .next()
                        .unwrap_or_default()
                        .split(',')
                        .skip(2)
                        .take(2)
                        .map(str::trim)
                        .eq(["global", ID])
            })
}

fn manual_in_dir(dir: &Path, root: &Path) -> Result<bool> {
    // Check conventional split configs too. Don't follow directory symlinks
    // or scan hidden paths (including our generated fragments).
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path == root || entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.file_type()?.is_dir() {
            if manual_in_dir(&path, root)? {
                return Ok(true);
            }
        } else if path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext == root.extension().unwrap_or_default())
            && has_manual_bind(&fs::read_to_string(path)?)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn keysym(key: &str) -> Option<String> {
    let name = match key {
        "SPACE" => "space",
        "TAB" => "Tab",
        "RETURN" | "ENTER" => "Return",
        "ESCAPE" | "ESC" => "Escape",
        "BACKSPACE" => "BackSpace",
        "DELETE" => "Delete",
        "INSERT" => "Insert",
        "HOME" => "Home",
        "END" => "End",
        "PAGEUP" => "Page_Up",
        "PAGEDOWN" => "Page_Down",
        "UP" => "Up",
        "DOWN" => "Down",
        "LEFT" => "Left",
        "RIGHT" => "Right",
        "PAUSE" => "Pause",
        "GRAVE" | "`" | "~" => "grave",
        "-" | "_" => "minus",
        "=" => "equal",
        "," | "<" => "comma",
        "." | ">" => "period",
        "/" | "?" => "slash",
        ";" | ":" => "semicolon",
        "'" | "\"" => "apostrophe",
        "[" | "{" => "bracketleft",
        "]" | "}" => "bracketright",
        "\\" | "|" => "backslash",
        key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => key,
        key if key
            .strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=35).contains(&n)) =>
        {
            key
        }
        _ => return None,
    };
    Some(name.to_owned())
}

fn atomic_write(path: &Path, text: &str) -> Result<()> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().context("config has no parent directory")?)?;
    if let Ok(metadata) = fs::metadata(path) {
        tmp.as_file().set_permissions(metadata.permissions())?;
    }
    tmp.write_all(text.as_bytes())?;
    tmp.persist(path)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(key: &str) -> Shortcut {
        Shortcut::parse(key).unwrap()
    }

    #[test]
    fn install_twice_and_rebind_update_only_the_owned_fragment() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let root = dir.join("hyprland.lua");
        fs::write(&root, "-- user config\n").unwrap();
        assert_eq!(
            configure(dir, None, &shortcut("F12"), false, &[]).unwrap(),
            (Binding::Managed, true)
        );
        let installed_root = fs::read_to_string(&root).unwrap();
        assert_eq!(installed_root.matches(LUA_FRAGMENT).count(), 1);
        assert_eq!(
            configure(dir, None, &shortcut("F12"), false, &[]).unwrap(),
            (Binding::Managed, false)
        );
        assert_eq!(
            configure(dir, None, &shortcut("Ctrl+Shift+D"), true, &[]).unwrap(),
            (Binding::Managed, true)
        );
        let fragment = fs::read_to_string(dir.join(LUA_FRAGMENT)).unwrap();
        assert!(fragment.contains("CTRL + SHIFT + D"));
        assert!(!fragment.contains("F12"));
        assert_eq!(fs::read_to_string(root).unwrap(), installed_root);
    }

    #[test]
    fn existing_manual_bindings_are_not_duplicated() {
        for (name, content) in [
            (
                "hyprland.lua",
                format!("hl.bind('F9',\n    hl.dsp.global(\n      '{ID}'))"),
            ),
            (
                "hyprland.conf",
                format!("bind = , F9, global, {ID} # existing"),
            ),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let root = dir.join(name);
            fs::write(&root, &content).unwrap();
            for replace in [false, true] {
                assert_eq!(
                    configure(dir, None, &shortcut("F12"), replace, &[]).unwrap(),
                    (Binding::Manual, false)
                );
            }
            assert_eq!(fs::read_to_string(root).unwrap(), content);
            assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        }
    }

    #[test]
    fn legacy_install_and_active_collision() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let root = dir.join("hyprland.conf");
        fs::write(&root, "# user config\n").unwrap();
        let active = [ActiveBind {
            key: "F12".into(),
            modmask: 0,
            submap: String::new(),
            dispatcher: "exec".into(),
            arg: "other-app".into(),
            description: String::new(),
        }];
        assert!(configure(dir, None, &shortcut("F12"), false, &active).is_err());
        assert!(!dir.join(CONF_FRAGMENT).exists());
        configure(dir, None, &shortcut("Meta+F12"), false, &active).unwrap();
        assert!(fs::read_to_string(root).unwrap().contains(CONF_INCLUDE));
        assert!(fs::read_to_string(dir.join(CONF_FRAGMENT))
            .unwrap()
            .contains(&format!("bind = SUPER, F12, global, {ID}")));
    }
}
