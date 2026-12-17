//! A program's icon by its window class: class → .desktop file → icon name
//! → picture in the icon theme (or hicolor).

use std::path::{Path, PathBuf};

/// Where .desktop files and icons live; the user's own first. A systemd
/// service may not be told about Flatpak's, so those are always looked in.
fn data_dirs() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut dirs = vec![
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share")),
        home.join(".local/share/flatpak/exports/share"),
        "/var/lib/flatpak/exports/share".into(),
    ];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    dirs.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    dirs.extend(["/usr/local/share".into(), "/usr/share".into()]);
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

/// One key of an ini group (`.desktop`, `index.theme`, `settings.ini`).
fn ini<'a>(text: &'a str, group: &str, key: &str) -> Option<&'a str> {
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(g) = line.strip_prefix('[') {
            inside = g.strip_suffix(']') == Some(group);
        } else if inside
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim());
        }
    }
    None
}

/// How well a .desktop file suits a window class; 0 = not at all.
fn suits(stem: &str, wm_class: Option<&str>, class: &str) -> u8 {
    let (stem, class) = (stem.to_lowercase(), class.to_lowercase());
    if stem == class {
        4
    } else if wm_class.is_some_and(|w| w.to_lowercase() == class) {
        3
    } else if stem.contains('.') && stem.rsplit('.').next() == Some(class.as_str()) {
        2
    } else if class.contains('.') && class.rsplit('.').next() == Some(stem.as_str()) {
        1
    } else {
        0
    }
}

/// The program's name for this window class, from its .desktop file.
pub fn name_of(class: &str) -> Option<String> {
    let dirs = data_dirs();
    named(class, &dirs, "Name[ru]").or_else(|| named(class, &dirs, "Name"))
}

/// What a class's .desktop file says under this key.
fn named(class: &str, dirs: &[PathBuf], key: &str) -> Option<String> {
    let mut best: (u8, Option<String>) = (0, None);
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d.join("applications")) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "desktop") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let stem = p.file_stem().unwrap_or_default().to_string_lossy();
            let fit = suits(&stem, ini(&text, "Desktop Entry", "StartupWMClass"), class);
            if fit > best.0
                && let Some(icon) = ini(&text, "Desktop Entry", key).filter(|i| !i.is_empty())
            {
                best = (fit, Some(icon.to_owned()));
            }
        }
    }
    best.1
}

/// The user's icon theme and those it builds on, hicolor last.
fn themes(dirs: &[PathBuf]) -> Vec<String> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut list: Vec<String> = Vec::new();
    for (file, group, key) in [
        (".config/gtk-4.0/settings.ini", "Settings", "gtk-icon-theme-name"),
        (".config/gtk-3.0/settings.ini", "Settings", "gtk-icon-theme-name"),
        (".config/kdeglobals", "Icons", "Theme"),
    ] {
        if let Ok(t) = std::fs::read_to_string(home.join(file))
            && let Some(v) = ini(&t, group, key)
        {
            list.push(v.trim_matches('"').to_owned());
        }
    }
    let mut i = 0;
    while i < list.len() && i < 16 {
        let index = dirs.iter().find_map(|d| std::fs::read_to_string(d.join("icons").join(&list[i]).join("index.theme")).ok());
        if let Some(inh) = index.as_deref().and_then(|t| ini(t, "Icon Theme", "Inherits")) {
            for p in inh.split(',').map(str::trim) {
                if !p.is_empty() && !list.iter().any(|l| l == p) {
                    list.push(p.to_owned());
                }
            }
        }
        i += 1;
    }
    list.retain(|l| l != "hicolor");
    list.push("hicolor".into());
    list
}

/// The size a theme's folder is for: "48x48" or "48"; `None` = any.
fn folder_size(name: &str) -> Option<u32> {
    name.split(['x', '@']).next()?.parse().ok()
}

/// The theme's picture nearest to `px` (bigger rather than smaller).
fn in_theme(root: &Path, icon: &str, px: u32) -> Option<PathBuf> {
    let mut best: Option<(u32, PathBuf)> = None;
    let mut offer = |dir: &Path, size: Option<u32>| {
        for ext in ["svg", "png"] {
            let f = dir.join(format!("{icon}.{ext}"));
            if !f.is_file() {
                continue;
            }
            // Drawn at any size, so only a little worse than an exact fit.
            let cost = match size {
                Some(s) if s >= px => s - px,
                Some(s) if ext == "png" => (px - s) * 8,
                _ => 1,
            };
            if best.as_ref().is_none_or(|b| cost < b.0) {
                best = Some((cost, f));
            }
        }
    };
    // Both ways round: hicolor/48x48/apps and breeze/apps/48.
    for e in std::fs::read_dir(root).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == "apps" {
            for s in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                offer(&s.path(), folder_size(&s.file_name().to_string_lossy()));
            }
        } else if name != "symbolic" {
            offer(&e.path().join("apps"), folder_size(&name));
        }
    }
    best.map(|b| b.1)
}

