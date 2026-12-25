//! A program's icon by its window class: class → .desktop file → icon name
//! → picture in the icon theme (or hicolor).

use std::path::{Path, PathBuf};

/// Where .desktop files and icons live; the user's own first. A systemd
/// service may not be told about Flatpak's, so those are always looked in.
pub fn data_dirs() -> Vec<PathBuf> {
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
pub fn ini<'a>(text: &'a str, group: &str, key: &str) -> Option<&'a str> {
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
pub fn suits(stem: &str, wm_class: Option<&str>, class: &str) -> u8 {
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
fn in_theme(root: &Path, icon: &str, px: u32, kinds: &[&str]) -> Option<PathBuf> {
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
        if kinds.contains(&name.as_str()) {
            for s in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                offer(&s.path(), folder_size(&s.file_name().to_string_lossy()));
            }
        } else if name != "symbolic" || icon.ends_with("-symbolic") {
            for k in kinds {
                offer(&e.path().join(k), folder_size(&name));
            }
        }
    }
    best.map(|b| b.1)
}

fn file(icon: &str, px: u32, dirs: &[PathBuf], kinds: &[&str]) -> Option<PathBuf> {
    if icon.starts_with('/') {
        return Some(PathBuf::from(icon)).filter(|p| p.is_file());
    }
    for t in themes(dirs) {
        for d in dirs {
            if let Some(f) = in_theme(&d.join("icons").join(&t), icon, px, kinds) {
                return Some(f);
            }
        }
    }
    dirs.iter()
        .flat_map(|d| ["svg", "png"].map(|x| d.join("pixmaps").join(format!("{icon}.{x}"))))
        .find(|f| f.is_file())
}

/// Premultiplied RGBA, `px` on a side. What it is, by what is inside: the
/// tray's programs give files of no name to speak of.
fn load(path: &Path, px: u32) -> Option<egui::ColorImage> {
    let data = std::fs::read(path).ok()?;
    if path.extension().is_some_and(|e| e == "svg" || e == "svgz") || data.trim_ascii_start().starts_with(b"<") {
        return svg(&data, px);
    }
    Some(fit(image::load_from_memory(&data).ok()?, px))
}

/// An SVG in a square, `px` on a side.
pub fn svg(data: &[u8], px: u32) -> Option<egui::ColorImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(data, &usvg::Options::default()).ok()?;
    let s = tree.size();
    let k = px as f32 / s.width().max(s.height());
    let t = tiny_skia::Transform::from_scale(k, k)
        .post_translate((px as f32 - s.width() * k) / 2.0, (px as f32 - s.height() * k) / 2.0);
    let mut pm = tiny_skia::Pixmap::new(px, px)?;
    resvg::render(&tree, t, &mut pm.as_mut());
    Some(egui::ColorImage::from_rgba_premultiplied([px as usize, px as usize], pm.data()))
}

/// Into a square, `px` on a side.
fn fit(img: image::DynamicImage, px: u32) -> egui::ColorImage {
    let size = [px as usize, px as usize];
    let img = img.resize(px, px, image::imageops::FilterType::CatmullRom).to_rgba8();
    let mut out = image::RgbaImage::new(px, px);
    let (x, y) = ((px - img.width()) / 2, (px - img.height()) / 2);
    image::imageops::replace(&mut out, &img, x as i64, y as i64);
    egui::ColorImage::from_rgba_unmultiplied(size, out.as_raw())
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
    names.iter().find_map(|n| load(&file(n, px, &dirs, &["apps"])?, px))
}

/// Where a theme keeps what programs show in notifications and the tray.
const ANY: &[&str] =
    &["apps", "status", "panel", "devices", "actions", "categories", "places", "emblems", "emotes", "mimetypes", "preferences"];

/// A picture by the name (or path, or file: address) a program gave;
/// `own`: a folder of its own icons.
pub fn by_name(icon: &str, px: u32, own: Option<&str>) -> Option<egui::ColorImage> {
    if icon.is_empty() {
        return None;
    }
    let icon = icon.strip_prefix("file://").unwrap_or(icon);
    if let Some(own) = own.filter(|o| o.starts_with('/') && !icon.contains('/')).map(Path::new) {
        let lone = ["svg", "png"].map(|x| own.join(format!("{icon}.{x}"))).into_iter().find(|f| f.is_file());
        if let Some(f) = lone.or_else(|| in_theme(&own.join("hicolor"), icon, px, ANY)).or_else(|| in_theme(own, icon, px, ANY)) {
            return load(&f, px);
        }
    }
    if icon.contains('/') && !icon.starts_with('/') {
        return None;
    }
    let dirs = data_dirs();
    load(&file(icon, px, &dirs, ANY)?, px)
}

