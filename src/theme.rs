//! The shell's look, as set in the settings (Interface → Theme): the accent
//! colour, how round corners are, how much room there is, how much shows
//! through the panels, and the blur under them.
//!
//! Colours and corners are done in one place for all the windows: what is
//! drawn in the built-in blue is painted the chosen colour (`recolor`, on the
//! finished meshes, so text and fades too), corners are scaled (`reshape`,
//! before that). Room and see-through are asked for where they are drawn.

use crate::config::Config;
use crate::edge::Corners;
use egui::epaint::{ClippedPrimitive, ClippedShape, Primitive, Shape};
use egui::Color32;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// The colours everything is drawn in: accent, focus frame, light accent
/// (headers, labels).
const BASE: [Color32; 3] = [Color32::from_rgb(70, 120, 220), Color32::from_rgb(150, 190, 255), Color32::from_rgb(140, 175, 245)];

/// id, English, Russian, then the three colours.
pub const ACCENTS: &[(&str, &str, &str, [(u8, u8, u8); 3])] = &[
    ("blue", "Blue", "Синий", [(70, 120, 220), (150, 190, 255), (140, 175, 245)]),
    ("violet", "Violet", "Фиолетовый", [(128, 92, 222), (196, 172, 255), (186, 162, 250)]),
    ("pink", "Pink", "Розовый", [(212, 78, 148), (255, 172, 212), (250, 160, 202)]),
    ("red", "Red", "Красный", [(208, 72, 72), (255, 168, 160), (250, 152, 146)]),
    ("orange", "Orange", "Оранжевый", [(214, 118, 40), (255, 196, 140), (250, 186, 130)]),
    ("yellow", "Yellow", "Жёлтый", [(196, 160, 30), (255, 226, 130), (245, 214, 120)]),
    ("green", "Green", "Зелёный", [(58, 158, 88), (160, 232, 176), (150, 222, 166)]),
    ("teal", "Teal", "Бирюзовый", [(28, 148, 160), (140, 222, 228), (130, 212, 218)]),
    ("grey", "Grey", "Серый", [(104, 112, 130), (200, 206, 220), (186, 192, 206)]),
    // Taken from the wallpaper (src/wall.rs); these while there is none.
    ("wallpaper", "From the wallpaper", "По обоям", [(70, 120, 220), (150, 190, 255), (140, 175, 245)]),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    /// Corners: times the built-in ones (0 square, 2 twice as round).
    pub round: f32,
    /// Room: times the built-in paddings and gaps.
    pub space: f32,
    /// How much the panels' backgrounds cover (1: nothing shows through).
    pub glass: f32,
    pub blur: bool,
    /// How far panels keep off the screen's edges, points.
    pub margin: f32,
    /// The control panel as a bubble.
    pub panel_bubble: bool,
    /// The dock's background: as `glass`.
    pub bar_glass: f32,
    /// The control panel's, and whether it is the dock's, colour and all.
    pub panel_glass: f32,
    pub as_dock: bool,
    /// Where the panel's sheet meets the screen's edges.
    pub panel_corners: Corners,
    pub edge_round: f32,
    /// The apps menu, notifications, the tray's lists: these corners when
    /// they stick to the edges.
    pub start: Option<Corners>,
    pub notes: Option<Corners>,
    pub lists: Option<Corners>,
    pub colors: [Color32; 3],
}

impl Default for Theme {
    fn default() -> Theme {
        Theme { round: 1.0, space: 1.0, glass: 1.0, blur: false, margin: 0.0, panel_bubble: false, bar_glass: 1.0, panel_glass: 1.0, as_dock: false, panel_corners: Corners::Square, edge_round: 16.0, start: None, notes: None, lists: None, colors: BASE }
    }
}

