//! Copies of the shell's settings (System → Backup): everything in
//! ~/.config/pad-shell and hypr/pad-shell/user, the apps dock and the apps' use counts, and a
//! wallpaper of the shell's own folder. A copy is a plain folder in
//! ~/Documents/pad-shell, to look into, carry to another device, give back.

use crate::lenta::Lang;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const PAGE: &str = "backup";
/// The state kept besides the config folder.
const STATE: [&str; 2] = ["dash.json", "apps.json"];
const BEFORE: &str = " (до восстановления)";

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn root() -> PathBuf {
    let docs = std::process::Command::new("xdg-user-dir")
        .arg("DOCUMENTS")
        .output()
        .ok()
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .filter(|p| p.is_absolute() && *p != home());
    docs.unwrap_or_else(|| home().join("Documents")).join("pad-shell")
}

fn config_dir() -> PathBuf {
    crate::config::path().parent().map(Path::to_owned).unwrap_or_default()
}

fn walls() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"));
    data.join("pad-shell/walls")
}

/// A copy's name as the folder has it: nothing that leads out of the root.
fn fair(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != "." && name != ".."
}

/// The copies there are, newest first.
pub fn copies(root: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("config").is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all
}

fn copy_files(from: &Path, to: &Path, only: Option<&[&str]>) -> std::io::Result<usize> {
    let mut n = 0;
    let Ok(rd) = std::fs::read_dir(from) else { return Ok(0) };
    for e in rd.flatten() {
        let name = e.file_name();
        if !e.file_type()?.is_file() || only.is_some_and(|o| !o.iter().any(|x| *x == name.to_string_lossy())) {
            continue;
        }
        std::fs::create_dir_all(to)?;
        std::fs::copy(e.path(), to.join(&name))?;
        n += 1;
    }
    Ok(n)
}

/// Save one now, named by the time (and a word after it).
pub fn save(root: &Path, after: &str) -> anyhow::Result<String> {
    let tm = crate::bar::local();
    let name = format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}{after}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec);
    let to = root.join(&name);
    anyhow::ensure!(!to.exists(), "копия {name} уже есть");
    let n = copy_files(&config_dir(), &to.join("config"), None)?;
    anyhow::ensure!(n > 0, "настроек пока нет");
    copy_files(&crate::profile::state_dir(), &to.join("state"), Some(&STATE))?;
    copy_files(&crate::parts::user_dir(), &to.join("hypr"), None)?;
    // The wallpaper too when it is one of the shell's own.
    if let Some(w) = crate::config::Config::load().wallpaper.as_deref().map(PathBuf::from)
        && w.starts_with(walls())
        && let Some(file) = w.file_name()
    {
        std::fs::create_dir_all(to.join("walls"))?;
        std::fs::copy(&w, to.join("walls").join(file))?;
    }
    log::info!("backup: saved {name}");
    Ok(name)
}

/// Give a copy back, the settings now saved first; the shell then starts
/// again to take it all.
pub fn restore(root: &Path, name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(fair(name) && root.join(name).join("config").is_dir(), "нет такой копии");
    let from = root.join(name);
    save(root, BEFORE)?;
    copy_files(&from.join("config"), &config_dir(), None)?;
    copy_files(&from.join("state"), &crate::profile::state_dir(), Some(&STATE))?;
    copy_files(&from.join("walls"), &walls(), None)?;
    copy_files(&from.join("hypr"), &crate::parts::user_dir(), None)?;
    log::info!("backup: restored {name}");
    crate::hotkeys::run("sh -c 'sleep 1; systemctl --user restart pad-shell'")
}

pub fn page(l: &Lang) -> Value {
    let root = root();
    let mut items = vec![
        json!({ "type": "text", "text": format!("{} {}", l.t(
            "The settings, the apps dock and the shell's own wallpaper, as plain files in",
            "Настройки, док приложений и свои обои оболочки — обычными файлами в папке"), root.display()) }),
        json!({ "type": "button", "id": "save", "label": l.t("A copy of the settings now", "Копия настроек сейчас"), "text": l.t("Save", "Сохранить") }),
    ];
    let all = copies(&root);
    for name in all {
        items.push(json!({ "type": "header", "text": name }));
        items.push(json!({ "type": "button", "id": format!("restore:{name}"), "label": l.t("These settings back", "Вернуть эти настройки"), "text": l.t("Restore", "Восстановить"),
                           "hint": l.t("The settings now are saved first; the shell starts again", "Текущие настройки сначала сохранятся; оболочка перезапустится") }));
        items.push(json!({ "type": "button", "id": format!("drop:{name}"), "label": l.t("This copy", "Эта копия"), "text": l.t("Delete", "Удалить"), "danger": true }));
    }
    json!({ "title": l.t("Backup", "Резервная копия"), "items": items })
}

pub fn press(id: &str) -> Value {
    let root = root();
    let r = match id.split_once(':') {
        _ if id == "save" => save(&root, "").map(|n| json!({ "toast": format!("Сохранено: {n}") })),
        Some(("restore", n)) => restore(&root, n).map(|_| json!({ "toast": "Восстановлено, оболочка перезапускается" })),
        Some(("drop", n)) if fair(n) && root.join(n).join("config").is_dir() => std::fs::remove_dir_all(root.join(n)).map(|_| json!({})).map_err(Into::into),
        _ => Ok(json!({})),
    };
    r.unwrap_or_else(|e| json!({ "error": format!("{e:#}") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_newest_first_and_names_kept_in() {
        let root = std::env::temp_dir().join(format!("pad-shell-backup-{}", std::process::id()));
        for n in ["2026-12-20 10-00-00", "2026-12-21 09-00-00", "stray"] {
            std::fs::create_dir_all(root.join(n).join(if n == "stray" { "x" } else { "config" })).unwrap();
        }
        assert_eq!(copies(&root), ["2026-12-21 09-00-00", "2026-12-20 10-00-00"]);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(!fair("..") && !fair("a/b") && !fair("") && fair("2026-12-21 09-00-00"));
    }
}