fn file(icon: &str, px: u32, dirs: &[PathBuf]) -> Option<PathBuf> {
    if icon.starts_with('/') {
        return Some(PathBuf::from(icon)).filter(|p| p.is_file());
    }
    for t in themes(dirs) {
        for d in dirs {
            if let Some(f) = in_theme(&d.join("icons").join(&t), icon, px) {
                return Some(f);
            }
        }
    }
    dirs.iter()
        .flat_map(|d| ["svg", "png"].map(|x| d.join("pixmaps").join(format!("{icon}.{x}"))))
        .find(|f| f.is_file())
}

/// Premultiplied RGBA, `px` on a side.
fn load(path: &Path, px: u32) -> Option<egui::ColorImage> {
    let size = [px as usize, px as usize];
    if path.extension().is_some_and(|e| e == "svg" || e == "svgz") {
        use resvg::{tiny_skia, usvg};
        let tree = usvg::Tree::from_data(&std::fs::read(path).ok()?, &usvg::Options::default()).ok()?;
        let s = tree.size();
        let k = px as f32 / s.width().max(s.height());
        let t = tiny_skia::Transform::from_scale(k, k)
            .post_translate((px as f32 - s.width() * k) / 2.0, (px as f32 - s.height() * k) / 2.0);
        let mut pm = tiny_skia::Pixmap::new(px, px)?;
        resvg::render(&tree, t, &mut pm.as_mut());
        return Some(egui::ColorImage::from_rgba_premultiplied(size, pm.data()));
    }
    let img = image::open(path).ok()?.resize(px, px, image::imageops::FilterType::CatmullRom).to_rgba8();
    let mut out = image::RgbaImage::new(px, px);
    let (x, y) = ((px - img.width()) / 2, (px - img.height()) / 2);
    image::imageops::replace(&mut out, &img, x as i64, y as i64);
    Some(egui::ColorImage::from_rgba_unmultiplied(size, out.as_raw()))
}

/// The icon of the program with this window class.
pub fn of(class: &str, px: u32) -> Option<egui::ColorImage> {
    if class.is_empty() {
        return None;
    }
    let dirs = data_dirs();
    let mut names: Vec<String> = named(class, &dirs, "Icon").into_iter().collect();
    // Steam's games: there is an icon even without a shortcut.
    if let Some(id) = class.strip_prefix("steam_app_") {
        names.push(format!("steam_icon_{id}"));
    }
    names.push(class.to_owned());
    names.push(class.to_lowercase());
    names.iter().find_map(|n| load(&file(n, px, &dirs)?, px))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_files_suit_classes() {
        assert_eq!(suits("vivaldi-stable", None, "Vivaldi-stable"), 4);
        assert_eq!(suits("code", Some("Code"), "Code"), 4);
        assert_eq!(suits("visual-studio", Some("Code"), "code"), 3);
        assert_eq!(suits("org.kde.dolphin", None, "dolphin"), 2);
        assert_eq!(suits("kitty", None, "firefox"), 0);
    }

    #[test]
    fn ini_reads_its_own_group() {
        let t = "[Desktop Entry]\nName=A\nIcon=a\n[Desktop Action x]\nIcon=b\n";
        assert_eq!(ini(t, "Desktop Entry", "Icon"), Some("a"));
        assert_eq!(ini(t, "Desktop Action x", "Icon"), Some("b"));
        assert_eq!(ini(t, "Desktop Entry", "Exec"), None);
    }

    #[test]
    fn nearest_bigger_picture_wins() {
        let root = std::env::temp_dir().join(format!("pad-shell-icons-{}", std::process::id()));
        for s in ["16x16", "64x64", "256x256"] {
            std::fs::create_dir_all(root.join(s).join("apps")).unwrap();
            std::fs::write(root.join(s).join("apps/a.png"), "").unwrap();
        }
        let got = in_theme(&root, "a", 48);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(got.unwrap().ends_with("64x64/apps/a.png"));
    }
}
