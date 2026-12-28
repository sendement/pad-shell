//! The game / PC profiles live in Hyprland as a Lua module (hypr/shell/profiles.lua),
//! written with the rest of our part of its config (src/parts.rs) on start and
//! loaded into the running session.

use crate::hypr::{Hypr, lua_str};
use std::path::PathBuf;

/// Write our part of Hyprland's config and load it into the session.
pub async fn install(h: &mut Hypr) {
    if let Err(e) = tokio::task::spawn_blocking(|| crate::parts::write(&crate::parts::hypr_dir())).await.unwrap_or_else(|e| Err(std::io::Error::other(e))) {
        log::warn!("{}: {e}", crate::parts::dir().display());
        return;
    }
    // Loaded by the config (from whichever of its files): Hyprland knows.
    if h.eval("if package.loaded[\"pad-shell\"] == nil then error(\"not loaded\") end").await.is_err() {
        log::warn!("Hyprland's config does not load pad-shell (add: pcall(require, \"pad-shell\")): profiles are lost on Hyprland restart");
    }
    let dir = crate::parts::dir();
    let run = format!("padshell = padshell or {{}}; padshell.dir = {}; dofile(padshell.dir .. \"/init.lua\")", lua_str(&dir.to_string_lossy()));
    match h.eval(&run).await {
        Ok(()) => {
            log::info!("profiles loaded, now: {}", current());
            // The chords were kept beside the profiles before.
            let _ = std::fs::remove_file(state_dir().join("keys.lua"));
            match tokio::task::spawn_blocking(crate::swipes::apply).await {
                Ok(Err(e)) => log::warn!("touchpad gestures: {e:#}"),
                Err(e) => log::warn!("touchpad gestures: {e}"),
                _ => {}
            }
            match tokio::task::spawn_blocking(crate::hotkeys::apply).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => log::warn!("hotkeys: {e:#}"),
                Err(e) => log::warn!("hotkeys: {e}"),
            }
            // Changed while the shell was not there to see it.
            if h.eval("if padshell.user_changed() then error(\"changed\") end").await.is_err() {
                let _ = h.request("reload").await;
            }
            tokio::task::spawn_blocking(crate::parts::tell_errors);
            crate::parts::follow();
            starting_profile(h).await;
            // Not in a PC profile that keeps it closed.
            let lua = "if padshell.any_game() or not padshell.pc_close_launcher then padshell.ensure_launcher(true) end";
            if let Err(e) = h.eval(lua).await {
                log::warn!("launcher: {e:#}");
            }
        }
        Err(e) => log::warn!("loading {}: {e:#}", dir.display()),
    }
}

/// The profile chosen for the session's start, once per Hyprland session
/// (the shell started again keeps what was switched meanwhile).
async fn starting_profile(h: &mut Hypr) {
    let Some(mark) = session_mark() else { return };
    if mark.exists() {
        return;
    }
    let _ = std::fs::write(&mark, "");
    let want = crate::config::Config::load().start_profile;
    let Some(p) = start_with(&want, crate::devices::pad()) else { return };
    log::info!("starting in the {p} profile ({want})");
    let lua = format!("padshell.profile = \"{p}\"; for _, m in ipairs(hl.get_monitors()) do padshell.set_profile(\"{p}\", m.name) end");
    if let Err(e) = h.eval(&lua).await {
        log::warn!("starting profile: {e:#}");
    }
}

/// What to start in; None: as it was.
fn start_with(want: &str, pad: bool) -> Option<&'static str> {
    match want {
        "game" => Some("game"),
        "pc" => Some("pc"),
        "auto" if !pad => Some("pc"),
        _ => None,
    }
}

fn session_mark() -> Option<PathBuf> {
    let run = std::env::var_os("XDG_RUNTIME_DIR")?;
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    Some(PathBuf::from(run).join(format!("pad-shell-profile-{sig}")))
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
    written(monitor).unwrap_or_else(current)
}

/// The same, only if it is written down for this very one.
pub fn written(monitor: &str) -> Option<String> {
    find(&std::fs::read_to_string(state_dir().join("profiles")).ok()?, monitor)
}

/// How long ago a profile was changed.
pub fn age() -> Option<std::time::Duration> {
    std::fs::metadata(state_dir().join("profiles")).ok()?.modified().ok()?.elapsed().ok()
}

fn find(all: &str, monitor: &str) -> Option<String> {
    all.lines().filter_map(|l| l.split_once('\t')).find(|(_, m)| *m == monitor).map(|(p, _)| p.to_owned())
}

/// The same of a monitor as `hyprctl monitors` tells of it.
pub fn of_monitor(m: &serde_json::Value) -> String {
    of(key_of(m))
}

/// What it is written down under.
pub fn key_of(m: &serde_json::Value) -> &str {
    let d = m["description"].as_str().map(str::trim).filter(|d| !d.is_empty());
    d.or(m["name"].as_str()).unwrap_or_default()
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
    fn the_start_profile() {
        assert_eq!(super::start_with("auto", false), Some("pc"));
        assert_eq!(super::start_with("auto", true), None);
        assert_eq!(super::start_with("last", false), None);
        assert_eq!(super::start_with("game", false), Some("game"));
        assert_eq!(super::start_with("pc", true), Some("pc"));
    }

    #[test]
    fn each_monitor_its_own() {
        let all = "game\tBOE 0x0C33\npc\tXiaomi Corporation Mi monitor 7094\n";
        assert_eq!(super::find(all, "BOE 0x0C33").as_deref(), Some("game"));
        assert_eq!(super::find(all, "Xiaomi Corporation Mi monitor 7094").as_deref(), Some("pc"));
        assert_eq!(super::find(all, "BOE"), None);
    }
}
