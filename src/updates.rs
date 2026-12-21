//! Updates (System → Updates): checked now and then with checkupdates (no
//! root, a database copy of its own), paru for the AUR and Flatpak; a note
//! when there are new ones; "Update" opens a terminal to do it, the person
//! there to give the password.

use crate::config::{self, Config};
use crate::lenta::Lang;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PAGE: &str = "updates";
const EVERY: u64 = 6 * 3600;

#[derive(Default, Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Found {
    pub when: u64,
    pub pacman: Vec<String>,
    pub aur: Vec<String>,
    pub flatpak: Vec<String>,
    /// What could not be checked last time.
    pub failed: Vec<String>,
    /// How many there were when a note was last given.
    pub noted: usize,
}

impl Found {
    pub fn count(&self) -> usize {
        self.pacman.len() + self.aur.len() + self.flatpak.len()
    }
}

fn file() -> std::path::PathBuf {
    crate::profile::state_dir().join("updates.json")
}

/// Asked for a check at once: by the page's button, or the update's end.
fn want() -> std::path::PathBuf {
    crate::profile::state_dir().join("updates-check")
}

pub fn load() -> Found {
    std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn has(bin: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|d| d.join(bin).is_file())
}

/// A tool's lines, or none when it failed. Some say "nothing" by a code.
fn lines(cmd: &str, args: &[&str], fine: &[i32]) -> Option<Vec<String>> {
    let o = Command::new(cmd).args(args).output().ok()?;
    let ok = o.status.success() || o.status.code().is_some_and(|c| fine.contains(&c));
    ok.then(|| String::from_utf8_lossy(&o.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect())
}

fn check(old: &Found) -> Found {
    let mut f = Found { when: now(), noted: old.noted, ..Default::default() };
    // checkupdates: 2 is "none".
    match lines("checkupdates", &["--nocolor"], &[2]) {
        Some(l) => f.pacman = l,
        None => (f.pacman, f.failed) = (old.pacman.clone(), vec!["pacman".into()]),
    }
    if has("paru") {
        // -Qua: 1 is "none" too.
        match lines("paru", &["-Qua"], &[1]) {
            Some(l) => f.aur = l.into_iter().filter(|l| l.contains(" -> ")).collect(),
            None => (f.aur, f.failed) = (old.aur.clone(), [f.failed, vec!["AUR".into()]].concat()),
        }
    }
    if has("flatpak") {
        match lines("flatpak", &["remote-ls", "--updates", "--columns=application"], &[]) {
            Some(l) => f.flatpak = l,
            None => (f.flatpak, f.failed) = (old.flatpak.clone(), [f.failed, vec!["Flatpak".into()]].concat()),
        }
    }
    f
}

fn note(n: usize) {
    let body = format!("Доступно обновлений: {n}. Настройки → Система → Обновления");
    Command::new("notify-send").args(["-a", "pad-shell", "-i", "system-software-update", "Обновления", &body]).status().ok();
}

/// The checks, in the shell: a while after the start, then every few hours
/// or when asked.
pub fn spawn() {
    std::thread::Builder::new()
        .name("updates".into())
        .spawn(|| {
            // By itself not at once: the session is starting. Asked, at once.
            let start = std::time::Instant::now();
            loop {
                let cfg = Config::load();
                let old = load();
                let asked = std::fs::remove_file(want()).is_ok();
                let due = start.elapsed() >= Duration::from_secs(90) && cfg.updates_check && now().saturating_sub(old.when) >= EVERY;
                if asked || due {
                    let mut f = check(&old);
                    let n = f.count();
                    if n == 0 {
                        f.noted = 0;
                    } else if cfg.updates_note && n > f.noted {
                        note(n);
                        f.noted = n;
                    }
                    log::info!("updates: {n} ({} pacman, {} AUR, {} Flatpak){}", f.pacman.len(), f.aur.len(), f.flatpak.len(),
                               if f.failed.is_empty() { String::new() } else { format!(", not checked: {}", f.failed.join(", ")) });
                    if let Ok(t) = serde_json::to_string(&f) {
                        std::fs::write(file(), t).ok();
                    }
                }
                std::thread::sleep(Duration::from_secs(3));
            }
        })
        .ok();
}

/// Quoted for sh.
fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A terminal with this command in it.
pub fn in_terminal(term: &str, cmd: &str) -> String {
    let q = sq(cmd);
    let bin = term.split_whitespace().next().unwrap_or(term);
    let how = match bin.rsplit('/').next().unwrap_or(bin) {
        "kitty" | "foot" | "xdg-terminal-exec" => "",
        "wezterm" => "start --",
        "ptyxis" | "gnome-terminal" | "kgx" => "--",
        "xfce4-terminal" => "-x",
        _ => "-e",
    };
    [term, how, "sh -c", &q].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

/// What "Update" runs: the system (paru for the AUR too), Flatpak, then a
/// check again.
fn update_cmd() -> String {
    let sys = if has("paru") { "paru -Syu" } else { "sudo pacman -Syu" };
    let flat = if has("flatpak") { "; flatpak update" } else { "" };
    format!("{sys}{flat}; touch {}; printf '\\nГотово. Enter — закрыть окно'; read _", sq(&want().to_string_lossy()))
}

fn ago(l: &Lang, when: u64) -> String {
    if when == 0 {
        return l.t("not yet", "ещё не было").into();
    }
    let m = now().saturating_sub(when) / 60;
    match m {
        0 => l.t("just now", "только что").into(),
        1..=59 => format!("{m} {}", l.t("min ago", "мин назад")),
        _ => format!("{} {}", m / 60, l.t("h ago", "ч назад")),
    }
}

pub fn nav_value(l: &Lang) -> String {
    match load().count() {
        0 => String::new(),
        n => format!("{n} {}", l.t("new", "новых")),
    }
}

pub fn page(l: &Lang) -> Value {
    let (cfg, f) = (Config::load(), load());
    let checking = want().exists();
    let mut items = vec![
        json!({ "type": "info", "label": l.t("Checked", "Проверено"), "value": if checking { l.t("checking…", "проверяю…").to_owned() } else { ago(l, f.when) } }),
        json!({ "type": "info", "label": l.t("Found", "Найдено"), "value": f.count().to_string() }),
    ];
    if !f.failed.is_empty() {
        items.push(json!({ "type": "text", "text": format!("{} {}", l.t("Not checked (no network?):", "Не удалось проверить (нет сети?):"), f.failed.join(", ")) }));
    }
    items.push(json!({ "type": "button", "id": "check", "label": l.t("Check now", "Проверить сейчас"), "text": l.t("Check", "Проверить") }));
    if f.count() > 0 {
        items.push(json!({ "type": "button", "id": "update", "label": l.t("Update all", "Обновить всё"), "text": l.t("Update", "Обновить"),
                           "hint": l.t("In a terminal: the password is asked there", "В терминале: пароль спросят там") }));
    }
    for (name, list) in [("Pacman", &f.pacman), ("AUR", &f.aur), ("Flatpak", &f.flatpak)] {
        if !list.is_empty() {
            items.push(json!({ "type": "header", "text": format!("{name} · {}", list.len()) }));
            items.push(json!({ "type": "text", "text": list.join("\n") }));
        }
    }
    items.extend([
        json!({ "type": "header", "text": l.t("Settings", "Настройки") }),
        json!({ "type": "toggle", "id": "updates_check", "label": l.t("Check by itself", "Проверять самостоятельно"), "value": cfg.updates_check,
                "hint": l.t("Every 6 hours, without the password; nothing is installed", "Раз в 6 часов, без пароля; ничего не устанавливается") }),
        json!({ "type": "toggle", "id": "updates_note", "label": l.t("A notification about new ones", "Уведомлять о новых"), "value": cfg.updates_note }),
    ]);
    json!({ "title": l.t("Updates", "Обновления"), "items": items })
}

pub fn set(id: &str, v: &Value) -> Value {
    if !matches!(id, "updates_check" | "updates_note") {
        return json!({});
    }
    match config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))) {
        Ok(()) => json!({}),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

pub fn press(id: &str) -> Value {
    let r = match id {
        "check" => std::fs::write(want(), b"").map(|_| json!({ "toast": "Проверяю, это займёт до минуты" })).map_err(anyhow::Error::from),
        "update" => match crate::hotkeys::command(&Config::load(), "terminal") {
            Some(t) => crate::hotkeys::run(&in_terminal(&t, &update_cmd())).map(|_| json!({})),
            None => Err(anyhow::anyhow!("Терминал не найден")),
        },
        _ => Ok(json!({})),
    };
    r.unwrap_or_else(|e| json!({ "error": format!("{e:#}") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_with_a_command() {
        assert_eq!(in_terminal("alacritty", "paru -Syu"), "alacritty -e sh -c 'paru -Syu'");
        assert_eq!(in_terminal("kitty", "a; b"), "kitty sh -c 'a; b'");
        assert_eq!(in_terminal("wezterm", "x"), "wezterm start -- sh -c 'x'");
        let f = Found { pacman: vec!["a 1 -> 2".into()], flatpak: vec!["org.x".into()], ..Default::default() };
        assert_eq!(f.count(), 2);
    }
}
