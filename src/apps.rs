//! The installed programs as their .desktop files list them, for the apps
//! menu: names, icons, how often each was started from it.

use crate::icons::Pic;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// The desktop file id (its name without .desktop).
    pub id: String,
    pub name: String,
    pub generic: String,
    pub comment: String,
    pub keywords: String,
    pub exec: String,
    pub icon: String,
    /// Its windows' class, if it says so.
    pub class: String,
    pub path: PathBuf,
    /// What it opens: its MimeType, ";" between.
    pub mimes: String,
    /// The main kind (`kind_of`).
    pub kind: &'static str,
    pub pic: Option<Pic>,
}

/// A key of the entry, in Russian when there is.
fn key(text: &str, k: &str) -> String {
    crate::icons::ini(text, "Desktop Entry", &format!("{k}[ru]"))
        .or_else(|| crate::icons::ini(text, "Desktop Entry", k))
        .unwrap_or_default()
        .to_owned()
}

/// The menu's groups, freedesktop's main categories put in a few.
pub const KINDS: [(&str, &str); 9] = [
    ("internet", "Интернет"),
    ("office", "Офис"),
    ("graphics", "Графика"),
    ("media", "Мультимедиа"),
    ("games", "Игры"),
    ("dev", "Разработка"),
    ("system", "Система"),
    ("tools", "Утилиты"),
    ("other", "Другое"),
];

fn kind_of(cats: &str) -> &'static str {
    let has = |c: &str| cats.split(';').any(|x| x == c);
    match () {
        _ if has("Game") => "games",
        _ if has("Network") || has("WebBrowser") => "internet",
        _ if has("Office") => "office",
        _ if has("Graphics") => "graphics",
        _ if has("AudioVideo") || has("Audio") || has("Video") => "media",
        _ if has("Development") => "dev",
        _ if has("Settings") || has("System") => "system",
        _ if has("Utility") => "tools",
        _ => "other",
    }
}

/// One file, if it is a program to show.
fn read(path: &Path, id: String) -> Option<App> {
    let text = std::fs::read_to_string(path).ok()?;
    let ini = |k: &str| crate::icons::ini(&text, "Desktop Entry", k);
    if ini("Type") != Some("Application") || ini("NoDisplay") == Some("true") || ini("Hidden") == Some("true") {
        return None;
    }
    // Shown only in some desktops, not in Hyprland's.
    if let Some(only) = ini("OnlyShowIn")
        && !only.split(';').any(|d| d.eq_ignore_ascii_case("Hyprland"))
    {
        return None;
    }
    if ini("NotShowIn").is_some_and(|n| n.split(';').any(|d| d.eq_ignore_ascii_case("Hyprland"))) {
        return None;
    }
    let name = key(&text, "Name");
    if name.is_empty() {
        return None;
    }
    Some(App {
        id,
        name,
        generic: key(&text, "GenericName"),
        comment: key(&text, "Comment"),
        keywords: key(&text, "Keywords"),
        exec: ini("Exec").unwrap_or_default().to_owned(),
        icon: ini("Icon").unwrap_or_default().to_owned(),
        class: ini("StartupWMClass").unwrap_or_default().to_owned(),
        path: path.to_owned(),
        mimes: ini("MimeType").unwrap_or_default().to_owned(),
        kind: kind_of(ini("Categories").unwrap_or_default()),
        pic: None,
    })
}

/// All of them, by name; the user's own file wins over the system's.
pub fn all() -> Vec<App> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in crate::icons::data_dirs() {
        let root = d.join("applications");
        let mut files = Vec::new();
        walk(&root, &root, &mut files);
        for (id, p) in files {
            if seen.insert(id.clone())
                && let Some(a) = read(&p, id)
            {
                out.push(a);
            }
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Desktop files under `dir`, ids with folders joined by "-".
fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(root, &p, out);
        } else if p.extension().is_some_and(|x| x == "desktop") {
            let rel = p.strip_prefix(root).unwrap_or(&p).with_extension("");
            out.push((rel.to_string_lossy().replace('/', "-"), p));
        }
    }
}

/// Each one's picture, `px` on a side.
pub fn pictures(apps: &mut [App], px: u32) {
    for a in apps {
        if a.pic.is_none() {
            a.pic = crate::icons::by_name(&a.icon, px, None).map(Pic::new);
        }
    }
}

fn counts_path() -> PathBuf {
    crate::profile::state_dir().join("apps.json")
}

