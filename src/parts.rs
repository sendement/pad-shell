//! The shell's part of Hyprland's config: ~/.config/hypr/pad-shell/, loaded by
//! hyprland.lua with `require("pad-shell")`. Under `shell/` are ours: those
//! shipped as they are and those written from the settings (config.toml stays
//! where the settings are). Under `user/` are the user's, read after ours: made
//! once, empty, and never written to again. The order and how theirs win:
//! hypr/init.lua.

use crate::hypr::lua_str;
use std::path::{Path, PathBuf};

/// Shipped as they are.
const OURS: [(&str, &str); 8] = [
    ("shell/base.lua", include_str!("../hypr/shell/base.lua")),
    ("shell/rules.lua", include_str!("../hypr/shell/rules.lua")),
    ("shell/profiles.lua", include_str!("../hypr/shell/profiles.lua")),
    ("shell/pack.lua", include_str!("../hypr/shell/pack.lua")),
    ("shell/canvas.lua", include_str!("../hypr/shell/canvas.lua")),
    ("shell/swipes.lua", include_str!("../hypr/shell/swipes.lua")),
    ("shell/hold.lua", include_str!("../hypr/shell/hold.lua")),
    // Last: Hyprland looks at this one and reads the rest when it changes.
    ("init.lua", include_str!("../hypr/init.lua")),
];
pub const USER: [(&str, &str); 6] = [
    ("env.lua", include_str!("../hypr/user/env.lua")),
    ("screens.lua", include_str!("../hypr/user/screens.lua")),
    ("input.lua", include_str!("../hypr/user/input.lua")),
    ("look.lua", include_str!("../hypr/user/look.lua")),
    ("keys.lua", include_str!("../hypr/user/keys.lua")),
    ("rules.lua", include_str!("../hypr/user/rules.lua")),
];
const DESKTOP: &str = include_str!("../packaging/hyprland.lua");
/// How the one file there was before began.
const OLD: &str = "-- pad-shell: game and PC profiles for Hyprland.";

pub fn hypr_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("hypr")
}

pub fn dir() -> PathBuf {
    hypr_dir().join("pad-shell")
}

pub fn user_dir() -> PathBuf {
    dir().join("user")
}

/// Is the whole desktop pad-shell's (hyprland.lua is ours), or does a config
/// of the user's own load it?
pub fn desktop() -> bool {
    !cfg!(test) && std::fs::read_to_string(hypr_dir().join("hyprland.lua")).is_ok_and(|t| whole(&t))
}

fn whole(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.split("--").next().unwrap_or_default().replace(' ', "");
        l.contains("padshell=") && l.contains("desktop=true")
    })
}

