//! Is a game on screen? Decides whether Guide opens the switcher on a tap
//! or only on a hold.

use crate::hypr::Hypr;

pub async fn on_screen(h: &mut Hypr) -> bool {
    let Ok(w) = h.json("activewindow").await else { return false };
    is_game(&w) || w["fullscreen"].as_i64() == Some(2)
}

/// Is this window (of `hyprctl -j`) a game's?
pub fn is_game(w: &serde_json::Value) -> bool {
    let class = w["class"].as_str().unwrap_or_default();
    let why = if w["contentType"].as_str() == Some("game") {
        "content type"
    } else if w["tearingHint"].as_bool() == Some(true) {
        "tearing"
    } else if class.starts_with("steam_app_") || class == "gamescope" || class.ends_with(".exe") {
        "class"
    } else if w["pid"].as_i64().is_some_and(|p| game_env(p as u32)) {
        "environment"
    } else {
        return false;
    };
    log::debug!("a game: {class} ({why})");
    true
}

/// Started by Steam, umu (lenta, Heroic…) or Wine.
fn game_env(pid: u32) -> bool {
    let Ok(env) = std::fs::read(format!("/proc/{pid}/environ")) else { return false };
    env.split(|b| *b == 0).any(|kv| {
        ["SteamGameId=", "SteamAppId=", "UMU_ID=", "WINEPREFIX=", "STEAM_COMPAT_DATA_PATH="]
            .iter()
            .any(|k| kv.starts_with(k.as_bytes()))
    })
}
