//! Programs that open things (System → Default programs): the browser,
//! folders, video, music, pictures, PDF and text. Kept by xdg-mime in
//! ~/.config/mimeapps.list, where every other program looks.

use crate::lenta::Lang;
use serde_json::{Value, json};

pub const PAGE: &str = "defaults";

/// A role: its id, names, the type asked for what is set now, the types it
/// always sets, and a family ("video/") whose types the program says it
/// opens are set too.
struct Role {
    id: &'static str,
    en: &'static str,
    ru: &'static str,
    main: &'static str,
    always: &'static [&'static str],
    family: Option<&'static str>,
}

const ROLES: [Role; 7] = [
    Role { id: "browser", en: "Browser", ru: "Браузер", main: "x-scheme-handler/https",
           always: &["x-scheme-handler/http", "x-scheme-handler/https", "text/html", "x-scheme-handler/about", "x-scheme-handler/unknown"], family: None },
    Role { id: "files", en: "Folders", ru: "Папки", main: "inode/directory", always: &["inode/directory"], family: None },
    Role { id: "video", en: "Video", ru: "Видео", main: "video/mp4", always: &["video/mp4", "video/x-matroska", "video/webm"], family: Some("video/") },
    Role { id: "audio", en: "Music", ru: "Музыка", main: "audio/mpeg", always: &["audio/mpeg", "audio/flac", "audio/ogg"], family: Some("audio/") },
    Role { id: "image", en: "Pictures", ru: "Изображения", main: "image/png", always: &["image/png", "image/jpeg", "image/webp", "image/gif"], family: Some("image/") },
    Role { id: "pdf", en: "PDF", ru: "PDF", main: "application/pdf", always: &["application/pdf"], family: None },
    Role { id: "text", en: "Text", ru: "Текст", main: "text/plain", always: &["text/plain"], family: None },
];

fn role(id: &str) -> Option<&'static Role> {
    ROLES.iter().find(|r| r.id == id)
}

/// Does the program say it opens what the role is for? Its main type or
/// one of its family: an editor that opens HTML is no browser.
fn fits(r: &Role, mimes: &str) -> bool {
    mimes.split(';').any(|m| m == r.main || r.family.is_some_and(|f| m.starts_with(f)))
}

/// All the types to give it: the role's own and those of its family the
/// program names.
fn types_for(r: &Role, mimes: &str) -> Vec<String> {
    let mut all: Vec<String> = r.always.iter().map(|m| m.to_string()).collect();
    if let Some(f) = r.family {
        all.extend(mimes.split(';').filter(|m| m.starts_with(f)).map(str::to_owned));
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|m| seen.insert(m.clone()));
    all
}

/// The programs one uses every day, by id: the default browser, files,
/// terminal, then text, pictures, video, music and PDF.
pub fn usual(apps: &[crate::apps::App]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |id: String| {
        if !id.is_empty() && !out.contains(&id) && apps.iter().any(|a| a.id == id) {
            out.push(id);
        }
    };
    for r in ["browser", "files"] {
        add(role(r).map(|r| now(r.main)).unwrap_or_default());
    }
    // The terminal the hotkey starts: its program by the command it runs.
    if let Some(t) = crate::hotkeys::terminals().first() {
        let exec = |a: &&crate::apps::App| a.exec.split_whitespace().next().is_some_and(|c| c.rsplit('/').next() == Some(*t));
        if let Some(a) = apps.iter().find(exec) {
            add(a.id.clone());
        }
    }
    for r in ["text", "image", "video", "audio", "pdf"] {
        add(role(r).map(|r| now(r.main)).unwrap_or_default());
    }
    out
}

fn now(main: &str) -> String {
    std::process::Command::new("xdg-mime")
        .args(["query", "default", main])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_end_matches(".desktop").to_owned())
        .unwrap_or_default()
}

pub fn page(l: &Lang) -> Value {
    let all = crate::apps::all();
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "What opens links and files from any program.",
        "Чем открываются ссылки и файлы из любых программ.") })];
    for r in &ROLES {
        let cur = now(r.main);
        let mut options = vec![json!({ "value": "", "label": l.t("Not chosen", "Не выбрано") })];
        let mut had = false;
        for a in all.iter().filter(|a| fits(r, &a.mimes)) {
            had |= a.id == cur;
            options.push(json!({ "value": a.id, "label": a.name }));
        }
        if !cur.is_empty() && !had {
            let name = all.iter().find(|a| a.id == cur).map_or_else(|| cur.clone(), |a| a.name.clone());
            options.push(json!({ "value": cur, "label": name }));
        }
        let mut item = json!({ "type": "choice", "id": format!("default:{}", r.id), "label": l.t(r.en, r.ru), "value": cur, "options": options });
        if options_len(&item) == 1 {
            item["hint"] = json!(l.t("No program for it is installed", "Подходящих программ не установлено"));
        }
        items.push(item);
    }
    json!({ "title": l.t("Default programs", "Приложения по умолчанию"), "items": items })
}

fn options_len(item: &Value) -> usize {
    item["options"].as_array().map_or(0, Vec::len)
}

pub fn set(id: &str, v: &Value) -> Value {
    let (Some(r), Some(app)) = (id.strip_prefix("default:").and_then(role), v.as_str()) else { return json!({}) };
    if app.is_empty() {
        return json!({});
    }
    let mimes = crate::apps::all().into_iter().find(|a| a.id == app).map(|a| a.mimes).unwrap_or_default();
    let types = types_for(r, &mimes);
    let ok = std::process::Command::new("xdg-mime")
        .arg("default")
        .arg(format!("{app}.desktop"))
        .args(&types)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        log::info!("defaults: {} → {app} ({} types)", r.id, types.len());
        json!({})
    } else {
        json!({ "error": "xdg-mime не смог записать выбор" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_of_a_role() {
        let video = role("video").unwrap();
        let mpv = "video/mp4;video/x-matroska;audio/flac;video/x-flv;";
        assert!(fits(video, mpv) && !fits(role("pdf").unwrap(), mpv));
        assert_eq!(types_for(video, mpv), ["video/mp4", "video/x-matroska", "video/webm", "video/x-flv"]);
        assert!(!fits(role("browser").unwrap(), "text/html;text/plain;"));
        assert!(fits(role("browser").unwrap(), "text/html;x-scheme-handler/https;"));
    }
}
