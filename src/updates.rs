//! Updates (System → Updates): checked now and then with checkupdates (no
//! root, a database copy of its own), paru for the AUR and Flatpak; a note
//! when there are new ones. "Update" does it here (src/updating.rs), its
//! progress, its questions and its log on the page; or in a terminal.

use crate::config::{self, Config};
use crate::lenta::Lang;
use crate::updating::{self, Is, Now, Run};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PAGE: &str = "updates";
/// All that was said in the terminal.
pub const LOG: &str = "updates_log";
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

/// A check at once.
pub fn check_again() {
    std::fs::write(want(), b"").ok();
}

/// The log is unfolded on the page.
fn unfolded() -> std::path::PathBuf {
    crate::profile::state_dir().join("updates-log-open")
}

pub fn load() -> Found {
    std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn has(bin: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|d| d.join(bin).is_file())
}

/// Is this a system whose updates we know how to do (pacman's)? Others (NixOS)
/// have their own way, and the page is not shown there.
pub fn here() -> bool {
    has("pacman")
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
    if !here() {
        return;
    }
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

/// What is being done, in words, and how far.
fn doing(l: &Lang, n: &Now) -> String {
    let what = match n.what.as_str() {
        "password" => l.t("Waiting for the password", "Жду пароль"),
        "sync" => l.t("Reading the lists of packages", "Читаю списки пакетов"),
        "resolve" => l.t("Working out what goes with what", "Проверяю зависимости"),
        "download" => l.t("Downloading", "Скачиваю"),
        "check" => l.t("Checking the packages", "Проверяю пакеты"),
        "install" => l.t("Installing", "Устанавливаю"),
        "remove" => l.t("Removing", "Удаляю"),
        "hooks" => l.t("Setting up", "Настраиваю систему"),
        "build" => l.t("Building", "Собираю"),
        _ => l.t("Starting", "Начинаю"),
    };
    let mut t = what.to_owned();
    if !n.name.is_empty() && n.what != "hooks" {
        t += &format!(" {}", n.name);
    }
    if n.n > 1 {
        t += &format!(" · {} {} {}", n.i.max(1), l.t("of", "из"), n.n);
    }
    t
}

/// The update that runs, or how the last one went.
fn run_items(l: &Lang, r: &Run) -> Vec<Value> {
    let running = r.running();
    let mut items = Vec::new();
    let failed = r.failed();
    if running {
        items.push(json!({ "type": "progress", "id": "part", "value": r.part(),
                           "label": format!("{} %", (r.part() * 100.0).floor()),
                           "hint": if r.stopped { l.t("Stopping…", "Останавливаю…").to_owned() } else { doing(l, &r.now) } }));
    } else {
        let words = match () {
            _ if r.stopped => l.t("Stopped", "Остановлено"),
            _ if !r.ended => l.t("Broken off: the updater is gone", "Прервано: программа обновления пропала"),
            _ if failed => l.t("Not all was updated", "Обновилось не всё"),
            _ => l.t("All is up to date", "Всё обновлено"),
        };
        items.push(json!({ "type": "info", "label": l.t("The update", "Обновление"), "value": words }));
        items.push(json!({ "type": "info", "label": l.t("Packages installed", "Установлено пакетов"), "value": r.done.len().to_string() }));
    }
    if let Some(q) = r.question.as_ref().filter(|_| running) {
        items.push(json!({ "type": "header", "text": l.t("It asks", "Нужен ответ") }));
        items.push(json!({ "type": "text", "text": q.text }));
        if q.yes_no {
            items.push(json!({ "type": "button", "id": format!("yes:{}", q.id), "label": l.t("Yes", "Да"), "text": l.t("Yes", "Да"), "danger": q.default == "n" }));
            items.push(json!({ "type": "button", "id": format!("no:{}", q.id), "label": l.t("No", "Нет"), "text": l.t("No", "Нет") }));
        } else {
            items.push(json!({ "type": "input", "id": format!("say:{}", q.id), "label": l.t("Answer", "Ответ"), "value": q.default }));
            items.push(json!({ "type": "button", "id": format!("as:{}", q.id), "label": l.t("As suggested", "Как предложено"), "text": if q.default.is_empty() { "Enter" } else { q.default.as_str() } }));
        }
    }
    for e in &r.errors {
        items.push(json!({ "type": "text", "text": format!("✗ {e}") }));
    }
    if !r.silent.is_empty() {
        items.push(json!({ "type": "text", "text": format!("{} {}", l.t("Did not answer, so not known if there is a newer one (this stops nothing):", "Не ответили, есть ли версия новее (обновлению это не мешает):"), r.silent.join(", ")) }));
    }
    if !running && r.reboot {
        items.push(json!({ "type": "link", "page": crate::off::PAGE, "label": l.t("Restart the computer", "Перезагрузить компьютер"),
                           "hint": l.t("The kernel or the like is new: it works after a restart", "Обновилось ядро или другая основа системы: новое заработает после перезагрузки") }));
    }
    if !r.pacnew.is_empty() {
        items.push(json!({ "type": "text", "text": format!("{}\n{}", l.t("Settings files came anew, yours are left as they were:", "Пришли новые версии файлов настроек, твои оставлены как были:"), r.pacnew.join("\n")) }));
    }
    if r.steps.len() > 1 {
        for s in &r.steps {
            let name = match s.id.as_str() {
                "system" => l.t("System", "Система"),
                "aur" => "AUR",
                _ => "Flatpak",
            };
            let how = match s.is {
                Is::Wait if running => l.t("waits", "в очереди").to_owned(),
                Is::Wait => l.t("not begun", "не начато").to_owned(),
                Is::Run => format!("{} %", (s.part * 100.0).floor()),
                Is::Done => l.t("✓ done", "✓ готово").to_owned(),
                Is::Failed if r.stopped => l.t("stopped", "остановлено").to_owned(),
                Is::Failed => l.t("✗ failed", "✗ не вышло").to_owned(),
            };
            items.push(json!({ "type": "info", "label": name, "value": how }));
        }
    }
    // A question may be about what is said just above it.
    let open = unfolded().exists() || (running && r.question.is_some());
    items.push(json!({ "type": "toggle", "id": "log", "label": l.t("The terminal", "Терминал"), "value": open }));
    if open {
        let tail = &r.tail[r.tail.len().saturating_sub(18)..];
        items.push(json!({ "type": "log", "id": "tail", "value": tail.join("\n") }));
        items.push(json!({ "type": "text", "instead": true, "text": tail.join("\n") }));
        items.push(json!({ "type": "link", "page": LOG, "label": l.t("The whole log", "Весь журнал") }));
    }
    if running {
        items.push(json!({ "type": "button", "id": "stop", "label": l.t("Stop", "Остановить"), "text": l.t("Stop", "Стоп"), "danger": true,
                           "disabled": r.stopped || !r.may_stop(),
                           "hint": if r.may_stop() { "" } else { l.t("Not while files are being replaced", "Нельзя, пока заменяются файлы") } }));
    } else {
        items.push(json!({ "type": "button", "id": "seen", "label": l.t("Put away", "Убрать этот отчёт"), "text": l.t("OK", "Понятно") }));
    }
    items
}

pub fn log_page(l: &Lang) -> Value {
    let t = std::fs::read_to_string(updating::log_file()).unwrap_or_default();
    let mut v = json!({ "title": l.t("The update's log", "Журнал обновления"), "items": [
        { "type": "log", "id": "all", "value": t },
        { "type": "text", "instead": true, "text": t },
    ] });
    if updating::load().is_some_and(|r| r.running()) {
        v["refresh"] = json!(2000);
    }
    v
}

pub fn nav_value(l: &Lang) -> String {
    if let Some(r) = updating::load().filter(|r| r.running()) {
        return format!("{} %", (r.part() * 100.0).floor());
    }
    match load().count() {
        0 => String::new(),
        n => format!("{n} {}", l.t("new", "новых")),
    }
}

pub fn page(l: &Lang) -> Value {
    let (cfg, f) = (Config::load(), load());
    let checking = want().exists();
    let run = updating::load();
    let running = run.as_ref().is_some_and(|r| r.running());
    let mut items = run.as_ref().map(|r| run_items(l, r)).unwrap_or_default();
    if !running {
        if !items.is_empty() {
            items.push(json!({ "type": "header", "text": l.t("New ones", "Новые") }));
        }
        items.extend([
            json!({ "type": "info", "label": l.t("Checked", "Проверено"), "value": if checking { l.t("checking…", "проверяю…").to_owned() } else { ago(l, f.when) } }),
            json!({ "type": "info", "label": l.t("Found", "Найдено"), "value": f.count().to_string() }),
        ]);
        if !f.failed.is_empty() {
            items.push(json!({ "type": "text", "text": format!("{} {}", l.t("Not checked (no network?):", "Не удалось проверить (нет сети?):"), f.failed.join(", ")) }));
        }
        items.push(json!({ "type": "button", "id": "check", "label": l.t("Check now", "Проверить сейчас"), "text": l.t("Check", "Проверить") }));
        if f.count() > 0 {
            items.push(json!({ "type": "button", "id": "update", "label": l.t("Update all", "Обновить всё"), "text": l.t("Update", "Обновить"),
                               "hint": l.t("Here, with the progress; the password is asked in a window", "Прямо здесь, со шкалой; пароль спросит отдельное окно") }));
            items.push(json!({ "type": "button", "id": "terminal", "label": l.t("The same in a terminal", "То же в терминале"), "text": l.t("Open", "Открыть"),
                               "hint": l.t("paru asks about each thing itself and shows the AUR's build files", "paru сам спрашивает обо всём и показывает сценарии сборки AUR") }));
        }
    }
    for (name, list) in [("Pacman", &f.pacman), ("AUR", &f.aur), ("Flatpak", &f.flatpak)] {
        if !list.is_empty() {
            items.push(json!({ "type": "header", "text": format!("{name} · {}", list.len()) }));
            let list: Vec<String> = list.iter().map(|x| marked(x, run.as_ref().filter(|_| running))).collect();
            items.push(json!({ "type": "text", "text": list.join("\n") }));
        }
    }
    items.extend([
        json!({ "type": "header", "text": l.t("Settings", "Настройки") }),
        json!({ "type": "toggle", "id": "updates_check", "label": l.t("Check by itself", "Проверять самостоятельно"), "value": cfg.updates_check,
                "hint": l.t("Every 6 hours, without the password; nothing is installed", "Раз в 6 часов, без пароля; ничего не устанавливается") }),
        json!({ "type": "toggle", "id": "updates_note", "label": l.t("A notification about new ones", "Уведомлять о новых"), "value": cfg.updates_note }),
    ]);
    if has("paru") {
        items.push(json!({ "type": "toggle", "id": "updates_aur", "label": l.t("The AUR too", "Обновлять и AUR"), "value": cfg.updates_aur,
                           "hint": l.t("People put the packages there themselves; their build files are not shown here before they run",
                                       "Пакеты туда кладут сами пользователи; сценарии сборки здесь перед запуском не показываются") }));
    }
    let mut v = json!({ "title": l.t("Updates", "Обновления"), "items": items });
    if running || checking {
        v["refresh"] = json!(if running { 500 } else { 1500 });
    }
    v
}

/// A line of the list ("mesa 1 -> 2"), marked while the update runs.
fn marked(line: &str, run: Option<&Run>) -> String {
    let Some(r) = run else { return line.to_owned() };
    let name = line.split_whitespace().next().unwrap_or_default();
    match () {
        _ if r.done.iter().any(|d| d == name) => format!("✓ {line}"),
        _ if r.now.name == name => format!("▸ {line}"),
        _ => line.to_owned(),
    }
}

pub fn set(id: &str, v: &Value) -> Value {
    let r = match id {
        "updates_check" | "updates_note" | "updates_aur" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        "log" if v == true => std::fs::write(unfolded(), b"").map_err(Into::into),
        "log" => {
            let _ = std::fs::remove_file(unfolded());
            Ok(())
        }
        _ => match id.strip_prefix("say:").and_then(|q| q.parse().ok()) {
            Some(q) => updating::answer(q, v.as_str().unwrap_or_default()),
            None => Ok(()),
        },
    };
    match r {
        // Shown at once.
        Ok(()) if id == "log" => json!({ "refresh": 500 }),
        Ok(()) => json!({}),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

pub fn press(l: &Lang, id: &str) -> Value {
    let said = |what: &str, q: &str| q.parse().map_err(anyhow::Error::from).and_then(|q| updating::answer(q, what));
    let r = match id.split_once(':').unwrap_or((id, "")) {
        ("check", _) => {
            check_again();
            return json!({ "toast": l.t("Checking, it takes up to a minute", "Проверяю, это займёт до минуты"), "refresh": 1500 });
        }
        ("update", _) => updating::start(),
        ("stop", _) => updating::stop(),
        ("seen", _) => {
            updating::forget();
            Ok(())
        }
        ("yes", q) => said("y", q),
        ("no", q) => said("n", q),
        // The default: Enter alone.
        ("as", q) => said("", q),
        ("terminal", _) => match crate::hotkeys::command(&Config::load(), "terminal") {
            Some(t) => crate::hotkeys::run(&in_terminal(&t, &update_cmd())),
            None => Err(anyhow::anyhow!("Терминал не найден")),
        },
        _ => Ok(()),
    };
    match r {
        Ok(()) => json!({ "refresh": 500 }),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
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

    #[test]
    fn the_run_on_the_page() {
        let step = |id: &str, is| crate::updating::Step { id: id.into(), is, weight: 1.0, part: 0.5 };
        let mut r = Run { ended: true, steps: vec![step("system", Is::Done), step("aur", Is::Failed)], done: vec!["mesa".into()], reboot: true, ..Default::default() };
        let l = Lang(true);
        let has = |r: &Run, w: &str| Value::from(run_items(&l, r)).to_string().contains(w);
        assert!(has(&r, "Обновилось не всё") && has(&r, "Перезагрузить") && has(&r, "\"seen\"") && !has(&r, "\"stop\""));
        r.steps[1].is = Is::Done;
        assert!(has(&r, "Всё обновлено"));
        r.now = Now { what: "install".into(), name: "gtk4".into(), i: 3, n: 12 };
        assert_eq!(doing(&l, &r.now), "Устанавливаю gtk4 · 3 из 12");
        assert_eq!(marked("mesa 1 -> 2", Some(&r)), "✓ mesa 1 -> 2");
        assert_eq!(marked("gtk4 1 -> 2", Some(&r)), "▸ gtk4 1 -> 2");
        assert_eq!(marked("jq 1 -> 2", None), "jq 1 -> 2");
    }
}