impl Theme {
    fn of(cfg: &Config) -> Theme {
        let bar_glass = cfg.bar_glass.unwrap_or(cfg.theme_glass).clamp(0.3, 1.0);
        let as_dock = cfg.panel_like_dock();
        let wall = (cfg.theme_accent == "wallpaper").then(|| crate::wall::accent().1).flatten();
        let grey = || ACCENTS.iter().find(|a| a.0 == "grey").map(|a| a.3);
        let colors = match cfg.theme_accent.as_str() {
            // A grey wallpaper: the grey accent.
            "wallpaper" => wall.or_else(|| crate::wall::accent().0.gt(&0).then(grey).flatten()),
            id => ACCENTS.iter().find(|a| a.0 == id).map(|a| a.3),
        }
        .map_or(BASE, |c| c.map(|(r, g, b)| Color32::from_rgb(r, g, b)));
        let stick = |shape: &str, corners: &str| (shape == "stick").then(|| Corners::of(if corners == "bar" { &cfg.bar_corners } else { corners }));
        Theme {
            start: stick(&cfg.start_shape, &cfg.start_corners).filter(|_| cfg.start_style != "ubuntu"),
            notes: stick(&cfg.notes_shape, &cfg.notes_corners),
            lists: stick(&cfg.list_shape, &cfg.list_corners),
            round: cfg.theme_round.clamp(0.0, 2.0),
            space: cfg.theme_space.clamp(0.6, 1.6),
            glass: cfg.theme_glass.clamp(0.3, 1.0),
            blur: cfg.theme_blur,
            margin: cfg.theme_margin.clamp(0.0, 60.0),
            panel_bubble: cfg.panel_style == "bubble",
            bar_glass,
            panel_glass: if as_dock { bar_glass } else { cfg.panel_glass.unwrap_or(cfg.theme_glass).clamp(0.3, 1.0) },
            as_dock,
            panel_corners: Corners::of(&cfg.panel_corners),
            edge_round: cfg.edge_round.clamp(0.0, 60.0),
            colors,
        }
    }

    /// A background's alpha (as built in) as the theme has it.
    pub fn alpha(&self, a: u8) -> u8 {
        (a as f32 * self.glass).round().clamp(0.0, 255.0) as u8
    }

    /// A background colour (unmultiplied alpha) see-through as set.
    pub fn back(&self, r: u8, g: u8, b: u8, a: u8) -> Color32 {
        Color32::from_rgba_unmultiplied(r, g, b, self.alpha(a))
    }

    /// The dock's background.
    pub fn dock(&self) -> Color32 {
        Color32::from_rgba_unmultiplied(14, 16, 22, (225.0 * self.bar_glass) as u8)
    }

    /// The control panel's.
    pub fn panel(&self) -> Color32 {
        if self.as_dock { self.dock() } else { self.on_panel(18, 20, 27, 246) }
    }

    /// Something on it as see-through as it is.
    pub fn on_panel(&self, r: u8, g: u8, b: u8, a: u8) -> Color32 {
        Color32::from_rgba_unmultiplied(r, g, b, (a as f32 * self.panel_glass).round() as u8)
    }

    /// Some built-in room, as set.
    pub fn room(&self, v: f32) -> f32 {
        v * self.space
    }
}

struct Cache {
    theme: Theme,
    checked: Instant,
    stamp: Option<SystemTime>,
    /// The wallpaper's accent, as many times taken (src/wall.rs).
    wall: u64,
}

static NOW: Mutex<Option<Cache>> = Mutex::new(None);

/// The theme now (read again when the config changes; cheap to call each
/// frame).
pub fn get() -> Theme {
    let mut c = NOW.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = c.as_ref().filter(|c| c.checked.elapsed() < Duration::from_millis(400)) {
        return c.theme;
    }
    let stamp = std::fs::metadata(crate::config::path()).and_then(|m| m.modified()).ok();
    let wall = crate::wall::accent().0;
    match c.as_mut() {
        Some(c) if c.stamp == stamp && c.wall == wall => {
            c.checked = Instant::now();
            c.theme
        }
        _ => {
            let theme = Theme::of(&Config::load());
            *c = Some(Cache { theme, checked: Instant::now(), stamp, wall });
            theme
        }
    }
}

/// Corners as set, before the shapes are made into meshes.
pub fn reshape(shapes: &mut [ClippedShape]) {
    let t = get();
    if (t.round - 1.0).abs() < 0.01 {
        return;
    }
    for s in shapes {
        round(&mut s.shape, t.round);
    }
}

