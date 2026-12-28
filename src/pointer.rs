//! The pointer's look (Look → Theme → Pointer): a cursor theme of those
//! installed and its size, for Hyprland (`setcursor`), for programs it
//! starts from now on (XCURSOR_* and HYPRCURSOR_SIZE) and for GTK ones
//! (gsettings). Unset (an empty theme, size 0): hyprland.lua's.

use crate::config::Config;
use std::path::PathBuf;
use std::sync::Mutex;

/// Installed cursor themes: (its folder's name, the name it gives itself).
pub fn themes() -> Vec<(String, String)> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let mut roots = vec![home.join(".icons"), data.join("icons")];
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    roots.extend(dirs.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("icons")));
    roots.push("/usr/share/icons".into());
    let mut all: Vec<(String, String)> = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().into_owned();
            if id == "default" || !e.path().join("cursors").is_dir() || all.iter().any(|t| t.0 == id) {
                continue;
            }
            let name = std::fs::read_to_string(e.path().join("index.theme")).ok().and_then(|t| name_of(&t)).unwrap_or_else(|| id.clone());
            all.push((id, name));
        }
    }
    all.sort_by_key(|t| t.1.to_lowercase());
    all
}

/// `Name=` of an index.theme's [Icon Theme].
fn name_of(text: &str) -> Option<String> {
    let mut ours = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            ours = line == "[Icon Theme]";
        } else if ours && let Some(n) = line.strip_prefix("Name=") {
            return Some(n.trim().to_owned()).filter(|n| !n.is_empty());
        }
    }
    None
}

/// The theme and size set, or none while both are as hyprland.lua has them.
pub fn wanted(cfg: &Config) -> Option<(String, i64)> {
    let size = if cfg.cursor_size > 0 { cfg.cursor_size.clamp(16, 96) } else { 0 };
    (!cfg.cursor_theme.is_empty() || size > 0).then(|| (cfg.cursor_theme.clone(), size))
}

static DONE: Mutex<Option<(String, i64)>> = Mutex::new(None);

/// Give it to Hyprland and the rest, once for each change.
pub fn apply(cfg: &Config) {
    let Some((theme, size)) = wanted(cfg) else { return };
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if done.as_ref() == Some(&(theme.clone(), size)) {
        return;
    }
    let asked = (theme.clone(), size);
    let gs = |key: &str, v: &str| std::process::Command::new("gsettings").args(["set", "org.gnome.desktop.interface", key, v]).status().map(|s| s.success()).unwrap_or(false);
    let theme = if theme.is_empty() { gsettings("cursor-theme").unwrap_or_else(|| "Adwaita".into()) } else { theme };
    let size = if size > 0 { size } else { gsettings("cursor-size").and_then(|s| s.parse().ok()).unwrap_or(24) };
    crate::parts::save(
        "env",
        &format!(
            "hl.env(\"XCURSOR_THEME\", {t})\nhl.env(\"HYPRCURSOR_THEME\", {t})\nhl.env(\"XCURSOR_SIZE\", \"{size}\")\nhl.env(\"HYPRCURSOR_SIZE\", \"{size}\")",
            t = crate::hypr::lua_str(&theme)
        ),
    );
    // Hyprland may not be up yet at the shell's start: tried again next time.
    match crate::hypr::request_blocking(&format!("setcursor {theme} {size}")) {
        Ok(r) if r.trim() == "ok" => *done = Some(asked),
        Ok(r) => return log::warn!("pointer: {}", r.trim()),
        Err(e) => return log::warn!("pointer: {e:#}"),
    }
    drop(done);
    crate::hypr::request_blocking(&format!("eval {}", crate::parts::load("env"))).ok();
    let gtk = gs("cursor-theme", &theme) && gs("cursor-size", &size.to_string());
    log::info!("pointer: {theme}, {size}{}", if gtk { "" } else { " (gsettings failed)" });
}

fn gsettings(key: &str) -> Option<String> {
    let o = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.interface", key]).output().ok()?;
    let v = String::from_utf8_lossy(&o.stdout).trim().trim_matches('\'').to_owned();
    (o.status.success() && !v.is_empty()).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_name() {
        assert_eq!(name_of("[Icon Theme]\nName=Breeze Light\nInherits=x").as_deref(), Some("Breeze Light"));
        assert_eq!(name_of("[Other]\nName=No\n[Icon Theme]\nComment=c"), None);
        let mut cfg = Config::default();
        assert_eq!(wanted(&cfg), None);
        cfg.cursor_size = 200;
        assert_eq!(wanted(&cfg), Some((String::new(), 96)));
    }
}
