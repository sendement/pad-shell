//! The game / PC profiles live in Hyprland as a Lua module (hypr/pad-shell.lua),
//! shipped inside the binary: written to the Hyprland config folder on start
//! and loaded into the running session.

use crate::hypr::{Hypr, lua_str};
use std::path::PathBuf;

const MODULE: &str = include_str!("../hypr/pad-shell.lua");

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
}

/// Write the module if it changed and load it into Hyprland.
pub async fn install(h: &mut Hypr) {
    let dir = config_dir().join("hypr");
    let path = dir.join("pad-shell.lua");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(MODULE)
        && let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, MODULE))
    {
        log::warn!("{}: {e}", path.display());
        return;
    }
    let conf = std::fs::read_to_string(dir.join("hyprland.lua")).unwrap_or_default();
    if !conf.contains("\"pad-shell\"") {
        log::warn!("hyprland.lua does not load pad-shell (add: pcall(require, \"pad-shell\")): profiles are lost on Hyprland restart");
    }
    match h.eval(&format!("dofile({})", lua_str(&path.to_string_lossy()))).await {
        Ok(()) => {
            log::info!("profiles loaded, now: {}", current());
            // Super alone: the apps menu (the shell keeps it to the PC profile).
            let me = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "pad-shell".into());
            let bind = format!(
                "if PS_START_BIND then pcall(function() PS_START_BIND:remove() end) end; \
                 PS_START_BIND = hl.bind(\"SUPER + SUPER_L\", hl.dsp.exec_cmd({}), {{ release = true }})",
                lua_str(&format!("{} do start", me.trim_end_matches(" (deleted)")))
            );
            if let Err(e) = h.eval(&bind).await {
                log::warn!("Super for the apps menu: {e:#}");
            }
            // Not in a PC profile that keeps it closed.
            let lua = "if padshell.any_game() or not padshell.pc_close_launcher then padshell.ensure_launcher(true) end";
            if let Err(e) = h.eval(lua).await {
                log::warn!("launcher: {e:#}");
            }
        }
        Err(e) => log::warn!("loading {}: {e:#}", path.display()),
    }
}

/// Where the module saves it.
pub fn state_dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    state.join("pad-shell")
}

/// The profile of the monitor with this description (or name, if it has
/// none): "game" or "pc".
pub fn of(monitor: &str) -> String {
    std::fs::read_to_string(state_dir().join("profiles")).ok().and_then(|t| find(&t, monitor)).unwrap_or_else(current)
}

fn find(all: &str, monitor: &str) -> Option<String> {
    all.lines().filter_map(|l| l.split_once('\t')).find(|(_, m)| *m == monitor).map(|(p, _)| p.to_owned())
}

/// The same of a monitor as `hyprctl monitors` tells of it.
pub fn of_monitor(m: &serde_json::Value) -> String {
    let d = m["description"].as_str().map(str::trim).filter(|d| !d.is_empty());
    of(d.or(m["name"].as_str()).unwrap_or_default())
}

/// The profile of the monitor in focus, as the module saved it.
pub fn current() -> String {
    std::fs::read_to_string(state_dir().join("profile"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "game".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_monitor_its_own() {
        let all = "game\tBOE 0x0C33\npc\tXiaomi Corporation Mi monitor 7094\n";
        assert_eq!(super::find(all, "BOE 0x0C33").as_deref(), Some("game"));
        assert_eq!(super::find(all, "Xiaomi Corporation Mi monitor 7094").as_deref(), Some("pc"));
        assert_eq!(super::find(all, "BOE"), None);
    }
}