fn round(s: &mut Shape, k: f32) {
    match s {
        Shape::Vec(v) => v.iter_mut().for_each(|s| round(s, k)),
        Shape::Rect(r) => {
            let most = (r.rect.width().min(r.rect.height()) / 2.0).clamp(0.0, 255.0);
            let c = &mut r.corner_radius;
            for v in [&mut c.nw, &mut c.ne, &mut c.sw, &mut c.se] {
                *v = (*v as f32 * k).min(most.max(*v as f32 * k.min(1.0))).round() as u8;
            }
        }
        _ => {}
    }
}

/// Colours as set, on the finished meshes.
pub fn recolor(prims: &mut [ClippedPrimitive]) {
    let t = get();
    // Chosen things see-through a little too, when the panels are.
    let fill = 0.25 + 0.75 * t.glass.powi(3);
    if t.colors == BASE && fill >= 0.999 {
        return;
    }
    for p in prims {
        let Primitive::Mesh(m) = &mut p.primitive else { continue };
        for v in &mut m.vertices {
            v.color = swap(v.color, &t.colors, fill);
        }
    }
}

/// One of the built-in colours (at any fade: premultiplied) made the chosen
/// one, at the same fade.
/// `fill`: how much the accent itself covers.
fn swap(c: Color32, to: &[Color32; 3], fill: f32) -> Color32 {
    let a = c.a() as u32;
    if a < 8 {
        return c;
    }
    let near = |x: u8, base: u8| (x as i32 - (base as u32 * a / 255) as i32).abs() <= 2;
    for (i, (b, t)) in BASE.iter().zip(to).enumerate() {
        if near(c.r(), b.r()) && near(c.g(), b.g()) && near(c.b(), b.b()) {
            let a = if i == 0 { (a as f32 * fill) as u32 } else { a };
            let f = |v: u8| (v as u32 * a / 255) as u8;
            return Color32::from_rgba_premultiplied(f(t.r()), f(t.g()), f(t.b()), a as u8);
        }
    }
    c
}

/// Hyprland's part of the look, as set: the blur under the shell's panels
/// (layer rules, made again each time; the control panel's own, so that its
/// dim backdrop is blurred only when asked), and the windows' corners in the
/// PC profile as round as the shell's.
/// Mice, touchpads and keys as set (those unset left to hyprland.lua); the
/// sticks' own mouse keeps its speed and its way of scrolling.
fn input_lua(cfg: &Config) -> String {
    let mut set = Vec::new();
    let mut pad = Vec::new();
    if let Some(s) = cfg.mouse_speed_hl {
        set.push(format!("sensitivity = {}", s.clamp(-1.0, 1.0)));
    }
    if let Some(n) = cfg.mouse_natural {
        set.push(format!("natural_scroll = {n}"));
    }
    if let Some(n) = cfg.numlock {
        set.push(format!("numlock_by_default = {n}"));
    }
    if let Some(d) = cfg.key_delay {
        set.push(format!("repeat_delay = {}", d.clamp(150, 1000)));
    }
    if let Some(r) = cfg.key_rate {
        set.push(format!("repeat_rate = {}", r.clamp(5, 60)));
    }
    if let Some(n) = cfg.touchpad_natural {
        pad.push(format!("natural_scroll = {n}"));
    }
    if let Some(t) = cfg.touchpad_tap {
        pad.push(format!("[\"tap-to-click\"] = {t}"));
    }
    if !pad.is_empty() {
        set.push(format!("touchpad = {{ {} }}", pad.join(", ")));
    }
    if set.is_empty() {
        return String::new();
    }
    format!(
        "hl.config({{ input = {{ {} }} }}); pcall(hl.device, {{ name = \"pad-shell-mouse\", sensitivity = 0, natural_scroll = false }})",
        set.join(", ")
    )
}