/// How often each was started, and when last (s since 1970).
pub fn counts() -> HashMap<String, (u32, u64)> {
    std::fs::read_to_string(counts_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Start it, through Hyprland (its environment, its rules), and count it.
pub fn launch(a: &App) {
    let quoted = format!("'{}'", a.path.to_string_lossy().replace('\'', "'\\''"));
    let cmd = format!("gio launch {quoted}");
    let req = format!("dispatch hl.dsp.exec_cmd({})", crate::hypr::lua_str(&cmd));
    if let Err(e) = crate::hypr::request_blocking(&req) {
        log::warn!("starting {}: {e:#}", a.id);
    }
    let mut c = counts();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let e = c.entry(a.id.clone()).or_insert((0, 0));
    *e = (e.0 + 1, now);
    let path = counts_path();
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")));
    if let Ok(t) = serde_json::to_string(&c) {
        let _ = std::fs::write(path, t);
    }
}

/// The most used first (then the latest); `n` of them. Never used ones
/// fill in by name, so the menu is never empty.
/// The most used, then the usual ones (the default programs), then the rest
/// by name.
pub fn top(apps: &[App], counts: &HashMap<String, (u32, u64)>, usual: &[String], n: usize) -> Vec<usize> {
    let mut used: Vec<usize> = (0..apps.len()).filter(|&i| counts.contains_key(&apps[i].id)).collect();
    used.sort_by_key(|&i| {
        let (k, t) = counts[&apps[i].id];
        (std::cmp::Reverse(k), std::cmp::Reverse(t))
    });
    used.truncate(n);
    for id in usual {
        if used.len() >= n {
            break;
        }
        if let Some(i) = apps.iter().position(|a| &a.id == id)
            && !used.contains(&i)
        {
            used.push(i);
        }
    }
    for i in 0..apps.len() {
        if used.len() >= n {
            break;
        }
        if !used.contains(&i) {
            used.push(i);
        }
    }
    used
}

/// Those that fit what is typed, best first.
pub fn search(apps: &[App], q: &str) -> Vec<usize> {
    let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u8, usize)> = Vec::new();
    for (i, a) in apps.iter().enumerate() {
        let name = a.name.to_lowercase();
        let program = a.exec.split_whitespace().next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
        let all = format!("{name} {} {} {} {} {program}", a.generic, a.keywords, a.comment, a.id).to_lowercase();
        if !words.iter().all(|w| all.contains(w.as_str())) {
            continue;
        }
        let first = &words[0];
        let rank = match () {
            _ if name.starts_with(first.as_str()) => 0,
            _ if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(first.as_str())) => 1,
            _ if name.contains(first.as_str()) => 2,
            _ => 3,
        };
        hits.push((rank, i));
    }
    hits.sort_by_key(|h| h.0);
    hits.into_iter().map(|h| h.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, kw: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            generic: String::new(),
            comment: String::new(),
            keywords: kw.into(),
            exec: String::new(),
            icon: String::new(),
            class: String::new(),
            path: PathBuf::new(),
            mimes: String::new(),
            kind: "other",
            pic: None,
        }
    }

    #[test]
    fn the_most_used_come_first_then_the_rest() {
        let apps = [app("a", "A", ""), app("b", "B", ""), app("c", "C", "")];
        let c = HashMap::from([("c".to_owned(), (5, 1)), ("b".to_owned(), (5, 9))]);
        assert_eq!(top(&apps, &c, &[], 3), vec![1, 2, 0]);
        assert_eq!(top(&apps, &HashMap::new(), &[], 2), vec![0, 1]);
        // The usual ones before the rest, not twice.
        let usual = [apps[2].id.clone(), apps[1].id.clone(), "gone".to_owned()];
        assert_eq!(top(&apps, &HashMap::new(), &usual, 3), vec![2, 1, 0]);
    }

    #[test]
    fn names_rank_before_keywords() {
        let apps = [app("x", "Text Editor", "notes"), app("y", "Notes", ""), app("z", "Files", "")];
        assert_eq!(search(&apps, "not"), vec![1, 0]);
        assert_eq!(search(&apps, "ed"), vec![0]);
        assert!(search(&apps, " ").is_empty());
    }

    #[test]
    fn kinds_by_categories() {
        assert_eq!(kind_of("GTK;Network;WebBrowser;"), "internet");
        assert_eq!(kind_of("Game;ArcadeGame;"), "games");
        assert_eq!(kind_of(""), "other");
    }
}
