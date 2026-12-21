//! Programs started with the session (System → Autostart): a list of our
//! own, not the XDG autostart folders, which nothing runs under Hyprland
//! here and which hold other desktops' entries. Once a Hyprland session:
//! a restart of the shell starts nothing again, a program open is left be.

use crate::config::{self, Config};
use crate::lenta::Lang;
use serde_json::{Value, json};

pub const PAGE: &str = "autostart";
const ADD: &str = "autostart_add";

pub fn ours(page: &str) -> bool {
    page == PAGE || page == ADD
}

fn apps() -> Vec<crate::apps::App> {
    crate::apps::all()
}

fn name(all: &[crate::apps::App], id: &str) -> String {
    all.iter().find(|a| a.id == id).map_or_else(|| id.to_owned(), |a| a.name.clone())
}

pub fn page(l: &Lang, page: &str) -> Value {
    let (cfg, all) = (Config::load(), apps());
    if page == ADD {
        let mut items = Vec::new();
        for (kind, ru) in crate::apps::KINDS {
            let mut of = all.iter().filter(|a| a.kind == kind && !cfg.autostart.contains(&a.id)).peekable();
            if of.peek().is_some() {
                items.push(json!({ "type": "header", "text": ru }));
                items.extend(of.map(|a| json!({ "type": "button", "id": format!("add:{}", a.id), "label": a.name, "text": l.t("Add", "Добавить") })));
            }
        }
        return json!({ "title": l.t("Add a program", "Добавить приложение"), "items": items });
    }
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "Started once when the session begins, a few seconds after the shell; one already open is left as it is.",
        "Запускаются один раз в начале сеанса, через несколько секунд после оболочки; уже открытые не трогаются.") })];
    if cfg.autostart.is_empty() {
        items.push(json!({ "type": "text", "text": l.t("Nothing yet.", "Пока ничего.") }));
    }
    for id in &cfg.autostart {
        items.push(json!({ "type": "button", "id": format!("drop:{id}"), "label": name(&all, id), "text": l.t("Remove", "Убрать") }));
    }
    items.push(json!({ "type": "link", "page": ADD, "label": l.t("Add a program", "Добавить приложение") }));
    json!({ "title": l.t("Autostart", "Автозапуск"), "items": items })
}

pub fn press(_: &Lang, page: &str, id: &str) -> Value {
    let mut list = Config::load().autostart;
    let back = page == ADD;
    match id.split_once(':') {
        Some(("add", a)) if !list.iter().any(|x| x == a) => list.push(a.to_owned()),
        Some(("drop", a)) => list.retain(|x| x != a),
        _ => return json!({}),
    }
    match config::set("autostart", toml_edit::value(list.iter().collect::<toml_edit::Array>())) {
        Ok(()) if back => json!({ "back": true }),
        Ok(()) => json!({}),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

/// The session's own mark: a restart of the shell in it starts nothing.
fn mark() -> Option<std::path::PathBuf> {
    let run = std::env::var_os("XDG_RUNTIME_DIR")?;
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    Some(std::path::Path::new(&run).join(format!("pad-shell-autostarted-{sig}")))
}

/// Which of these to start: those of the list whose windows are not open.
pub fn to_start<'a>(list: &'a [String], all: &[crate::apps::App], classes: &[String]) -> Vec<&'a str> {
    list.iter()
        .map(String::as_str)
        .filter(|id| {
            let a = all.iter().find(|a| a.id == *id);
            let wm = a.map(|a| a.class.as_str()).filter(|c| !c.is_empty());
            !classes.iter().any(|c| crate::icons::suits(id, wm, c) > 0)
        })
        .collect()
}

pub fn spawn() {
    let Some(mark) = mark() else { return };
    if mark.exists() {
        return;
    }
    std::thread::Builder::new()
        .name("autostart".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(4));
            if std::fs::write(&mark, b"").is_err() {
                return;
            }
            let cfg = Config::load();
            if cfg.autostart.is_empty() {
                return;
            }
            let clients: Value = crate::hypr::request_blocking("j/clients").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            let classes: Vec<String> = clients.as_array().into_iter().flatten().filter_map(|c| c["class"].as_str().map(str::to_owned)).collect();
            let all = apps();
            for id in to_start(&cfg.autostart, &all, &classes) {
                match crate::hotkeys::command(&cfg, &format!("app:{id}")) {
                    Some(c) => match crate::hotkeys::run(&c) {
                        Ok(()) => log::info!("autostart: {id}"),
                        Err(e) => log::warn!("autostart: {id}: {e:#}"),
                    },
                    None => log::warn!("autostart: {id}: no such program"),
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_those_not_open() {
        let app = |id: &str, class: &str| crate::apps::App { id: id.into(), name: id.into(), class: class.into(), ..Default::default() };
        let all = [app("org.telegram.desktop", ""), app("steam", "steam"), app("vivaldi-stable", "vivaldi-stable")];
        let list: Vec<String> = ["org.telegram.desktop", "steam", "vivaldi-stable"].map(String::from).to_vec();
        assert_eq!(to_start(&list, &all, &["org.telegram.desktop".into()]), ["steam", "vivaldi-stable"]);
        assert_eq!(to_start(&list, &all, &[]).len(), 3);
    }
}