/// The windows' glow (Hyprland's shadow) as Lua.
fn glow(cfg: &Config, accent: egui::Color32) -> String {
    if !cfg.pc_glow {
        return "{ enabled = false }".into();
    }
    let c = if cfg.pc_glow_color == "dark" { egui::Color32::BLACK } else { accent };
    let strong = cfg.pc_glow_strength.clamp(0.05, 1.0);
    // Hyprland mixes in linear light: a tenth of a colour looks like a third
    // of it, and of black like nothing. What is set is what is to be seen.
    let seen = |a: f32| if c == egui::Color32::BLACK { 1.0 - (1.0 - a).powf(2.2) } else { a.powf(2.2) };
    let rgba = |a: f32| format!("rgba({:02x}{:02x}{:02x}{:02x})", c.r(), c.g(), c.b(), (seen(a) * 255.0).round().max(1.0) as u8);
    // The others': fainter by a third.
    format!(
        "{{ enabled = true, range = {}, render_power = 3, color = \"{}\", color_inactive = \"{}\" }}",
        cfg.pc_glow_size.clamp(1, 60),
        rgba(strong),
        rgba(strong * 0.65)
    )
}

/// The shell starts: nothing is known of what the one before it left.
pub fn begin() {
    let _ = crate::hypr::request_blocking(&format!("eval PS_OVER = {}", OVER.load(std::sync::atomic::Ordering::Relaxed)));
    apply_hypr();
}

/// Hyprland read its config again: our part has it all but what is over the
/// docks now.
pub fn again() {
    if OVER.load(std::sync::atomic::Ordering::Relaxed) {
        begin();
    }
}

/// How far the windows keep off the edges and the docks (the PC profile).
pub fn gap(cfg: &Config) -> f32 {
    let g = if cfg.pc_gaps_out >= 0 && crate::parts::set_by("general.gaps_out").is_none() { cfg.pc_gaps_out } else { crate::lenta::gaps().1 };
    g.clamp(0, 200) as f32
}

/// What the drawing has to know of the blurs. The settings' pages are a
/// process of their own: the shell itself learns it when the file changes.
pub fn blurs_known(cfg: &Config) {
    use std::sync::atomic::Ordering::Relaxed;
    let (bar, panel) = cfg.blurs();
    let glass = bar && cfg.blur_glass;
    BACKDROP.store(cfg.theme_backdrop_blur, Relaxed);
    // The panel's too, when it has one: not a second one over the docks',
    // smearing them along the joint. Over a full-screen window the shared
    // one is behind that window.
    PANEL_GLASS.store(glass && panel && !cfg.theme_backdrop_blur, Relaxed);
    crate::glass::set_panel(PANEL_GLASS.load(Relaxed) && !OVER.load(Relaxed));
    crate::glass::set_on(glass);
}