/// At once and whole, only if it is another: Hyprland may be reading.
fn put(path: &Path, text: &str) -> std::io::Result<bool> {
    if std::fs::read_to_string(path).is_ok_and(|t| t == text) {
        return Ok(false);
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Two of us may write: the shell and its settings' process.
    let new = path.with_extension(format!("lua.new{}", std::process::id()));
    std::fs::write(&new, text)?;
    std::fs::rename(&new, path)?;
    Ok(true)
}

/// The shipped ones, and the user's where they are not there yet.
pub fn write(to: &Path) -> std::io::Result<()> {
    for (name, text) in USER {
        let p = to.join("pad-shell/user").join(name);
        if !p.exists() {
            put(&p, text)?;
        }
    }
    for (name, text) in OURS {
        put(&to.join("pad-shell").join(name), text)?;
    }
    // `require` would find it before the folder.
    let old = to.join("pad-shell.lua");
    if std::fs::read_to_string(&old).is_ok_and(|t| t.starts_with(OLD)) {
        std::fs::remove_file(&old)?;
    }
    Ok(())
}

/// `pad-shell hypr-config [layout]`, for the installers: the folder, and with
/// a keyboard layout a new hyprland.lua (they keep a copy of the old).
pub fn command(layout: Option<&str>) -> anyhow::Result<()> {
    let to = hypr_dir();
    write(&to)?;
    if let Some(l) = layout {
        anyhow::ensure!(l.chars().all(|c| c.is_ascii_alphanumeric() || ",_-()".contains(c)), "not a layout: {l}");
        put(&to.join("hyprland.lua"), &DESKTOP.replace("@LAYOUT@", l))?;
    }
    Ok(())
}

/// Write one of the parts made from the settings.
pub fn save(part: &str, body: &str) -> bool {
    let path = dir().join("shell").join(format!("{part}.lua"));
    let theirs = if part == "gestures" { "input" } else { part };
    let text = format!("-- Written by pad-shell from its settings: changes here are lost.\n-- Yours go to ../user/{theirs}.lua, which is read later.\n\n{}\n", body.trim_end());
    put(&path, &text).unwrap_or_else(|e| {
        log::warn!("{}: {e}", path.display());
        false
    })
}

/// What Hyprland is to do for a part to be in force (`eval`).
pub fn load(part: &str) -> String {
    let path = dir().join("shell").join(format!("{part}.lua"));
    format!("if padshell and padshell.load then padshell.load(\"{part}\") else dofile({}) end", lua_str(&path.to_string_lossy()))
}

// ------------------------------------------------------- what the user's say

/// Told by init.lua: "error\t<file>\t<what>", "set\t<file>\t<option>".
fn told() -> String {
    if cfg!(test) {
        return String::new();
    }
    std::fs::read_to_string(crate::profile::state_dir().join("user-layer")).unwrap_or_default()
}

/// The file of user/ that sets this option ("general.gaps_out"), if one does.
pub fn set_by(option: &str) -> Option<String> {
    set_in(&told(), option)
}

fn set_in(told: &str, option: &str) -> Option<String> {
    told.lines().filter_map(|l| l.strip_prefix("set\t")?.split_once('\t')).find(|(_, o)| *o == option).map(|(f, _)| f.to_owned())
}

/// What is wrong with them: file, line if known, the words.
pub fn errors() -> Vec<(String, Option<u32>, String)> {
    errors_in(&told())
}

fn errors_in(told: &str) -> Vec<(String, Option<u32>, String)> {
    told.lines()
        .filter_map(|l| l.strip_prefix("error\t")?.split_once('\t'))
        .map(|(file, e)| {
            // "/home/…/user/look.lua:3: '}' expected near 'hl'"
            let after = e.find(&format!("{file}:")).map(|i| &e[i + file.len() + 1..]);
            let line = after.and_then(|a| a.split(':').next()?.parse().ok());
            let what = match (after, line) {
                (Some(a), Some(_)) => a.split_once(':').map_or(a, |x| x.1),
                _ => e,
            };
            (file.to_owned(), line, what.trim().to_owned())
        })
        .collect()
}

/// Tell of them, once for each lot.
pub fn tell_errors() {
    static LAST: std::sync::Mutex<Vec<(String, Option<u32>, String)>> = std::sync::Mutex::new(Vec::new());
    let now = errors();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == now {
        return;
    }
    if !now.is_empty() {
        let body: Vec<String> = now
            .iter()
            .map(|(f, n, what)| format!("{f}{}: {what}", n.map(|n| format!(", строка {n}")).unwrap_or_default()))
            .collect();
        log::warn!("hyprland config: {}", body.join("; "));
        let _ = std::process::Command::new("notify-send")
            .args(["-a", "pad-shell", "-i", "dialog-warning", "Ошибка в конфиге Hyprland", &body.join("\n")])
            .status();
    }
    *last = now;
}

/// Follow the user's files: saved, Hyprland reads its config again (it looks
/// only at those it was told to `require`).
pub fn follow() {
    let run = || {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // A file taken away counts too.
            let what = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM | libc::IN_DELETE;
            if let Err(e) = crate::bar::watch_for(what, [user_dir()].into_iter(), || tx.send(()).is_ok()) {
                log::warn!("watching {}: {e}", user_dir().display());
            }
        });
        while rx.recv().is_ok() {
            // An editor writes more than once.
            while rx.recv_timeout(std::time::Duration::from_millis(250)).is_ok() {}
            let lua = "if padshell.user_changed() then error(\"changed\") end";
            if crate::hypr::request_blocking(&format!("eval {lua}")).is_ok_and(|a| a.contains("changed")) {
                log::info!("hyprland config: the user's files changed, read again");
                let _ = crate::hypr::request_blocking("reload");
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("hypr-user".into()).spawn(run) {
        log::warn!("hyprland config: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_desktop() {
        assert!(whole(DESKTOP));
        assert!(!whole("-- padshell = { desktop = true }\npcall(require, \"pad-shell\")"));
    }

    #[test]
    fn files_of_the_user_stay() {
        let to = std::env::temp_dir().join(format!("pad-shell-parts-{}", std::process::id()));
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("pad-shell.lua"), format!("{OLD}\nx")).unwrap();
        write(&to).unwrap();
        assert!(!to.join("pad-shell.lua").exists() && to.join("pad-shell/init.lua").exists());
        let look = to.join("pad-shell/user/look.lua");
        std::fs::write(&look, "mine").unwrap();
        std::fs::write(to.join("pad-shell/shell/rules.lua"), "mine").unwrap();
        // Somebody's own of that name is not ours to take away.
        std::fs::write(to.join("pad-shell.lua"), "-- my own").unwrap();
        write(&to).unwrap();
        assert_eq!(std::fs::read_to_string(&look).unwrap(), "mine");
        assert_ne!(std::fs::read_to_string(to.join("pad-shell/shell/rules.lua")).unwrap(), "mine");
        assert!(to.join("pad-shell.lua").exists());
        std::fs::remove_dir_all(&to).unwrap();
    }

    #[test]
    fn what_theirs_say() {
        let t = "error\tuser/look.lua\t/home/a/.config/hypr/pad-shell/user/look.lua:3: '}' expected near 'hl'\nset\tlook.lua\tgeneral.gaps_out";
        assert_eq!(errors_in(t), [("user/look.lua".to_owned(), Some(3), "'}' expected near 'hl'".to_owned())]);
        assert_eq!((set_in(t, "general.gaps_out").as_deref(), set_in(t, "general.gaps_in")), (Some("look.lua"), None));
    }
}