/// Raw pixels from a program, `px` on a side; `None` when the numbers do
/// not add up. `argb`: as in the tray (network order), else RGB or RGBA.
pub fn raw(w: i32, h: i32, stride: i32, channels: i32, argb: bool, data: &[u8], px: u32) -> Option<egui::ColorImage> {
    let (w, h, stride, n) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?, usize::try_from(stride).ok()?, usize::try_from(channels).ok()?);
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) || !(3..=4).contains(&n) || stride < w * n || stride > 1 << 20 {
        return None;
    }
    // The last line may lack its padding.
    if data.len() < stride * (h - 1) + w * n {
        return None;
    }
    let img = image::RgbaImage::from_fn(w as u32, h as u32, |x, y| {
        let at = y as usize * stride + x as usize * n;
        let d = &data[at..at + n];
        image::Rgba(match (argb, n) {
            (true, 4) => [d[1], d[2], d[3], d[0]],
            (_, 4) => [d[0], d[1], d[2], d[3]],
            _ => [d[0], d[1], d[2], 255],
        })
    });
    Some(fit(image::DynamicImage::ImageRgba8(img), px))
}

/// A one-colour dark icon, made for a light bar, turned light.
pub fn for_dark(mut img: egui::ColorImage) -> egui::ColorImage {
    let mut seen = false;
    for c in &img.pixels {
        if c.a() < 40 {
            continue;
        }
        seen = true;
        let [r, g, b, _] = c.to_srgba_unmultiplied();
        let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
        if hi > 100 || hi - lo > 24 {
            return img;
        }
    }
    if seen {
        for c in &mut img.pixels {
            *c = egui::Color32::from_rgba_unmultiplied(226, 229, 236, c.a());
        }
    }
    img
}

/// A picture ready to draw; the number tells pictures apart.
#[derive(Clone)]
pub struct Pic {
    pub id: u64,
    pub img: std::sync::Arc<egui::ColorImage>,
}

impl Pic {
    pub fn new(img: egui::ColorImage) -> Pic {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Pic { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), img: img.into() }
    }
}

impl PartialEq for Pic {
    fn eq(&self, o: &Pic) -> bool {
        self.id == o.id
    }
}

impl std::fmt::Debug for Pic {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Pic {}", self.id)
    }
}

/// Pictures as one thread's textures; those not asked for lately go.
#[derive(Default)]
pub struct Textures {
    all: std::collections::HashMap<u64, (egui::TextureHandle, u64)>,
    frame: u64,
}

impl Textures {
    /// Once a frame, before drawing.
    pub fn turn(&mut self) {
        self.frame += 1;
        let now = self.frame;
        self.all.retain(|_, t| now - t.1 < 120);
    }

    pub fn paint(&mut self, p: &egui::Painter, pic: &Pic, r: egui::Rect) {
        self.paint_round(p, pic, r, 0.0);
    }

    pub fn paint_round(&mut self, p: &egui::Painter, pic: &Pic, r: egui::Rect, round: f32) {
        let t = self.all.entry(pic.id).or_insert_with(|| {
            (p.ctx().load_texture("pic", egui::ImageData::Color(pic.img.clone()), egui::TextureOptions::LINEAR), 0)
        });
        t.1 = self.frame;
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        if round > 0.0 {
            p.add(egui::epaint::RectShape::filled(r, round, egui::Color32::WHITE).with_texture(t.0.id(), uv));
        } else {
            p.image(t.0.id(), r, uv, egui::Color32::WHITE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_by_what_is_inside() {
        let at = std::env::temp_dir().join(format!("pad-shell-icon-{}", std::process::id()));
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba([63, 185, 80, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#3fb950"/></svg>"##;
        for data in [png.get_ref().as_slice(), svg] {
            std::fs::write(&at, data).unwrap();
            let img = by_name(at.to_str().unwrap(), 16, None).unwrap();
            assert_eq!(img.pixels[8 * 16 + 8], egui::Color32::from_rgb(63, 185, 80));
        }
        std::fs::remove_file(&at).unwrap();
    }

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
    fn raw_pixels_are_checked() {
        // One red pixel, as the tray sends it.
        let i = raw(1, 1, 4, 4, true, &[255, 255, 0, 0], 2).unwrap();
        assert_eq!(i.pixels[0], egui::Color32::from_rgb(255, 0, 0));
        // Rows with padding, the last without it.
        assert!(raw(1, 2, 4, 3, false, &[1, 2, 3, 0, 4, 5, 6], 2).is_some());
        assert!(raw(2, 2, 8, 4, true, &[0; 15], 2).is_none());
        assert!(raw(-1, 2, 8, 4, true, &[0; 99], 2).is_none());
        assert!(raw(2, 2, 2, 4, true, &[0; 99], 2).is_none());
    }

    #[test]
    fn dark_icons_turn_light() {
        let one = |c| egui::ColorImage::filled([2, 2], c);
        assert!(for_dark(one(egui::Color32::from_rgb(35, 38, 41))).pixels[0].r() > 200);
        assert_eq!(for_dark(one(egui::Color32::from_rgb(90, 10, 10))).pixels[0].r(), 90);
    }

    #[test]
    fn nearest_bigger_picture_wins() {
        let root = std::env::temp_dir().join(format!("pad-shell-icons-{}", std::process::id()));
        for s in ["16x16", "64x64", "256x256"] {
            std::fs::create_dir_all(root.join(s).join("apps")).unwrap();
            std::fs::write(root.join(s).join("apps/a.png"), "").unwrap();
        }
        let got = in_theme(&root, "a", 48, &["apps"]);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(got.unwrap().ends_with("64x64/apps/a.png"));
    }
}