pub fn apply_hypr() {
    let cfg = Config::load();
    crate::pointer::apply(&cfg);
    let t = Theme::of(&cfg);
    let backdrop = cfg.theme_backdrop_blur;
    // More than the panel's dim backdrop ever covers by itself, less than
    // with the thinnest card on it.
    let panel_alpha = if backdrop { 0.05 } else { (crate::panel::BACKDROP_MOST as f32 + 7.0) / 255.0 };
    let (bar, panel) = cfg.blurs();
    // The docks' blur all in one layer under them (a test, src/glass.rs).
    let glass = bar && cfg.blur_glass;
    blurs_known(&cfg);
    let shared = PANEL_GLASS.load(std::sync::atomic::Ordering::Relaxed);
    let keys = cfg.osk_blurred();
    // Blurring what moves under them is the dearest part of a frame; the
    // wallpaper alone Hyprland keeps blurred.
    let light = cfg.saver_blur && crate::saver::sparing();
    let (bar, bar_over) = (bar && !glass, bar);
    let rounding = (WINDOW_ROUND * t.round).round() as i64;
    // The focused window's frame in the accent (frames show in the PC
    // profile only).
    let [a, ..] = t.colors;
    let rgba = |alpha: u8| format!("rgba({:02x}{:02x}{:02x}{alpha:02x})", a.r(), a.g(), a.b());
    let border = rgba(0xee);
    // Where the PC profile is: a soft glow round the windows, of the accent
    // or dark (stronger round the focused one), as the settings have it.
    let shadow = glow(&cfg, a);
    // The docks and what sticks to them blur only the wallpaper (`xray`):
    // with what is really under them each smears its neighbour's dark edge
    // into its own (a band along the joint), they come out darker than the
    // dock, and all flicker while the panel slides. Not over a full-screen
    // window (`over`). Cards on their own blur what is under them.
    let (mut own, mut docks) = (Vec::<&str>::new(), vec!["bar", "dash"]);
    for (names, stuck) in [(&["start"][..], t.start), (&["note"], t.notes), (&["list", "hint"], t.lists)] {
        if stuck.is_some() { docks.extend(names) } else { own.extend(names) }
    }
    let (own, docks) = (own.join("|"), docks.join("|"));
    // Hyprland blurs fully under each pixel above the threshold: the
    // rounded edges' half-see-through pixels would show the blur bare, a
    // ring of light specks. Only nearly as solid as the fill itself.
    let edge = |a: u8| (a as f32 / 255.0 * 0.85).clamp(0.2, 0.9);
    let (own_alpha, dock_alpha) = (edge(t.alpha(240)), edge(t.dock().a().min(t.alpha(240))));
    // Those that begin as a picture of the screen (`PS_STILL`) come at once:
    // the compositor would slide that picture in like a sheet.
    let lua = format!(
        "if PS_BLUR then PS_BLUR:set_enabled(false) end; \
         PS_BLUR = hl.layer_rule({{ name = \"pad-shell-blur\", match = {{ namespace = \"pad-shell-({own})\" }}, blur = true, xray = {light}, ignore_alpha = {own_alpha} }}); \
         PS_BLUR:set_enabled({blur}); \
         if PS_BLUR_KEYS then PS_BLUR_KEYS:set_enabled(false) end; \
         PS_BLUR_KEYS = hl.layer_rule({{ name = \"pad-shell-blur-keys\", match = {{ namespace = \"pad-shell-keyboard\" }}, blur = true, xray = {light}, ignore_alpha = 0.2 }}); \
         PS_BLUR_KEYS:set_enabled({keys}); \
         if PS_BLUR_BAR then PS_BLUR_BAR:set_enabled(false) end; \
         PS_BLUR_BAR = hl.layer_rule({{ name = \"pad-shell-blur-bar\", match = {{ namespace = \"pad-shell-({docks})\" }}, blur = true, xray = true, ignore_alpha = {dock_alpha} }}); \
         PS_BLUR_BAR:set_enabled({bar}); \
         if PS_GLASS then PS_GLASS:set_enabled(false) end; \
         PS_GLASS = hl.layer_rule({{ name = \"pad-shell-glass\", match = {{ namespace = \"pad-shell-glass\" }}, blur = true, xray = {light}, ignore_alpha = 0.008, order = 100, no_anim = true }}); \
         PS_GLASS:set_enabled({glass}); \
         if not PS_STILL then PS_STILL = hl.layer_rule({{ name = \"pad-shell-still\", match = {{ namespace = \"pad-shell-(shade|switcher)\" }}, no_anim = true }}) end; \
         if PS_BLUR_OVER then PS_BLUR_OVER:set_enabled(false) end; \
         PS_BLUR_OVER = hl.layer_rule({{ name = \"pad-shell-blur-over\", match = {{ namespace = \"pad-shell-({docks})\" }}, blur = true, xray = false, ignore_alpha = {dock_alpha} }}); \
         PS_BLUR_OVER:set_enabled({bar_over} and PS_OVER == true); \
         if PS_BLUR_PANEL then PS_BLUR_PANEL:set_enabled(false) end; \
         PS_BLUR_PANEL = hl.layer_rule({{ name = \"pad-shell-blur-panel\", match = {{ namespace = \"pad-shell-panel\" }}, blur = true, xray = {light}, ignore_alpha = {panel_alpha} }}); \
         PS_BLUR_PANEL:set_enabled({panel_any} and (not {shared} or PS_OVER == true)); \
         if PS_BLUR_PASS then PS_BLUR_PASS:set_enabled(false) end; \
         PS_BLUR_PASS = hl.layer_rule({{ name = \"pad-shell-blur-password\", match = {{ namespace = \"pad-shell-password\" }}, blur = true, xray = {light}, ignore_alpha = {panel_alpha} }}); \
         PS_BLUR_PASS:set_enabled({panel_any}); \
         hl.config({{ general = {{ col = {{ active_border = \"{border}\" }} }} }}); \
         if padshell then padshell.pc_close_launcher = {close}; padshell.layout_per_window = {layouts} end; \
         if padshell and padshell.desks then padshell.desks({tidy}, {keep_last}) end; \
         if padshell and padshell.canvas then padshell.canvas.set({canvas}, {sticky}, \"{shape}\") end; \
         if padshell and padshell.pc_look then \
         padshell.pc_look.rounding = {rounding}; padshell.pc_look.border_size = {border_size}; padshell.pc_look.shadow = {shadow}; \
         padshell.pc_look.inactive_opacity = {inactive}; padshell.pc_look.dim = {dim}; \
         {gaps}if padshell.look then padshell.look() end end; \
         hl.config({{ general = {{ resize_on_border = {resize} }}, animations = {{ enabled = {anim} }} }})",
        border_size = cfg.pc_border.clamp(0, 5),
        inactive = cfg.pc_inactive.clamp(0.5, 1.0),
        dim = cfg.pc_dim.clamp(0.0, 0.6),
        anim = cfg.anim,
        close = cfg.pc_close_launcher,
        resize = cfg.pc_resize,
        layouts = cfg.layout_per_window,
        tidy = cfg.desks_tidy,
        keep_last = cfg.desks_keep_last,
        canvas = cfg.pc_canvas,
        sticky = cfg.pc_canvas_sticky,
        shape = crate::config::shape(&cfg.pc_canvas_shape).0,
        gaps = [("gaps_in", cfg.pc_gaps_in), ("gaps_out", cfg.pc_gaps_out)]
            .iter()
            .filter(|g| g.1 >= 0)
            .map(|(k, v)| format!("padshell.pc_look.{k} = {}; ", (*v).min(200)))
            .collect::<String>(),
        blur = t.blur,
        glass = glass,
        panel_any = panel || backdrop,
    );
    crate::parts::save("look", &lua.replace("; ", "\n"));
    crate::parts::save("input", &input_lua(&cfg));
    // Only the shell knows it; the settings' process leaves it as it is.
    let over = if OVER.load(std::sync::atomic::Ordering::Relaxed) { "PS_OVER = true; " } else { "" };
    let lua = format!("eval {over}{}; {}", crate::parts::load("input"), crate::parts::load("look"));
    // Hyprland may be busy a moment (loading the shell's module at start).
    for left in (0..6).rev() {
        match crate::hypr::request_blocking(&lua) {
            Ok(r) if r.trim() == "ok" => return,
            Ok(r) if left == 0 => log::warn!("theme: hyprland: {}", r.trim()),
            Err(e) if left == 0 => log::warn!("theme: hyprland: {e:#}"),
            _ => std::thread::sleep(std::time::Duration::from_millis(400)),
        }
    }
}

/// Read the theme again at the next look: its settings changed.
pub fn forget() {
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The wallpaper's colour was taken anew: with the accent from it, the
/// theme now, Hyprland's frames and the docks drawn again.
pub fn wall_changed() {
    if Config::load().theme_accent != "wallpaper" {
        return;
    }
    forget();
    let _ = std::thread::Builder::new().name("theme-wall".into()).spawn(|| {
        apply_hypr();
        crate::bar::redraw();
        crate::dash::redraw();
    });
}

/// A full-screen window is under the bar's islands somewhere.
static OVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BACKDROP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The control panel's blur is the docks' one (src/glass.rs) where it can be.
static PANEL_GLASS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// All behind the open control panel is blurred.
pub fn backdrop_blur() -> bool {
    BACKDROP.load(std::sync::atomic::Ordering::Relaxed)
}

/// Over a full-screen window the docks blur what is under them, as it moves:
/// a game or a video, not the wallpaper behind it. There are no dock bars
/// there to smear into them. Told by the bar each time it lays itself out.
pub fn over(now: bool) {
    if OVER.swap(now, std::sync::atomic::Ordering::Relaxed) == now {
        return;
    }
    let on = now && Config::load().blurs().0;
    // Not on the bar's thread: Hyprland may take a moment.
    std::thread::spawn(move || {
        let mut lua = format!("PS_OVER = {now}; if PS_BLUR_OVER then PS_BLUR_OVER:set_enabled({on}) end");
        if PANEL_GLASS.load(std::sync::atomic::Ordering::Relaxed) {
            crate::glass::set_panel(!now);
            lua += &format!("; if PS_BLUR_PANEL then PS_BLUR_PANEL:set_enabled({now}) end");
        }
        if let Err(e) = crate::hypr::request_blocking(&format!("eval {lua}")) {
            log::warn!("theme: hyprland: {e:#}");
        }
    });
}

/// Windows' corners at 100 %, logical px: as the shell's small cards.
const WINDOW_ROUND: f32 = 14.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glow() {
        let mut cfg = Config::default();
        let blue = egui::Color32::from_rgb(0x40, 0x80, 0xff);
        assert_eq!(glow(&cfg, blue), "{ enabled = true, range = 9, render_power = 3, color = \"rgba(4080ff2a)\", color_inactive = \"rgba(4080ff10)\" }");
        cfg.pc_glow_color = "dark".into();
        assert!(glow(&cfg, blue).contains("rgba(000000b8)"));
        cfg.pc_glow = false;
        assert_eq!(glow(&cfg, blue), "{ enabled = false }");
    }

    #[test]
    fn input_left_alone_till_set() {
        let mut cfg = Config::default();
        assert_eq!(input_lua(&cfg), "");
        (cfg.mouse_speed_hl, cfg.touchpad_tap, cfg.key_rate) = (Some(-0.3), Some(false), Some(40));
        let lua = input_lua(&cfg);
        assert!(lua.contains("sensitivity = -0.3") && lua.contains("repeat_rate = 40") && lua.contains("touchpad = { [\"tap-to-click\"] = false }"), "{lua}");
        assert!(lua.contains("name = \"pad-shell-mouse\", sensitivity = 0"), "{lua}");
    }

    #[test]
    fn the_thinnest_panel_is_told_from_its_backdrop() {
        let most = crate::panel::BACKDROP_MOST as f32 / 255.0;
        let least = 1.0 - (1.0 - 225.0 * 0.3 / 255.0) * (1.0 - crate::panel::BACKDROP_SHEET as f32 / 255.0);
        assert!(least > most + 10.0 / 255.0);
    }

    #[test]
    fn the_blue_at_any_fade_is_swapped() {
        let to = [Color32::from_rgb(200, 0, 0), Color32::WHITE, Color32::BLACK];
        assert_eq!(swap(BASE[0], &to, 1.0), Color32::from_rgb(200, 0, 0));
        let half = BASE[0].gamma_multiply(0.5);
        let got = swap(half, &to, 1.0);
        assert_eq!(got.a(), half.a());
        assert!((got.r() as i32 - 100).abs() <= 1 && got.g() == 0);
        // Others stay.
        assert_eq!(swap(Color32::from_rgb(232, 234, 240), &to, 1.0), Color32::from_rgb(232, 234, 240));
        // The accent itself see-through as asked.
        assert_eq!(swap(BASE[0], &to, 0.5).a(), 127);
    }

    #[test]
    fn corners_scale_but_stay_inside() {
        let mut s = Shape::rect_filled(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40.0, 20.0)), 8.0, Color32::RED);
        round(&mut s, 2.0);
        let Shape::Rect(r) = &s else { panic!() };
        assert_eq!(r.corner_radius.nw, 10);
        round(&mut s, 0.0);
        let Shape::Rect(r) = &s else { panic!() };
        assert_eq!(r.corner_radius.nw, 0);
    }
}
