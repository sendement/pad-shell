//! The dock bar: clock, battery, TDP, Bluetooth gear and the pad's mode
//! along an edge of each monitor. Big in the game profile, small in the PC
//! one; windows keep clear of it. Over full-screen windows only "islands"
//! show: the items chosen for that, each on its own, not clickable. One
//! flows into the other, and so do its sizes: a monitor has one surface,
//! big enough for all of that, and the bar moves within it.
//!
//! Two threads: one gathers (sysfs, UPower, Hyprland's events), one draws
//! (egui on layer-shell surfaces).

use crate::config::{Align, BarSide, Config};
use crate::edge::{self, Corners};
use crate::cards::Card;
use crate::link::Way;
use crate::popup::{self, Which};
use crate::{notes, tray};
use crate::switcher::{Gl, init_egl};
use egui::{Color32, FontId, Pos2, Rect, Stroke, pos2, vec2};
use khronos_egl as egl;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_touch,
    registry_handlers,
};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};
use wayland_client::globals::registry_queue_init;
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Proxy, QueueHandle, Dispatch, delegate_noop};

/// What the pad does now, for the bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PadMode {
    /// Programs get it.
    #[default]
    Games,
    /// Stick modes (Xbox + R3).
    Sticks,
    /// PC layout.
    Desk,
}

pub enum Cmd {
    /// The virtual finger hovers over it.
    Hover(crate::hover::Hover),
    Mode(PadMode),
    Data(Data),
    /// The notifications or the tray changed.
    Own,
    /// The control panel draws the dock of this monitor (`cover`).
    Cover(Option<String>),
    /// The keyboard walks the dock of this monitor (src/docks.rs).
    Walk(Option<String>),
    /// On the gestures' strip (src/edges.rs) over its outermost pixels.
    Edge(String, crate::dash::Touch),
}

/// The bar's items: id, words (for settings).
pub const ITEMS: &[(&str, &str, &str)] = &[
    ("start", "Apps menu", "Меню приложений"),
    ("spaces", "Workspaces", "Рабочие столы"),
    ("mode", "Pad mode", "Режим геймпада"),
    ("clock", "Clock", "Часы"),
    ("tray", "Background programs", "Лоток"),
    ("layout", "Keyboard layout", "Раскладка клавиатуры"),
    ("update", "System update (while it runs)", "Обновление системы (пока идёт)"),
    ("record", "Screen recording (while it runs)", "Запись экрана (пока идёт)"),
    ("notes", "Notifications", "Уведомления"),
    ("net", "Network", "Сеть"),
    ("devices", "Bluetooth gear", "Bluetooth-аксессуары"),
    ("tdp", "TDP", "TDP"),
    ("battery", "Battery", "Батарея"),
    ("panel", "Control panel button", "Кнопка панели управления"),
];

/// The panel's "pages" where the items are placed: by profile, and of the one
/// that is on (`dockedit`).
pub const EDIT_PC: &str = "dock_edit_pc";
pub const EDIT_GAME: &str = "dock_edit_game";
pub const EDIT: &str = "dock_edit";

/// Items to click: not on the game profile's dock until put there.
pub const FOR_MOUSE: [&str; 5] = ["tray", "layout", "start", "spaces", "panel"];

/// What a click on the dock does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    /// Unfolds a list of the popups'.
    Pop(Which),
    Start,
    /// The page of the update that runs.
    Update,
    /// Stops the recording.
    Record,
    Panel,
    /// The next keyboard layout.
    Layout,
    /// The Wi-Fi page.
    Net,
    /// One workspace's dot, and the dots all (the wheel there).
    Space(i64),
    Spaces,
    /// A third of it, under all of these: the wheel and drags (`ZONES`).
    Zone(usize),
}

/// What a third of the dock does: id, words.
pub const ZONES: &[(&str, &str, &str)] = &[
    ("none", "Nothing", "Ничего"),
    ("volume", "Volume", "Громкость"),
    ("light", "Brightness", "Яркость"),
    ("spaces", "Workspaces", "Рабочие столы"),
    ("tracks", "Tracks", "Треки"),
    ("mic", "Microphone", "Микрофон"),
];

/// A press on the dock: a click, unless it goes along.
struct Drag {
    /// The finger (`None`: the mouse).
    id: Option<i32>,
    surface: wl_surface::WlSurface,
    start: f64,
    /// Up to here it is done.
    done: f64,
    moved: bool,
    zone: Option<usize>,
}

/// So far a press is a click, logical px at a dock's zoom of 1.
const SLIP: f64 = 10.0;
/// Along so much of the dock a level goes from nothing to all.
const WHOLE: f64 = 320.0;
/// A workspace or a track by so much.
const LEAF: f64 = 90.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// UPower's kind: "gaming-input", "headset", "headphones", "mouse", "keyboard"…
    pub kind: String,
    pub name: String,
    pub pct: u8,
    /// Earbuds that come as two devices: the other one's charge, and
    /// whether the two are known as left (this) and right.
    pub pair: Option<(u8, bool)>,
}

/// A workspace on the dock.
#[derive(Debug, Clone, PartialEq)]
pub struct Space {
    pub id: i64,
    pub empty: bool,
    /// The icon of the program used last there (only if icons are shown).
    pub pic: Option<crate::icons::Pic>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mon {
    pub name: String,
    pub ui: f32,
    /// The zoom of what its items open.
    pub card: f32,
    /// Pixels to a logical one.
    pub scale: f32,
    /// A full-screen window is in front.
    pub fullscreen: bool,
    /// Its workspaces in a row (src/desks.rs), and the one shown.
    pub spaces: Vec<Space>,
    pub active: i64,
    /// There are windows on the hidden desk; it is over this monitor's.
    pub hidden: bool,
    pub hidden_on: bool,
    /// Its profile is the game one.
    pub game: bool,
}

/// Everything shown, gathered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Data {
    /// Percent, charging, watts.
    pub battery: Option<(u8, bool)>,
    /// The sustained power limit, W.
    pub tdp: Option<u32>,
    /// What the chip takes now, W (asked for only when shown).
    pub draw: Option<u32>,
    /// The saver is on.
    pub saver: bool,
    pub devices: Vec<Device>,
    pub net: crate::link::Link,
    /// Of the monitor in focus; a dock draws its own (see `at`).
    pub game_profile: bool,
    pub monitors: Vec<Mon>,
    /// The one in focus.
    pub focused: usize,
    /// The settings that shape the bar.
    pub on: bool,
    pub bottom: bool,
    /// The profiles' own: the PC one, the game one.
    pub sides: [BarSide; 2],
    pub islands: Vec<String>,
    /// Of the solid one, with the screen's edges.
    pub corners: Corners,
    pub round: f32,
    /// One bubble off the edges by `margin` points, not a strip.
    pub bubble: bool,
    pub margin: f32,
    /// What the windows keep off it by themselves (the PC profile), logical px.
    pub gap: f32,
    /// The workspaces' dots, times their size.
    pub spaces_size: f32,
    /// How they look, of `desks::STYLES`.
    pub spaces_style: String,
    /// What its thirds do (`ZONES`).
    pub zones: [String; 3],
    /// The clock: 12 hours, seconds, the date beside it.
    pub clock_12: bool,
    pub clock_secs: bool,
    pub clock_date: String,
    /// Do not disturb is on (by hand or by the clock).
    pub dnd: bool,
    /// The keyboards' layouts ("EN", "RU") and the one in use.
    pub layouts: Vec<String>,
    pub layout: usize,
    /// The update that runs: percent, and whether it asks something.
    pub update: Option<(u8, bool)>,
}

impl Data {
    /// As this monitor has it: the profile is its own.
    fn at(&self, m: &Mon) -> Data {
        Data { game_profile: m.game, ..self.clone() }
    }

    /// Its profile's own settings.
    fn side(&self) -> &BarSide {
        &self.sides[self.game_profile as usize]
    }

    /// How far it flares into the screen beyond itself, points of the
    /// monitor's zoom.
    fn flare(&self) -> f32 {
        if self.corners == Corners::Out && !self.bubble { self.round } else { 0.0 }
    }

    fn card(&self, output: &str) -> f32 {
        self.monitors.iter().find(|m| m.name == output).map_or(1.0, |m| m.card)
    }

    /// The dock's zoom on the monitor looked at: the menus have their own.
    fn zoom(&self) -> f32 {
        self.monitors.get(self.focused).map_or(1.0, |m| m.ui)
    }

    /// Off the edge, points of the bar's own zoom.
    fn off(&self) -> f32 {
        if self.bubble { self.margin.max(6.0) } else { 0.0 }
    }
}

/// All the items left to right: as set, then the rest as built in.
pub fn in_order(order: &[String]) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = order.iter().filter_map(|o| ITEMS.iter().find(|i| i.0 == o).map(|i| i.0)).collect();
    // One the list does not know: next to what it is built in after.
    for (i, (id, ..)) in ITEMS.iter().enumerate() {
        if !v.contains(id) {
            let at = i.checked_sub(1).and_then(|b| v.iter().position(|x| *x == ITEMS[b].0)).map_or(0, |b| b + 1);
            v.insert(at, id);
        }
    }
    v
}

/// Where an item goes till the user has put it somewhere.
pub fn home(id: &str) -> &'static str {
    match id {
        "mode" | "start" | "spaces" => "left",
        "clock" => "center",
        _ => "right",
    }
}

/// Left edges of the items in each part of the dock, the parts equal between
/// the `side`s of `w`. An item: how much of it is there, and its width.
/// Fuller than its part, one takes of the others' room; it pushes them.
fn lay(parts: &[(Align, Vec<(f32, f32)>)], w: f32, side: f32, between: f32) -> Vec<Vec<f32>> {
    let cell = (w - side * 2.0) / parts.len().max(1) as f32;
    // The width of each, and the gap it wants beside it.
    let size: Vec<(f32, f32)> = parts
        .iter()
        .map(|(_, items)| {
            let gap = between * items.iter().map(|i| i.0).fold(0.0, f32::max);
            ((items.iter().map(|(k, iw)| (iw + between) * k).sum::<f32>() - gap).max(0.0), gap)
        })
        .collect();
    let mut x: Vec<f32> = parts
        .iter()
        .zip(&size)
        .enumerate()
        .map(|(i, ((align, _), (all, _)))| {
            let left = side + cell * i as f32;
            match align {
                Align::Left => left,
                Align::Center => left + (cell - all) / 2.0,
                Align::Right => left + cell - all,
            }
        })
        .collect();
    let there: Vec<usize> = (0..parts.len()).filter(|i| size[*i].1 > 0.0).collect();
    let mut edge = w - side;
    for &i in there.iter().rev() {
        x[i] = x[i].min(edge - size[i].0);
        edge = x[i] - size[i].1;
    }
    let mut edge = side;
    for &i in &there {
        x[i] = x[i].max(edge);
        edge = x[i] + size[i].0 + size[i].1;
    }
    parts
        .iter()
        .zip(x)
        .map(|((_, items), mut x)| {
            items
                .iter()
                .map(|(k, iw)| {
                    let at = x;
                    x += (iw + between) * k;
                    at
                })
                .collect()
        })
        .collect()
}

/// What the bar shows now, for drawing it elsewhere too (the switcher).
static NOW: std::sync::Mutex<Option<(Data, PadMode)>> = std::sync::Mutex::new(None);

fn tell(data: &Data, mode: PadMode) {
    let before = strips();
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some((data.clone(), mode));
    if strips() != before {
        crate::dash::nudge();
    }
}

/// The dock's data as last gathered, and what the pad does.
pub fn now() -> Option<(Data, PadMode)> {
    NOW.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What the pad does, and whether the console profile is on.
pub fn state() -> (PadMode, bool) {
    match &*NOW.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((d, m)) => (*m, d.game_profile),
        None => (PadMode::Games, true),
    }
}

/// The dock on this monitor: 1 the bar, 0 islands (a full-screen window).
pub fn full_on(output: &str) -> f32 {
    match &*NOW.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((d, _)) if d.monitors.iter().any(|m| m.name == output && m.fullscreen) => 0.0,
        _ => 1.0,
    }
}

/// Fill in what [`paint_over`] shows with no bar running (for tests).
pub fn gather_once() {
    tell(&gather(devices()), PadMode::Games);
}

/// What the bar takes of the top and the bottom of the monitor looked at,
/// logical px.
pub fn strip() -> (f32, f32) {
    strip_of(|d| d.monitors.get(d.focused))
}

/// The same of this one.
pub fn strip_on(output: &str) -> (f32, f32) {
    strip_of(|d| d.monitors.iter().find(|m| m.name == output))
}

fn strip_of(of: impl Fn(&Data) -> Option<&Mon>) -> (f32, f32) {
    let now = NOW.lock().unwrap_or_else(|e| e.into_inner());
    let Some((d, _)) = now.as_ref().filter(|n| n.0.on) else { return (0.0, 0.0) };
    // As it is drawn: to a whole pixel.
    // As it is drawn: to a whole pixel, up the screen where it is half of one.
    let way = if d.bottom { -1.0 } else { 1.0 };
    let h = of(d).map_or_else(|| high(d, d.zoom()), |m| way * edge::whole(way * high(&d.at(m), m.ui), m.scale));
    if d.bottom { (0.0, h) } else { (h, 0.0) }
}

/// Of them all.
fn strips() -> Vec<(f32, f32)> {
    let names: Vec<String> = NOW.lock().unwrap_or_else(|e| e.into_inner()).iter().flat_map(|n| n.0.monitors.iter().map(|m| m.name.clone())).collect();
    names.iter().map(|n| strip_on(n)).collect()
}

/// Its strips on this monitor, and where what is between them joins something
/// (as [`joins`]). Nothing of it shows over a full-screen window: the bare
/// edges.
pub fn edges(output: &str) -> ((f32, f32), (bool, bool)) {
    let bare = full_on(output) < 1.0 && matches!(&*NOW.lock().unwrap_or_else(|e| e.into_inner()), Some((d, _)) if d.islands.is_empty());
    if bare { ((0.0, 0.0), (true, true)) } else { (strip_on(output), joins(output)) }
}

/// The bar's picture over something full-screen that hides the bar itself.
/// `z`: logical pixels to a point of `ui`;
/// `full`: 1 = the bar, 0 = islands, between = one turning into the other.
/// Returns how much of the bottom edge it takes, in points.
pub fn paint_over(ui: &mut egui::Ui, z: f32, full: f32, blur: Option<Blurred>) -> f32 {
    paint(ui, z, full, egui::Rangef::EVERYTHING, blur)
}

/// What is under the bar, blurred already: a texture and where on it is what
/// (`uv` of `screen`), and how much of it shows. For where the compositor
/// has nothing to blur: the overlay's own background.
#[derive(Clone, Copy)]
pub struct Blurred {
    pub tex: egui::TextureId,
    pub screen: Rect,
    pub uv: Rect,
    pub k: f32,
}

impl Blurred {
    /// Under these backs, as they are cut.
    fn under(&self, p: &egui::Painter, mut backs: Vec<egui::epaint::ClippedShape>) -> egui::Shape {
        crate::theme::reshape(&mut backs);
        let mut out = Vec::new();
        for prim in p.ctx().tessellate(backs, p.pixels_per_point()) {
            let egui::epaint::Primitive::Mesh(mut m) = prim.primitive else { continue };
            let most = m.vertices.iter().map(|v| v.color.a()).max().unwrap_or(0);
            if most == 0 {
                continue;
            }
            for v in &mut m.vertices {
                // Soft edges stay soft.
                v.color = Color32::from_white_alpha((v.color.a() as f32 / most as f32 * self.k * 255.0).round() as u8);
                v.uv = self.uv.min + (v.pos - self.screen.min) / self.screen.size() * self.uv.size();
            }
            m.texture_id = self.tex;
            out.push(egui::Shape::mesh(m));
        }
        egui::Shape::Vec(out)
    }
}

/// The layout, the headphones and the battery alone, in the upper right
/// corner: what the lock shows of the bar.
pub fn corner(p: &egui::Painter, screen: Rect, z: f32) {
    let Some((data, mode)) = NOW.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
    let ui = data.zoom() * 1.15 / z;
    let lk = Look { ui, pad: data.side().pad, round: 0.0, big: 0.0, mon: data.focused };
    let y = screen.top() + 26.0 * ui;
    let mut x = screen.right() - 22.0 * ui;
    for id in ["battery", "devices", "layout"] {
        let w = item(p, id, &data, mode, "", lk, 0.0, y, true);
        if w > 0.0 {
            x -= w;
            item(p, id, &data, mode, "", lk, x, y, false);
            x -= 16.0 * ui;
        }
    }
}

/// Does what lies between the docks' strips reach the top and the bottom of
/// this monitor with nothing between: the solid dock, or the screen's edge?
pub fn joins(output: &str) -> (bool, bool) {
    let full = full_on(output) >= 1.0;
    match &*NOW.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((d, _)) if d.on => {
            let ok = !d.bubble && full;
            if d.bottom { (true, ok) } else { (ok, true) }
        }
        _ => (true, true),
    }
}

/// The same with its flares only within `free` (across): the rest is for
/// something that joins it.
pub fn paint_beside(ui: &mut egui::Ui, z: f32, full: f32, free: egui::Rangef) -> f32 {
    paint(ui, z, full, free, None)
}

fn paint(ui: &mut egui::Ui, z: f32, full: f32, free: egui::Rangef, blur: Option<Blurred>) -> f32 {
    let Some((data, mode)) = NOW.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return 0.0 };
    if !data.on {
        return 0.0;
    }
    let screen = ui.max_rect();
    let ui_scale = data.zoom();
    let bar = height(&data, ui_scale);
    let lk = Look {
        ui: ui_scale * data.side().size / z,
        pad: data.side().pad,
        round: data.round * ui_scale / z,
        big: if data.game_profile { 1.0 } else { 0.0 },
        mon: data.focused,
    };
    let edge = if data.bottom { screen.bottom() } else { screen.top() };
    let how = How { full, show: 1.0, seen: None, free, blur };
    draw(ui.painter(), &data, mode, &clock(&data), lk, screen.width(), edge, &how, &mut Vec::new());
    if data.bottom { bar as f32 / z * full } else { 0.0 }
}

pub fn spawn() -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    {
        let tx = tx.clone();
        crate::hover::sink(&["pad-shell-bar"], move |h| {
            let _ = tx.send(Cmd::Hover(h));
        });
    }
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("bar".into()).spawn(move || {
        if let Err(e) = run(rx, &ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()??;
    let (a, b) = (std::sync::Mutex::new(tx.clone()), std::sync::Mutex::new(tx.clone()));
    let poke = |t: &std::sync::Mutex<channel::Sender<Cmd>>| {
        let _ = t.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Own);
    };
    notes::hear(move |_| poke(&a));
    tray::hear(move || poke(&b));
    let _ = COVER.set(std::sync::Mutex::new((None, tx.clone())));
    let gather = tx.clone();
    std::thread::Builder::new().name("bar-data".into()).spawn(move || gather_loop(gather))?;
    Ok(tx)
}

// ------------------------------------------------------------ gathering

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

pub fn battery() -> Option<(u8, bool)> {
    for e in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let p = e.path();
        let p = p.to_string_lossy();
        if read(&format!("{p}/type")).as_deref() != Some("Battery") || read(&format!("{p}/scope")).as_deref() == Some("Device") {
            continue;
        }
        let pct = read(&format!("{p}/capacity"))?.parse::<u8>().ok()?;
        let status = read(&format!("{p}/status")).unwrap_or_default();
        return Some((pct, status == "Charging" || status == "Full"));
    }
    None
}

/// The limit that holds. Not the driver's files alone: on an Ally one shows
/// no less than 7 W, the other what was written to it last.
fn tdp() -> Option<u32> {
    crate::power::find()?.told().map(|l| l.sustained)
}

/// What the chip (CPU and graphics in one) takes, as its graphics driver
/// says. A graphics card of its own is not it: that one has a limit to set.
pub fn drawn() -> Option<u32> {
    static AT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let watts = |p: &str| ["power1_average", "power1_input"].iter().find_map(|f| read(&format!("{p}/{f}"))?.parse::<u64>().ok());
    let at = match AT.get() {
        Some(p) => p.clone(),
        None => {
            let found = std::fs::read_dir("/sys/class/hwmon").ok()?.flatten().map(|e| e.path().to_string_lossy().into_owned()).find(|p| {
                read(&format!("{p}/name")).as_deref() == Some("amdgpu") && read(&format!("{p}/power1_cap")).is_none() && watts(p).is_some()
            })?;
            AT.get_or_init(|| found).clone()
        }
    };
    Some(((watts(&at)? + 500_000) / 1_000_000) as u32)
}

/// "7 W", "7 / 17 W", "17 W": whatever is known of those asked for.
fn watts(tdp: Option<u32>, draw: Option<u32>) -> Option<String> {
    match (draw, tdp) {
        (Some(d), Some(t)) => Some(format!("{d} / {t} Вт")),
        (Some(w), None) | (None, Some(w)) => Some(format!("{w} Вт")),
        (None, None) => None,
    }
}

/// Battery-powered gear UPower knows (Bluetooth headsets, pads, mice…).
fn devices() -> Vec<Device> {
    // For trying the looks: UPower's answer out of a file.
    let text = match std::env::var_os("PAD_SHELL_FAKE_UPOWER") {
        Some(f) => std::fs::read_to_string(f).unwrap_or_default(),
        None => {
            // Not `upower -d`: that asks for the critical action as well, and
            // each time the daemon complains of it in the journal.
            let ask = |args: &[&str]| std::process::Command::new("upower").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            let Ok(all) = ask(&["-e"]) else { return Vec::new() };
            let gear = all.lines().map(str::trim).filter(|p| p.starts_with('/') && !p.contains("/line_power_") && !p.contains("/battery_BAT") && !p.ends_with("/DisplayDevice"));
            gear.map(|p| format!("Device: {p}\n{}\n", ask(&["-i", p]).unwrap_or_default())).collect()
        }
    };
    let list = parse_devices(&text);
    pairs(list, |path| set_of(path))
}

/// A Bluetooth device's coordinated set (LE Audio earbuds: one per bud)
/// and its rank in it.
fn set_of(path: &str) -> Option<(String, u8)> {
    if !path.starts_with("/org/bluez/") {
        return None;
    }
    let out = std::process::Command::new("busctl").args(["--system", "get-property", "org.bluez", path, "org.bluez.Device1", "Sets"]).output().ok()?;
    parse_sets(&String::from_utf8_lossy(&out.stdout))
}

/// `a{oa{sv}} 1 "/org/bluez/hci0/set_1" 1 "Rank" y 2`
fn parse_sets(text: &str) -> Option<(String, u8)> {
    let mut w = text.split_whitespace();
    if w.next()? != "a{oa{sv}}" || w.next()? == "0" {
        return None;
    }
    let set = w.next()?.trim_matches('"').to_owned();
    let words: Vec<&str> = w.collect();
    let rank = words.windows(3).find(|t| t[0] == "\"Rank\"" && t[1] == "y").and_then(|t| t[2].parse().ok()).unwrap_or(0);
    Some((set, rank))
}

/// "Buds L", "Buds-R", "Buds (Left)": the name without its side, and the
/// side (true: left).
fn side(name: &str) -> Option<(String, bool)> {
    let n = name.trim();
    let low = n.to_lowercase();
    for (mark, left) in [("left", true), ("right", false), ("l", true), ("r", false)] {
        for (open, close) in [("(", ")"), ("[", "]"), ("", "")] {
            let tail = format!("{open}{mark}{close}");
            let Some(rest) = low.strip_suffix(&tail) else { continue };
            // A side is a word of its own: "Buds L", not "Pearl".
            let Some(sep) = rest.chars().last() else { continue };
            if !open.is_empty() || matches!(sep, ' ' | '-' | '_') {
                let base = n[..rest.len()].trim_end_matches([' ', '-', '_']).to_owned();
                return (!base.is_empty()).then_some((base, left));
            }
        }
    }
    None
}

/// Two devices of one pair of earbuds become one: by their Bluetooth set,
/// or by names that differ only in the side.
fn pairs(list: Vec<(Device, String)>, set_of: impl Fn(&str) -> Option<(String, u8)>) -> Vec<Device> {
    let ears = |d: &Device| matches!(d.kind.as_str(), "headset" | "headphones");
    let keys: Vec<Option<(String, u8, bool)>> = list
        .iter()
        .map(|(d, path)| {
            if !ears(d) {
                return None;
            }
            if let Some((set, rank)) = set_of(path) {
                return Some((format!("set {set}"), rank, false));
            }
            side(&d.name).map(|(base, left)| (format!("name {base}"), if left { 1 } else { 2 }, true))
        })
        .collect();
    let mut out = Vec::new();
    let mut used = vec![false; list.len()];
    for i in 0..list.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut d = list[i].0.clone();
        if let Some(k) = &keys[i]
            && let Some(j) = (i + 1..list.len()).find(|&j| !used[j] && keys[j].as_ref().is_some_and(|o| o.0 == k.0))
        {
            used[j] = true;
            let o = keys[j].as_ref().expect("found by it");
            let (first, second) = if k.1 <= o.1 { (&list[i].0, &list[j].0) } else { (&list[j].0, &list[i].0) };
            let sides = k.2 && o.2 && k.1 != o.1;
            d = Device {
                name: if sides { side(&first.name).map_or(first.name.clone(), |s| s.0) } else { first.name.clone() },
                pct: first.pct,
                pair: Some((second.pct, sides)),
                ..first.clone()
            };
        }
        out.push(d);
    }
    out
}

fn parse_devices(text: &str) -> Vec<(Device, String)> {
    let mut list = Vec::new();
    for block in text.split("\nDevice: ").skip(0) {
        if block.contains("DisplayDevice") || block.contains("line_power") {
            continue;
        }
        let mut kind = None;
        let (mut name, mut pct, mut supply, mut path) = (String::new(), None, false, String::new());
        for line in block.lines().skip(1) {
            let t = line.trim();
            if line.starts_with("  ") && !line.starts_with("   ") && !t.contains(':') && !t.is_empty() {
                kind.get_or_insert(t.to_owned());
            } else if let Some(v) = t.strip_prefix("native-path:") {
                path = v.trim().to_owned();
            } else if let Some(v) = t.strip_prefix("model:") {
                name = v.trim().to_owned();
            } else if let Some(v) = t.strip_prefix("percentage:") {
                pct = v.trim().trim_end_matches('%').split(['.', ',']).next().and_then(|v| v.parse().ok());
            } else if t.starts_with("power supply:") && t.ends_with("yes") {
                supply = true;
            }
        }
        // The machine's own battery is shown apart.
        if supply {
            continue;
        }
        if let (Some(kind), Some(pct)) = (kind, pct) {
            list.push((Device { kind, name, pct, pair: None }, path));
        }
    }
    list
}

/// Monitors and whether a full-screen window is in front on each; which of
/// them is in focus.
fn monitors(cfg: &Config) -> (Vec<Mon>, usize) {
    let get = |what: &str| -> Option<serde_json::Value> {
        serde_json::from_str(&crate::hypr::request_blocking(&format!("j/{what}")).ok()?).ok()
    };
    let (Some(mons), Some(told)) = (get("monitors"), get("clients")) else { return (Vec::new(), 0) };
    let desks = crate::desks::list(&get("workspaces").unwrap_or_default(), &mons, cfg.desks_tidy);
    let icons = cfg.bar_spaces_style == "icons";
    let clients = told.as_array().cloned().unwrap_or_default();
    let focused = mons.as_array().and_then(|a| a.iter().position(|m| m["focused"] == true)).unwrap_or(0);
    let all = mons
        .as_array()
        .map(|a| {
            a.iter()
                .enumerate()
                .map(|(i, m)| {
                    let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
                    let ws = m["activeWorkspace"]["id"].as_i64();
                    let special = crate::hypr::ws_id(&m["specialWorkspace"]);
                    let fullscreen = clients.iter().any(|c| {
                        let w = crate::hypr::ws_id(&c["workspace"]);
                        (w == ws || (special.is_some() && w == special)) && c["fullscreen"].as_i64() == Some(2)
                    });
                    let name = m["name"].as_str().unwrap_or_default().to_owned();
                    let spaces = desks
                        .iter()
                        .filter(|d| d.mon == i)
                        .map(|d| Space {
                            id: d.id,
                            empty: d.empty,
                            pic: icons.then(|| crate::cards::wins_on(&told, d.id)).and_then(|w| crate::cards::icon(&w.first()?.class)),
                        })
                        .collect();
                    let game = crate::profile::of_monitor(m) != "pc";
                    Mon {
                        ui: crate::screen::ui(m, cfg, if game { "bar_size" } else { "bar_size_pc" }),
                        card: crate::screen::ui(m, cfg, "card_zoom") * cfg.size_of("card_zoom").clamp(0.5, 2.5),
                        name,
                        scale: f("scale").max(0.1) as f32,
                        fullscreen,
                        spaces,
                        active: ws.unwrap_or(0),
                        hidden: clients.iter().any(|c| crate::hypr::ws_id(&c["workspace"]).is_some_and(|i| i < 0)),
                        hidden_on: special.is_some(),
                        game,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    (all, focused)
}

fn gather(devices: Vec<Device>) -> Data {
    let cfg = Config::load();
    let draw = if cfg.bar_tdp == "limit" { None } else { drawn() };
    let (monitors, focused) = monitors(&cfg);
    let (layouts, layout) = keyboards().map_or((Vec::new(), 0), |k| (k.codes, k.on));
    Data {
        battery: battery(),
        tdp: tdp().filter(|_| cfg.bar_tdp != "draw" || draw.is_none()),
        draw,
        saver: crate::saver::on(),
        devices,
        net: crate::link::now(),
        game_profile: monitors.get(focused).is_none_or(|m| m.game),
        monitors,
        focused,
        on: cfg.bar,
        bottom: cfg.bar_edge == "bottom",
        sides: [cfg.bar_side(false), cfg.bar_side(true)],
        islands: cfg.bar_islands.clone(),
        corners: Corners::of(&cfg.bar_corners),
        round: cfg.edge_round.clamp(0.0, 60.0),
        bubble: cfg.bar_style == "bubble",
        margin: cfg.theme_margin.clamp(0.0, 60.0),
        gap: crate::theme::gap(&cfg),
        spaces_size: cfg.bar_spaces_size.clamp(0.5, 2.5),
        spaces_style: cfg.bar_spaces_style.clone(),
        zones: [&cfg.bar_zone_left, &cfg.bar_zone_mid, &cfg.bar_zone_right].map(Clone::clone),
        clock_12: cfg.clock_12,
        clock_secs: cfg.clock_secs,
        clock_date: cfg.clock_date.clone(),
        dnd: crate::dnd::shown(&cfg),
        layouts,
        layout,
        update: crate::updating::load().filter(|r| r.running()).map(|r| ((r.part() * 100.0) as u8, r.question.is_some())),
    }
}

/// The keyboard whose layout changed last: each has its own.
static TYPED_ON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

pub struct Keyboards {
    names: Vec<String>,
    pub codes: Vec<String>,
    /// As xkb names them: "us", "ru".
    pub xkb: Vec<String>,
    pub on: usize,
}

pub fn keyboards() -> Option<Keyboards> {
    let v: serde_json::Value = serde_json::from_str(&crate::hypr::request_blocking("j/devices").ok()?).ok()?;
    layouts_of(&v, &TYPED_ON.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The keyboards and the layouts they share; None with nothing to switch.
fn layouts_of(devices: &serde_json::Value, last: &str) -> Option<Keyboards> {
    // Virtual ones (our own types by a keymap of its own) are left alone.
    let all: Vec<(&str, &str, usize)> = devices["keyboards"]
        .as_array()?
        .iter()
        .filter_map(|k| Some((k["name"].as_str()?, k["layout"].as_str()?, k["active_layout_index"].as_u64()? as usize)))
        .filter(|k| !k.0.starts_with("hl-virtual"))
        .collect();
    let one = all.iter().find(|k| k.0 == last).or_else(|| all.iter().find(|k| k.2 > 0)).or(all.first())?;
    let codes: Vec<String> = one
        .1
        .split(',')
        .map(|c| match c.trim() {
            "us" | "gb" => "EN".to_owned(),
            c => c.chars().take(3).collect::<String>().to_uppercase(),
        })
        .collect();
    (codes.len() > 1).then(|| Keyboards {
        names: all.iter().filter(|k| k.1 == one.1).map(|k| k.0.to_owned()).collect(),
        xkb: one.1.split(',').map(|c| c.trim().to_owned()).collect(),
        on: one.2.min(codes.len() - 1),
        codes,
    })
}

/// The next layout, on all the keyboards alike; a chip "EN → RU" comes out
/// under the dock's item for a moment (at the bottom without one).
pub fn next_layout() {
    let Some(k) = keyboards() else { return };
    let to = (k.on + 1) % k.codes.len();
    to_layout(&k, to);
    let focused = crate::hypr::request_blocking("j/monitors")
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.as_array()?.iter().find(|m| m["focused"] == true)?["name"].as_str().map(str::to_owned));
    let at = focused.and_then(|f| LAYOUT_AT.lock().unwrap_or_else(|e| e.into_inner()).get(&f).cloned());
    let what = popup::Said::Layout(k.codes[k.on].clone(), k.codes[to].clone());
    popup::send(popup::Cmd::Hint { what, at });
}

/// Where the layout's item is on each monitor's dock, for its card.
static LAYOUT_AT: std::sync::Mutex<std::collections::BTreeMap<String, popup::Place>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// This layout (its number), on all the keyboards alike.
pub fn set_layout(to: usize) {
    if let Some(k) = keyboards().filter(|k| to < k.codes.len()) {
        to_layout(&k, to);
    }
}

fn to_layout(k: &Keyboards, to: usize) {
    crate::cards::forget(Card::Layout);
    let all: Vec<String> = k.names.iter().map(|n| format!("switchxkblayout {n} {to}")).collect();
    if let Err(e) = crate::hypr::request_blocking(&format!("[[BATCH]]{}", all.join(";"))) {
        log::warn!("dock: layout: {e:#}");
    }
    nudge();
}

static NUDGE: std::sync::OnceLock<std::sync::mpsc::Sender<()>> = std::sync::OnceLock::new();

static COVER: std::sync::OnceLock<std::sync::Mutex<(Option<String>, channel::Sender<Cmd>)>> = std::sync::OnceLock::new();

/// Draw again: the apps dock moved, and the corners are as it leaves them.
pub fn redraw() {
    if let Some(c) = COVER.get() {
        let _ = c.lock().unwrap_or_else(|e| e.into_inner()).1.send(Cmd::Own);
    }
}

/// The dock of this monitor is drawn by something over it: the one below
/// fades, or there would be two, one through the other.
pub fn cover(output: Option<&str>) {
    let Some(c) = COVER.get() else { return };
    let mut c = c.lock().unwrap_or_else(|e| e.into_inner());
    if c.0.as_deref() != output {
        c.0 = output.map(str::to_owned);
        let _ = c.1.send(Cmd::Cover(c.0.clone()));
    }
}

/// It is on this monitor, not under a full-screen window.
pub fn here(output: &str) -> bool {
    let g = NOW.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().is_some_and(|(d, _)| d.on && d.monitors.iter().any(|m| m.name == output && !m.fullscreen))
}

pub fn at_edge(output: &str, bottom: bool, t: crate::dash::Touch) {
    let ours = NOW.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|(d, _)| d.bottom == bottom);
    if let Some(c) = COVER.get().filter(|_| ours && here(output)) {
        let _ = c.lock().unwrap_or_else(|e| e.into_inner()).1.send(Cmd::Edge(output.to_owned(), t));
    }
}

pub fn walk(output: Option<String>) {
    if let Some(c) = COVER.get() {
        let _ = c.lock().unwrap_or_else(|e| e.into_inner()).1.send(Cmd::Walk(output));
    }
}

/// What the keyboard stops at, from left to right.
fn stops(hits: &[(Hit, Rect)]) -> Vec<(Hit, Rect)> {
    let dots = hits.iter().any(|h| matches!(h.0, Hit::Space(_)));
    let mut all: Vec<_> = hits.iter().filter(|h| !matches!(h.0, Hit::Zone(_)) && !(dots && h.0 == Hit::Spaces)).copied().collect();
    all.sort_by(|a, b| a.1.center().x.total_cmp(&b.1.center().x));
    all
}

/// The page with all that this one's list has, for the keyboard.
fn page_for(w: Which) -> &'static str {
    match w {
        Which::Tray | Which::App(_) => tray::PAGE,
        Which::Notes => notes::PAGE,
        Which::Card(Card::Clock) => crate::today::PAGE,
        Which::Card(Card::Battery | Card::Tdp) => "power",
        Which::Card(Card::Devices) => "bluetooth",
        Which::Card(Card::Net) => "wifi",
        Which::Card(Card::Layout) => "keyboard",
        Which::Card(Card::Mode | Card::Desk(_)) => "finger",
    }
}

/// What opens when it is pointed at.
fn shows(h: Hit) -> Option<Which> {
    match h {
        Hit::Pop(w) => Some(w),
        // A workspace's dot: what is open there.
        Hit::Space(ws) if ws > 0 => Some(Which::Card(Card::Desk(ws))),
        // A click goes on to the next; pointed at, the list.
        Hit::Layout => Some(Which::Card(Card::Layout)),
        Hit::Net => Some(Which::Card(Card::Net)),
        _ => None,
    }
}

/// Look at the monitors again now: one has another scale.
pub fn nudge() {
    if let Some(n) = NUDGE.get() {
        let _ = n.send(());
    }
}

/// Calls `f` whenever a file in one of the folders was written, while it
/// says so.
pub fn watch(dirs: impl Iterator<Item = std::path::PathBuf>, f: impl Fn() -> bool) -> std::io::Result<()> {
    watch_for(libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO, dirs, f)
}

/// The same for these inotify events.
pub fn watch_for(what: u32, dirs: impl Iterator<Item = std::path::PathBuf>, f: impl Fn() -> bool) -> std::io::Result<()> {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut news = unsafe { std::fs::File::from_raw_fd(fd) };
    for d in dirs {
        std::fs::create_dir_all(&d)?;
        let path = std::ffi::CString::new(d.as_os_str().as_bytes())?;
        if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), what) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    let mut buf = [0u8; 4096];
    while news.read(&mut buf)? > 0 && f() {}
    Ok(())
}

/// Gathers now and then, and at once when Hyprland's windows change.
fn gather_loop(tx: channel::Sender<Cmd>) {
    // Hyprland's events only wake us; what they mean is asked for again.
    let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
    let _ = NUDGE.set(wake_tx.clone());
    // So do the settings and the profile, when their files change.
    let files = wake_tx.clone();
    std::thread::Builder::new()
        .name("bar-files".into())
        .spawn(move || {
            let dirs = [crate::config::path().parent().map(std::path::Path::to_owned), Some(crate::profile::state_dir())];
            // The look may be what changed (the accent alone changes no
            // data): the theme read again and the dock drawn again too.
            let changed = || {
                crate::theme::forget();
                crate::theme::blurs_known(&Config::load());
                redraw();
                files.send(()).is_ok()
            };
            if let Err(e) = watch(dirs.into_iter().flatten(), changed) {
                log::warn!("dock: watching the settings: {e}");
            }
        })
        .ok();
    std::thread::Builder::new()
        .name("bar-events".into())
        .spawn(move || {
            use std::io::BufRead;
            loop {
                if let Ok(path) = crate::hypr::event_socket()
                    && let Ok(s) = std::os::unix::net::UnixStream::connect(path)
                {
                    for line in std::io::BufReader::new(s).lines() {
                        let Ok(line) = line else { break };
                        let (what, rest) = line.split_once(">>").unwrap_or((&line, ""));
                        if what == "activelayout"
                            && let Some((name, _)) = rest.split_once(',')
                            && !name.starts_with("hl-virtual")
                        {
                            *TYPED_ON.lock().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
                        }
                        if matches!(
                            what,
                            "fullscreen" | "workspacev2" | "createworkspacev2" | "destroyworkspacev2" | "changeworkspaceid" | "focusedmonv2" | "activespecialv2" | "monitoraddedv2"
                                | "monitorremovedv2" | "activelayout" | "closewindow" | "openwindow" | "movewindowv2"
                        ) && wake_tx.send(()).is_err()
                        {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
    crate::link::spawn(nudge);
    let mut last = Data::default();
    let mut devs: (Vec<Device>, Option<Instant>) = (Vec::new(), None);
    loop {
        if devs.1.is_none_or(|t| t.elapsed() >= Duration::from_secs(15)) {
            devs = (devices(), Some(Instant::now()));
        }
        let d = gather(devs.0.clone());
        if d != last {
            last = d.clone();
            if tx.send(Cmd::Data(d)).is_err() {
                return;
            }
        }
        // A window change, or every few seconds; several events at once
        // count as one.
        if wake_rx.recv_timeout(Duration::from_secs(3)).is_ok() {
            std::thread::sleep(Duration::from_millis(60));
            while wake_rx.try_recv().is_ok() {}
        }
    }
}

// ------------------------------------------------------------ drawing

/// How long a change takes, s.
const FLOW: f32 = 0.28;
/// How long the panel takes to come and go: the dock under it fades as fast.
const COVERS: f32 = crate::panel::SLIDE;

/// A number on its way to another.
#[derive(Clone, Copy, Debug)]
pub struct Flow {
    from: f32,
    pub to: f32,
    since: Instant,
}

impl Flow {
    pub fn at(v: f32) -> Flow {
        Flow { from: v, to: v, since: Instant::now() }
    }

    fn after(&self, t: f32) -> f32 {
        let t = (t / FLOW).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * t * t * (3.0 - 2.0 * t)
    }

    /// Where it is now if all of the way takes so long (no more than FLOW).
    fn within(&self, takes: f32) -> f32 {
        self.after(self.since.elapsed().as_secs_f32() * FLOW / takes)
    }

    pub fn now(&self) -> f32 {
        self.after(self.since.elapsed().as_secs_f32())
    }

    /// Turns on the way without a jump.
    pub fn go(&mut self, to: f32) {
        if self.to != to {
            *self = Flow { from: self.now(), to, since: Instant::now() };
        }
    }

    pub fn moving(&self) -> bool {
        self.from != self.to && self.since.elapsed().as_secs_f32() < FLOW
    }
}

/// How much of an item is there, and its width when it last had one.
struct Seen {
    k: Flow,
    width: f32,
}

struct Surf {
    output: String,
    /// The monitor's scale: so many pixels to a logical one, or the
    /// compositor would stretch it.
    scale: f64,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    viewport: Option<wp_viewport::WpViewport>,
    ui: f32,
    /// On the bottom edge.
    bottom: bool,
    layer: LayerSurface,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    configured: bool,
    frame_pending: bool,
    dirty: bool,
    /// What can be pointed at, as last drawn.
    hits: Vec<(Hit, Rect)>,
    /// 1 the bar, 0 islands.
    full: Flow,
    /// 1 the game profile's size, 0 the PC one's.
    big: Flow,
    /// The size from the settings.
    zoom: Flow,
    /// The room above and below its items.
    pad: Flow,
    /// 0: gone beyond the edge.
    show: Flow,
    /// 0: something over it draws it (`cover`).
    bare: Flow,
    seen: HashMap<String, Seen>,
    /// A full-screen window is in front.
    covered: bool,
    /// Above such windows now.
    over: bool,
    zone: u32,
    tall: u32,
    /// What the keyboard is on.
    walk: Option<Hit>,
}

impl Surf {
    /// Its size in real pixels.
    fn px(&self) -> (u32, u32) {
        let p = |v: u32| ((v as f64 * self.scale).round() as u32).max(1);
        (p(self.size.0), p(self.size.1))
    }

    fn fit(&mut self) {
        let (w, h) = self.px();
        if let Some(win) = &self.egl_window {
            win.resize(w as i32, h as i32, 0, 0);
        }
        if let Some(vp) = &self.viewport
            && self.size.0 > 0
        {
            vp.set_destination(self.size.0 as i32, self.size.1 as i32);
        }
        self.dirty = true;
    }

    fn moving(&self) -> bool {
        [&self.full, &self.big, &self.zoom, &self.pad, &self.show, &self.bare].iter().any(|f| f.moving()) || self.seen.values().any(|s| s.k.moving())
    }
}

struct Bar {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    mods: Modifiers,
    /// The last key.
    keyed: Instant,
    arrow: crate::arrow::Arrow,
    /// The icon the mouse is on.
    over: Option<Which>,
    /// The wheel turned over the workspaces' dots, not yet a step.
    wheeled: f64,
    /// Where the pointer is on the strip over it.
    edge_x: f64,
    drag: Option<Drag>,
    /// A track was changed: one flick of the wheel is one.
    track_at: Instant,
    compositor: CompositorState,
    layer_shell: LayerShell,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    surfs: Vec<Surf>,
    /// Something was in motion at the last frame: one more is due.
    flowing: bool,
    data: Data,
    mode: PadMode,
    /// The minute shown, to redraw the clock when it turns.
    minute: i64,
}

fn run(rx: channel::Channel<Cmd>, ok: &std::sync::mpsc::Sender<anyhow::Result<()>>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Bar>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let painter = egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok();
    let mut b = Bar {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        touch: None,
        pointer: None,
        keyboard: None,
        mods: Modifiers::default(),
        keyed: Instant::now(),
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        over: None,
        wheeled: 0.0,
        edge_x: 0.0,
        drag: None,
        track_at: Instant::now(),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        gl,
        painter,
        ctx: crate::osk::fonted(),
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        surfs: Vec::new(),
        flowing: false,
        data: Data::default(),
        mode: PadMode::Games,
        minute: -1,
    };
    let mut event_loop = EventLoop::<Bar>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, b: &mut Bar| {
            if let channel::Event::Msg(cmd) = ev {
                match cmd {
                    Cmd::Hover(h) => b.hovered(h),
                    Cmd::Mode(m) => {
                        b.mode = m;
                        tell(&b.data, m);
                        b.dirty_all();
                    }
                    Cmd::Own => b.dirty_all(),
                    Cmd::Walk(o) => b.walked(o),
                    Cmd::Edge(o, t) => b.edge(&o, t),
                    Cmd::Cover(o) => {
                        for s in &mut b.surfs {
                            s.bare.go(if o.as_ref() == Some(&s.output) { 0.0 } else { 1.0 });
                            s.dirty = true;
                        }
                    }
                    Cmd::Data(d) => {
                        b.data = d;
                        tell(&b.data, b.mode);
                        b.layout(&qh2);
                        b.dirty_all();
                    }
                }
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        // Woken as the next second begins: a clock with seconds steps evenly.
        let to_next: f64 = 1.0 - SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.subsec_nanos() as f64 / 1e9).unwrap_or(0.0);
        let wait = if b.flowing { Duration::from_millis(4) } else { Duration::from_secs_f64(to_next.clamp(0.01, 1.0) + 0.005) };
        event_loop.dispatch(Some(wait), &mut b)?;
        b.step(&qh);
        if b.surfs.iter().any(|s| s.walk.is_some()) && b.keyed.elapsed() >= crate::docks::IDLE {
            crate::docks::leave();
        }
        let m = now_tick(b.data.clock_secs);
        if m != b.minute {
            b.minute = m;
            b.dirty_all();
        }
        b.render(&qh);
        let _ = conn.flush();
    }
}

/// The minute now, or the second when the clock shows seconds.
fn now_tick(secs: bool) -> i64 {
    let s = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    if secs { s } else { s / 60 }
}

/// Local time now.
pub fn local() -> libc::tm {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    }
}

/// The clock as set: "14:05", "2:05 PM", "14:05:09", "Пн, 21 дек 14:05".
fn clock(d: &Data) -> String {
    clock_of(&local(), d.clock_12, d.clock_secs, &d.clock_date)
}

pub fn clock_of(tm: &libc::tm, h12: bool, secs: bool, date: &str) -> String {
    const DAYS: [&str; 7] = ["Вс", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"];
    const MONTHS: [&str; 12] = ["янв", "фев", "мар", "апр", "мая", "июн", "июл", "авг", "сен", "окт", "ноя", "дек"];
    let s = if secs { format!(":{:02}", tm.tm_sec) } else { String::new() };
    let time = if h12 {
        let h = match tm.tm_hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{h}:{:02}{s} {}", tm.tm_min, if tm.tm_hour < 12 { "AM" } else { "PM" })
    } else {
        format!("{:02}:{:02}{s}", tm.tm_hour, tm.tm_min)
    };
    let day = DAYS[tm.tm_wday.rem_euclid(7) as usize];
    let when = format!("{} {}", tm.tm_mday, MONTHS[tm.tm_mon.rem_euclid(12) as usize]);
    match date {
        "weekday" => format!("{day} {time}"),
        "date" => format!("{when} {time}"),
        "full" => format!("{day}, {when} {time}"),
        _ => time,
    }
}

/// Bar height, logical px, on a monitor of this zoom.
fn height(d: &Data, ui: f32) -> u32 {
    // A bubble as far from the windows as from the edge.
    high(d, ui).round() as u32
}

/// What it takes from the windows. A bubble's margin on their side is their
/// own gap, not one more beside it; only what that gap lacks is added.
fn taken(d: &Data, ui: f32) -> u32 {
    let spare = if d.game_profile { 0.0 } else { (d.off() * ui * d.side().size).min(d.gap) };
    (high(d, ui) - spare).round() as u32
}

/// The same as it is drawn: what lies against it leaves no gap.
fn high(d: &Data, ui: f32) -> f32 {
    let s = d.side();
    tall(if d.game_profile { 1.0 } else { 0.0 }, s.pad, ui * s.size) + 2.0 * d.off() * ui * s.size
}

/// The same on the way between the profiles.
fn tall(big: f32, pad: f32, ui: f32) -> f32 {
    (22.0 + 4.0 * big + 2.0 * pad) * ui
}

/// Islands lie a little lower than the bar, off the edge.
const OFF: f32 = 0.125;

impl Bar {
    fn dirty_all(&mut self) {
        for s in &mut self.surfs {
            s.dirty = true;
        }
    }

    /// Tell each monitor's bar what it is to become; make those missing.
    fn layout(&mut self, qh: &QueueHandle<Bar>) {
        let d = &self.data;
        crate::theme::over(d.on && d.monitors.iter().any(|m| m.fullscreen));
        let keep = |s: &Surf| d.monitors.iter().any(|m| m.name == s.output);
        let gl = &self.gl;
        self.surfs.retain_mut(|s| keep(s) || drop_egl(gl, s));
        for s in &mut self.surfs {
            let m = d.monitors.iter().find(|m| m.name == s.output).expect("kept");
            let own = &d.sides[m.game as usize];
            // The monitor's scale changed: ours makes up for it, so on the
            // glass it stays as it was.
            if (m.ui - s.ui).abs() > 0.001 {
                s.ui = m.ui;
                s.zoom = Flow::at(own.size);
                s.dirty = true;
            }
            // To the other edge: out here first, then in there (see `step`).
            let stays = d.on && s.bottom == d.bottom;
            s.show.go(if stays { 1.0 } else { 0.0 });
            s.big.go(if m.game { 1.0 } else { 0.0 });
            s.zoom.go(own.size);
            s.pad.go(own.pad);
            s.covered = m.fullscreen;
            s.full.go(if m.fullscreen { 0.0 } else { 1.0 });
            // Above full-screen windows before there is one: the compositor
            // hides what is under it at once, and the bar would blink. With
            // nothing to show there it goes under afterwards (see `step`), or
            // the window could not have the screen to itself.
            if !m.fullscreen || islands(d) {
                s.raise(true);
            }
            // Windows move to their new place by themselves, in their own
            // time: told once, not at every step.
            let zone = if stays { taken(&d.at(m), m.ui) } else { 0 };
            let tall = room(m.ui, m.scale, s.zoom.now().max(own.size), s.pad.now().max(own.pad), d);
            if zone != s.zone || tall > s.tall {
                s.zone = zone;
                s.tall = s.tall.max(tall);
                s.layer.set_exclusive_zone(zone as i32);
                s.layer.set_size(0, s.tall);
                s.layer.commit();
            }
        }
        if !d.on {
            return;
        }
        for m in &self.data.monitors {
            if self.surfs.iter().any(|s| s.output == m.name) {
                continue;
            }
            let out = self
                .outputs
                .outputs()
                .find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(m.name.as_str()));
            let Some(out) = out else { continue };
            let surface = self.compositor.create_surface(qh);
            if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
                surface.set_input_region(Some(region.wl_region()));
            }
            let over = !m.fullscreen || islands(&self.data);
            let kind = if over { Layer::Overlay } else { Layer::Top };
            let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
            let viewport = if frac.is_some() { self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ())) } else { None };
            let layer = self.layer_shell.create_layer_surface(qh, surface, kind, Some("pad-shell-bar".to_owned()), Some(&out));
            let edge = if self.data.bottom { Anchor::BOTTOM } else { Anchor::TOP };
            layer.set_anchor(edge | Anchor::LEFT | Anchor::RIGHT);
            let own = &self.data.sides[m.game as usize];
            let (zone, tall) = (taken(&self.data.at(m), m.ui), room(m.ui, m.scale, own.size, own.pad, &self.data));
            layer.set_size(0, tall);
            // Windows keep clear of the bar, also while it is islands: its
            // place stays taken, or they would be resized there and back.
            layer.set_exclusive_zone(zone as i32);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.commit();
            let mut show = Flow::at(0.0);
            show.go(1.0);
            self.surfs.push(Surf {
                output: m.name.clone(),
                scale: 1.0,
                frac,
                viewport,
                ui: m.ui,
                bottom: self.data.bottom,
                layer,
                egl_window: None,
                egl_surface: None,
                size: (0, tall),
                configured: false,
                frame_pending: false,
                dirty: true,
                hits: Vec::new(),
                full: Flow::at(if m.fullscreen { 0.0 } else { 1.0 }),
                big: Flow::at(if m.game { 1.0 } else { 0.0 }),
                zoom: Flow::at(own.size),
                pad: Flow::at(own.pad),
                show,
                bare: Flow::at(1.0),
                seen: HashMap::new(),
                covered: m.fullscreen,
                over,
                zone,
                tall,
                walk: None,
            });
        }
    }

    /// What is in motion, and what is to be done once it is there.
    fn step(&mut self, qh: &QueueHandle<Bar>) {
        let was = self.flowing;
        self.flowing = self.surfs.iter().any(Surf::moving);
        if self.flowing || was {
            self.dirty_all();
        }
        let mut gone = false;
        for s in self.surfs.iter_mut().filter(|s| !s.moving()) {
            gone |= s.show.to == 0.0;
            let mut changed = false;
            let over = !s.covered || islands(&self.data);
            if s.over != over {
                s.raise(over);
                changed = true;
            }
            let scale = self.data.monitors.iter().find(|m| m.name == s.output).map_or(1.0, |m| m.scale);
            let tall = room(s.ui, scale, s.zoom.to, s.pad.to, &self.data);
            if s.tall != tall && s.show.to > 0.0 {
                s.tall = tall;
                s.layer.set_size(0, tall);
                changed = true;
            }
            if changed {
                s.layer.commit();
            }
        }
        if gone {
            let gl = &self.gl;
            self.surfs.retain_mut(|s| s.show.to > 0.0 || s.moving() || drop_egl(gl, s));
            // On the other edge now, if that was why.
            self.layout(qh);
        }
    }

    fn render(&mut self, qh: &QueueHandle<Bar>) {
        let clock = clock(&self.data);
        for s in &mut self.surfs {
            if !s.dirty || !s.configured || s.frame_pending {
                continue;
            }
            let Some(surf) = s.egl_surface else { continue };
            if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
                continue;
            }
            let ((w, h), (pw, ph), ppp) = (s.size, s.px(), s.scale as f32);
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32))),
                max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
                ..Default::default()
            };
            raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
            let mon = self.data.monitors.iter().position(|m| m.name == s.output).unwrap_or(0);
            let own = self.data.monitors.get(mon).map(|m| self.data.at(m));
            let (data, mode) = (own.as_ref().unwrap_or(&self.data), self.mode);
            let lk = Look { ui: s.ui * s.zoom.now(), pad: s.pad.now(), round: self.data.round * s.ui, big: s.big.now(), mon };
            let mut hits = Vec::new();
            let (edge, full, show) = (if s.bottom { h as f32 } else { 0.0 }, s.full.now(), s.show.now());
            let bare = s.bare.within(COVERS);
            let seen = &mut s.seen;
            let first = seen.is_empty();
            PICS.with(|t| t.borrow_mut().turn());
            let free = crate::dash::bar_free(&s.output, 1.0).intersection(crate::stick::free(&s.output));
            let (mut out, backs) = crate::glass::record(|| self.ctx.run_ui(raw, |ui| {
                hits.clear();
                let p = ui.painter();
                // Items come and go by widths of their own.
                for (id, ..) in ITEMS {
                    let iw = item(p, id, data, mode, &clock, lk, 0.0, 0.0, true);
                    let here = iw > 0.0 && (data.side().items.iter().any(|i| i == id) || island(data, id));
                    let x = seen.entry((*id).to_owned()).or_insert_with(|| Seen { k: Flow::at(if first && here { 1.0 } else { 0.0 }), width: iw });
                    x.k.go(if here { 1.0 } else { 0.0 });
                    if iw > 0.0 {
                        x.width = iw;
                    }
                }
                let how = How { full, show, seen: Some(seen), free, blur: None };
                let mut p = p.clone();
                p.multiply_opacity(bare);
                draw(&p, data, mode, &clock, lk, w as f32, edge, &how, &mut hits);
                if let Some((_, r)) = s.walk.and_then(|w| hits.iter().find(|h| h.0 == w)) {
                    let r = r.shrink2(vec2(1.0, r.height() * 0.12));
                    p.rect_stroke(r, r.height() * 0.3, Stroke::new(2.0 * lk.ui, Color32::from_rgb(150, 190, 255)), egui::StrokeKind::Inside);
                }
            }));
            crate::glass::put("bar", &s.output, 1.0, backs);
            self.flowing |= s.seen.values().any(|s| s.k.moving());
            crate::theme::reshape(&mut out.shapes);
            crate::emoji::dress(&self.ctx, &mut out);
            let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
            crate::theme::recolor(&mut prims);
            if let Some(p) = &mut self.painter {
                egui_glow::painter::clear(&self.gl.gl, [pw, ph], [0.0, 0.0, 0.0, 0.0]);
                p.paint_and_update_textures([pw, ph], ppp, &prims, &mut out.textures_delta);
            }
            s.dirty = false;
            let wl = s.layer.wl_surface().clone();
            if s.hits != hits
                && let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor)
            {
                for (_, r) in &hits {
                    region.add(r.left() as i32, r.top() as i32, r.width().ceil() as i32, r.height().ceil() as i32);
                }
                wl.set_input_region(Some(region.wl_region()));
                crate::hover::region(
                    "pad-shell-bar",
                    &s.output,
                    hits.iter().map(|(_, r)| (true, [r.left() as i32, r.top() as i32, r.width().ceil() as i32, r.height().ceil() as i32])).collect(),
                );
                log::debug!("dock: {hits:?}");
                {
                    let mut at = LAYOUT_AT.lock().unwrap_or_else(|e| e.into_inner());
                    match hits.iter().find(|h| h.0 == Hit::Layout) {
                        Some((_, r)) => {
                            at.insert(s.output.clone(), popup::Place { output: s.output.clone(), ui: s.ui, card: self.data.card(&s.output), x: r.center().x, bottom: s.bottom });
                        }
                        None => {
                            at.remove(&s.output);
                        }
                    }
                }
                s.hits = hits;
            }
            wl.frame(qh, wl.clone());
            s.frame_pending = true;
            self.gl.swap(surf, None);
        }
    }
}

impl Surf {
    /// Above full-screen windows, or under them.
    fn raise(&mut self, over: bool) {
        if self.over != over {
            self.over = over;
            self.layer.set_layer(if over { Layer::Overlay } else { Layer::Top });
            self.layer.commit();
        }
    }
}

/// For `retain_mut`: false, it goes.
fn drop_egl(gl: &Gl, s: &mut Surf) -> bool {
    if let Some(e) = s.egl_surface.take() {
        let _ = gl.egl.destroy_surface(gl.display, e);
    }
    if let Some(v) = s.viewport.take() {
        v.destroy();
    }
    if let Some(f) = s.frac.take() {
        f.destroy();
    }
    false
}

/// Is there anything to show over full-screen windows?
fn islands(d: &Data) -> bool {
    d.islands.iter().any(|i| island(d, i))
}

/// Is this item one of them?
fn island(d: &Data, id: &str) -> bool {
    d.islands.iter().any(|i| i == id)
}

/// A workspace as drawn: its number (-1 the hidden desk), whether it is the
/// one shown, whether nothing is there, its place (to click).
struct Mark {
    id: i64,
    on: bool,
    empty: bool,
    r: Rect,
}

/// The workspaces from `x` (left edge) at mid-height `y`.
fn marks(d: &Data, lk: Look, x: f32, y: f32) -> Vec<Mark> {
    let Some(m) = d.monitors.get(lk.mon).or(d.monitors.first()) else { return Vec::new() };
    let fs = (14.0 + lk.big) * lk.ui;
    let r = fs * 0.28 * d.spaces_size;
    // Digits and icons fill the dock's height sooner than dots do.
    let side = fs * 1.35 * d.spaces_size.min(1.15 + 0.3 * lk.big);
    // Of one: its size, shown or not; and the room between them.
    let (size, gap): (fn(bool, f32, f32) -> egui::Vec2, f32) = match d.spaces_style.as_str() {
        "squares" => (|_, r, _| vec2(r * 2.2, r * 2.2), r * 1.2),
        "lines" => (|on, r, _| vec2(if on { r * 7.0 } else { r * 4.0 }, r * 0.95), r * 1.2),
        "numbers" => (|_, _, side| vec2(side, side), side * 0.12),
        "icons" => (|_, _, side| vec2(side * 1.1, side * 1.1), side * 0.15),
        _ => (|on, r, _| vec2(if on { r * 4.6 } else { r * 2.0 }, r * 2.0), r * 1.4),
    };
    let mut at = x;
    let mut out = Vec::new();
    let mut put = |id: i64, on: bool, empty: bool, size: egui::Vec2, gap: f32| {
        out.push(Mark { id, on, empty, r: Rect::from_min_size(pos2(at, y - size.y / 2.0), size) });
        at += size.x + gap;
    };
    if d.spaces_style == "count" {
        if let Some(s) = m.spaces.iter().find(|s| s.id == m.active) {
            let chars = count(m).chars().count() as f32;
            put(s.id, true, s.empty, vec2(side * 0.42 * chars, side), r);
        }
    } else {
        for s in &m.spaces {
            let on = s.id == m.active;
            put(s.id, on, s.empty, size(on, r, side), gap);
        }
    }
    // The hidden desk: a ring after them.
    if m.hidden {
        at += r * 0.8;
        out.push(Mark { id: -1, on: m.hidden_on, empty: false, r: Rect::from_min_size(pos2(at, y - r), vec2(r * 2.0, r * 2.0)) });
    }
    out
}

/// "2 / 5": the one shown by its place in the row.
fn count(m: &Mon) -> String {
    let i = m.spaces.iter().position(|s| s.id == m.active).map_or(0, |i| i + 1);
    format!("{i} / {}", m.spaces.len())
}

const SPACE_ON: Color32 = Color32::from_rgb(150, 190, 255);

fn paint_mark(p: &egui::Painter, d: &Data, m: &Mon, k: &Mark) {
    let (r, c) = (k.r, k.r.center());
    let col = match (k.on, k.empty) {
        (true, _) => SPACE_ON,
        (_, false) => Color32::from_white_alpha(130),
        (_, true) => Color32::from_white_alpha(80),
    };
    if k.id < 0 {
        let w = r.height() * 0.22;
        p.circle_stroke(c, r.height() / 2.0 - w / 2.0, Stroke::new(w, col));
        return;
    }
    let digits = |t: String, size: f32, col: Color32| {
        // By their own middle: a line's has room for tails below.
        let g = p.layout_no_wrap(t, FontId::proportional(size), col);
        p.galley(c - g.mesh_bounds.center().to_vec2(), g, col);
    };
    match d.spaces_style.as_str() {
        // Nothing there: an outline.
        "squares" if k.empty && !k.on => {
            let w = (r.height() * 0.16).max(1.0);
            p.rect_stroke(r, r.height() * 0.25, Stroke::new(w, col), egui::StrokeKind::Inside);
        }
        "squares" => {
            p.rect_filled(r, r.height() * 0.25, col);
        }
        "numbers" => {
            if k.on {
                p.rect_filled(r, r.height() * 0.3, SPACE_ON);
            }
            let ink = if k.on { Color32::from_rgb(20, 24, 34) } else if k.empty { Color32::from_white_alpha(95) } else { FG };
            digits(k.id.to_string(), r.height() * if k.id > 9 { 0.62 } else { 0.76 }, ink);
        }
        "count" => digits(count(m), r.height() * 0.76, FG),
        "icons" => {
            if k.on {
                p.rect_filled(r, r.height() * 0.28, Color32::from_white_alpha(38));
            }
            match m.spaces.iter().find(|s| s.id == k.id).and_then(|s| s.pic.as_ref()) {
                Some(pic) => PICS.with(|t| t.borrow_mut().paint(p, pic, r.shrink(r.width() * 0.13))),
                // Nothing there, or a program with no icon.
                None if k.empty => {
                    p.circle_filled(c, r.width() * 0.14, col);
                }
                None => digits(k.id.to_string(), r.height() * 0.68, FG),
            }
        }
        // Dots and lines.
        _ if k.empty && !k.on && d.spaces_style != "lines" => {
            let w = (r.height() * 0.2).max(1.0);
            p.circle_stroke(c, r.height() / 2.0 - w / 2.0, Stroke::new(w, col));
        }
        _ => pill(p, r, if k.empty && !k.on { Color32::from_white_alpha(50) } else { col }),
    }
}

thread_local! {
    /// The tray's pictures, for the thread that draws the dock.
    static PICS: std::cell::RefCell<crate::icons::Textures> = std::cell::RefCell::default();
}

/// The tray on the dock: each program that has something to say as its
/// own icon, then one for all (the quiet ones too).
fn tray_marks(lk: Look, x: f32, y: f32) -> Vec<(Hit, Rect, Option<tray::Item>)> {
    let fs = (14.0 + lk.big) * lk.ui;
    let side = fs * 1.3;
    let all = tray::list();
    let mut out = Vec::new();
    let mut at = x;
    for i in all.iter().filter(|i| !i.passive) {
        out.push((Hit::Pop(Which::App(tray::tag(&i.svc))), Rect::from_center_size(pos2(at + side / 2.0, y), vec2(side, side)), Some(i.clone())));
        at += side + fs * 0.45;
    }
    if all.iter().any(|i| i.passive) {
        out.push((Hit::Pop(Which::Tray), Rect::from_center_size(pos2(at + side / 2.0, y), vec2(side, side)), None));
    }
    out
}

/// How tall a surface must be for all that happens on it.
fn room(ui: f32, scale: f32, size: f32, pad: f32, d: &Data) -> u32 {
    let h = tall(1.0, pad, ui * size);
    // Islands lie lower; a flare hangs below.
    edge::fit((h + (h * 2.0 * OFF).max(d.flare() * ui) + 2.0 * d.off() * ui * size).ceil() as u32, scale, true)
}

#[derive(Clone, Copy)]
struct Look {
    /// The monitor's index in `Data::monitors`.
    mon: usize,
    ui: f32,
    /// Room above and below the items, points.
    pad: f32,
    /// The corners' radius, as drawn.
    round: f32,
    /// 1 the game profile's, 0 the PC one's.
    big: f32,
}

/// What state the bar is in.
struct How<'a> {
    /// 1 the bar, 0 islands.
    full: f32,
    /// 0 beyond the edge.
    show: f32,
    /// Items coming and going; `None`: each as it is.
    seen: Option<&'a HashMap<String, Seen>>,
    /// Where its flares may be, across.
    free: egui::Rangef,
    /// To be drawn under it.
    blur: Option<Blurred>,
}

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);

/// One item drawn from `x` (left edge) at mid-height `y`; its width.
fn item(p: &egui::Painter, id: &str, d: &Data, mode: PadMode, clock: &str, lk: Look, x: f32, y: f32, measure: bool) -> f32 {
    let fs = (14.0 + lk.big) * lk.ui;
    let icon = fs * 1.05;
    let gap = fs * 0.35;
    let font = FontId::proportional(fs);
    let text_w = |t: &str| p.layout_no_wrap(t.to_owned(), font.clone(), FG).size().x;
    let text = |t: &str, x: f32, c: Color32| {
        if !measure {
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, t, font.clone(), c);
        }
        text_w(t)
    };
    match id {
        "clock" => text(clock, x, FG),
        "start" => {
            if !measure {
                crate::panel::windows_icon(p, pos2(x + icon * 0.6, y), icon * 1.05, Color32::from_rgb(150, 190, 255));
            }
            icon * 1.2
        }
        "panel" => {
            if !measure {
                crate::panel::sliders_icon(p, pos2(x + icon * 0.6, y), icon * 1.05, FG);
            }
            icon * 1.2
        }
        "spaces" => {
            let all = marks(d, lk, x, y);
            let Some(m) = d.monitors.get(lk.mon).or(d.monitors.first()) else { return 0.0 };
            if m.spaces.len() < 2 && !m.hidden {
                return 0.0;
            }
            if !measure {
                for k in &all {
                    paint_mark(p, d, m, k);
                }
            }
            all.last().map_or(0.0, |l| l.r.right() - x)
        }
        "mode" => {
            // The pad's mode, of no pad.
            if !crate::devices::pad() {
                return 0.0;
            }
            let (words, col) = match mode {
                PadMode::Games => ("Игра", DIM),
                PadMode::Sticks => ("Стики", Color32::from_rgb(150, 190, 255)),
                PadMode::Desk => ("ПК", Color32::from_rgb(255, 200, 110)),
            };
            if !measure {
                pad_icon(p, pos2(x + icon * 0.65, y), icon, col);
            }
            icon * 1.3 + gap + text(words, x + icon * 1.3 + gap, col)
        }
        "tdp" => {
            let Some(t) = watts(d.tdp, d.draw) else { return 0.0 };
            // Room for two digits, or its neighbours would jump about.
            let room = match d.draw {
                Some(w) if w < 10 => text_w("0"),
                _ => 0.0,
            };
            room + text(&t, x + room, FG)
        }
        "layout" => {
            let Some(now) = d.layouts.get(d.layout) else { return 0.0 };
            // As wide for each, or its neighbours would jump about.
            let room = d.layouts.iter().map(|l| text_w(l)).fold(0.0, f32::max);
            text(now, x + (room - text_w(now)) / 2.0, FG);
            room
        }
        "tray" => {
            let all = tray_marks(lk, x, y);
            if !measure {
                for (h, r, item) in &all {
                    let c = r.center();
                    match item {
                        Some(i) => {
                            match &i.pic {
                                Some(pic) => PICS.with(|t| t.borrow_mut().paint(p, pic, r.shrink(r.width() * 0.08))),
                                None => {
                                    p.circle_filled(c, r.width() * 0.42, Color32::from_rgb(70, 90, 140));
                                    let first: String = i.name.chars().take(1).flat_map(char::to_uppercase).collect();
                                    p.text(c, egui::Align2::CENTER_CENTER, first, FontId::proportional(r.width() * 0.5), FG);
                                }
                            }
                            if i.alert {
                                p.circle_filled(r.right_top() + vec2(-r.width() * 0.12, r.width() * 0.12), r.width() * 0.16, Color32::from_rgb(255, 110, 100));
                            }
                        }
                        // The rest, quiet ones: all of them in a list.
                        None if *h == Hit::Pop(Which::Tray) => crate::panel::tray_icon(p, c, icon * 1.05, DIM),
                        None => {}
                    }
                }
            }
            all.last().map_or(0.0, |l| l.1.right() - x)
        }
        "update" => {
            let Some((pct, asks)) = d.update else { return 0.0 };
            let col = if asks { Color32::from_rgb(255, 200, 110) } else { Color32::from_rgb(150, 190, 255) };
            if !measure {
                update_icon(p, pos2(x + icon * 0.6, y), icon * 1.2, pct, col);
            }
            // As wide at any percent, or its neighbours would creep.
            text(&if asks { "?".to_owned() } else { format!("{pct} %") }, x + icon * 1.2 + gap * 0.7, col);
            icon * 1.2 + gap * 0.7 + text_w("00 %")
        }
        "record" => {
            let Some((secs, paused)) = crate::record::state() else { return 0.0 };
            let col = if paused { DIM } else { Color32::from_rgb(255, 96, 88) };
            if !measure {
                let c = pos2(x + icon * 0.5, y);
                if paused {
                    for k in [-1.0, 1.0] {
                        p.rect_filled(Rect::from_center_size(c + vec2(icon * 0.18 * k, 0.0), vec2(icon * 0.2, icon * 0.7)), icon * 0.06, col);
                    }
                } else {
                    crate::panel::record_icon(p, c, icon, col);
                }
            }
            let time = crate::record::words(secs);
            text(&time, x + icon + gap * 0.7, col);
            // As wide at any second.
            icon + gap * 0.7 + text_w(&time.replace(|c: char| c.is_ascii_digit(), "0"))
        }
        "notes" => {
            let n = notes::unread();
            // Do not disturb: the bell crossed out, there even with none new.
            if d.dnd {
                let c = pos2(x + icon * 0.5, y);
                if !measure {
                    crate::panel::bell_icon(p, c, icon * 1.1, DIM);
                    p.line_segment([c + vec2(-icon * 0.55, -icon * 0.55), c + vec2(icon * 0.55, icon * 0.55)], Stroke::new(icon * 0.11, DIM));
                }
                return if n == 0 { icon } else { icon + gap * 0.7 + text(&n.to_string(), x + icon + gap * 0.7, DIM) };
            }
            if n == 0 {
                return 0.0;
            }
            let col = Color32::from_rgb(150, 190, 255);
            if !measure {
                crate::panel::bell_icon(p, pos2(x + icon * 0.5, y), icon * 1.1, col);
            }
            icon + gap * 0.7 + text(&n.to_string(), x + icon + gap * 0.7, col)
        }
        "battery" => {
            let Some((pct, charging)) = d.battery else { return 0.0 };
            let col = match () {
                _ if d.saver && !charging => Color32::from_rgb(255, 200, 110),
                _ if pct <= 15 && !charging => Color32::from_rgb(255, 110, 100),
                _ => FG,
            };
            if !measure {
                battery_icon(p, pos2(x, y), icon, pct, charging, col);
            }
            icon * 1.5 + gap + text(&format!("{pct} %"), x + icon * 1.5 + gap, col)
        }
        "net" => {
            if d.net.way == Way::None {
                return 0.0;
            }
            if !measure {
                net_icon(p, pos2(x + icon * 0.6, y), icon, d.net);
            }
            icon * 1.2
        }
        "devices" => {
            let mut at = x;
            for (n, dev) in d.devices.iter().enumerate() {
                if n > 0 {
                    at += gap * 2.0;
                }
                let col = |pct: u8| if pct <= 15 { Color32::from_rgb(255, 110, 100) } else { FG };
                if !measure {
                    device_icon(p, pos2(at + icon * 0.6, y), icon, &dev.kind, DIM);
                }
                at += icon * 1.2 + gap * 0.6;
                // Each of a pair in its own colour: the one running out.
                match dev.pair {
                    Some((o, sides)) => {
                        let (a, b) = if sides { (format!("L {}", dev.pct), format!("  R {} %", o)) } else { (dev.pct.to_string(), format!(" · {o} %")) };
                        at += text(&a, at, col(dev.pct));
                        at += text(&b, at, col(o));
                    }
                    None => at += text(&format!("{} %", dev.pct), at, col(dev.pct)),
                }
            }
            at - x
        }
        _ => 0.0,
    }
}

/// What the dock leaves free at its ends.
fn sides(d: &Data, lk: Look) -> f32 {
    crate::theme::get().room(10.0) * lk.ui + d.off() * lk.ui + if d.bubble { tall(lk.big, lk.pad, lk.ui) * 0.3 } else { 0.0 }
}

/// Between its items.
fn between(lk: Look) -> f32 {
    crate::theme::get().room(14.0) * lk.ui
}

/// The items' own pictures, for where they are chosen.
pub fn mark(p: &egui::Painter, id: &str, c: Pos2, s: f32, col: Color32) {
    let st = Stroke::new((s * 0.09).max(1.0), col);
    match id {
        "start" => crate::panel::windows_icon(p, c, s, col),
        "panel" => crate::panel::sliders_icon(p, c, s, col),
        "spaces" => {
            pill(p, Rect::from_center_size(c - vec2(s * 0.3, 0.0), vec2(s * 0.5, s * 0.26)), col);
            for x in [0.17, 0.5] {
                p.circle_filled(c + vec2(x * s, 0.0), s * 0.13, col.gamma_multiply(0.6));
            }
        }
        "mode" => pad_icon(p, c, s * 0.85, col),
        "clock" => {
            p.circle_stroke(c, s * 0.42, st);
            p.add(egui::Shape::line(vec![c - vec2(0.0, s * 0.26), c, c + vec2(s * 0.18, s * 0.1)], st));
        }
        "tray" => {
            for (x, y) in [(-0.24, -0.24), (0.24, -0.24), (-0.24, 0.24), (0.24, 0.24)] {
                p.rect_stroke(Rect::from_center_size(c + vec2(x, y) * s, vec2(s * 0.3, s * 0.3)), s * 0.08, st, egui::StrokeKind::Middle);
            }
        }
        "layout" => {
            p.text(c, egui::Align2::CENTER_CENTER, "RU", FontId::proportional(s * 0.85), col);
        }
        "update" => update_icon(p, c, s, 60, col),
        "record" => crate::panel::record_icon(p, c, s, col),
        "notes" => {
            // A bell.
            let v = |x: f32, y: f32| c + vec2(x, y) * s;
            let mut pts = vec![v(-0.42, 0.24), v(-0.3, 0.08)];
            pts.extend((0..=10).map(|i| {
                let a = std::f32::consts::PI * (1.0 + i as f32 / 10.0);
                v(a.cos() * 0.3, a.sin() * 0.32 - 0.1)
            }));
            pts.extend([v(0.3, 0.08), v(0.42, 0.24)]);
            p.add(egui::Shape::closed_line(pts, st));
            p.circle_filled(v(0.0, 0.38), s * 0.09, col);
        }
        "net" => crate::panel::wifi_icon(p, c, s, col, 100),
        "devices" => device_icon(p, c, s, "headset", col),
        "tdp" => crate::panel::bolt_icon(p, c, s, col),
        "battery" => battery_icon(p, c - vec2(s * 0.68, 0.0), s, 70, false, col),
        _ => {}
    }
}

/// The dock while its items are being placed (`dockedit`).
pub struct Plan {
    d: Data,
    mode: PadMode,
    clock: String,
    lk: Look,
    w: f32,
    edge: f32,
    /// Its body, and the part of the screen's width that is divided.
    pub bar: Rect,
    pub from: f32,
    pub to: f32,
    pub gap: f32,
    pub bottom: bool,
    sizes: HashMap<&'static str, f32>,
}

impl Plan {
    /// That of this monitor, as this profile has it (`z`: logical pixels to
    /// a point); none: the dock is off.
    pub fn of(p: &egui::Painter, screen: Rect, z: f32, output: &str, game: bool) -> Option<Plan> {
        let (mut d, mode) = now()?;
        if !d.on {
            return None;
        }
        d.game_profile = game;
        if let Some(i) = d.monitors.iter().position(|m| m.name == output) {
            d.focused = i;
        }
        let zoom = d.zoom();
        let lk = Look { ui: zoom * d.side().size / z, pad: d.side().pad, round: d.round * zoom / z, big: if game { 1.0 } else { 0.0 }, mon: d.focused };
        let (w, h, mg) = (screen.width(), tall(lk.big, lk.pad, lk.ui), d.off() * lk.ui);
        let y = if d.bottom { screen.bottom() - mg - h / 2.0 } else { screen.top() + mg + h / 2.0 };
        let clock = clock(&d);
        let side = sides(&d, lk);
        let mut plan = Plan {
            bar: Rect::from_center_size(pos2(w / 2.0, y), vec2(w - mg * 2.0, h)),
            from: side,
            to: w - side,
            gap: between(lk),
            bottom: d.bottom,
            edge: if d.bottom { screen.bottom() } else { screen.top() },
            sizes: HashMap::new(),
            d,
            mode,
            clock,
            lk,
            w,
        };
        for (id, ..) in ITEMS {
            let iw = plan.item(p, id, 0.0, true);
            // Nothing to show at the moment: its picture stands for it.
            plan.sizes.insert(id, if iw > 0.0 { iw } else { plan.icon() * 1.4 });
        }
        Some(plan)
    }

    fn icon(&self) -> f32 {
        (14.0 + self.lk.big) * self.lk.ui * 1.05
    }

    fn item(&self, p: &egui::Painter, id: &str, x: f32, measure: bool) -> f32 {
        item(p, id, &self.d, self.mode, &self.clock, self.lk, x, self.bar.center().y, measure)
    }

    /// Its items so placed: left edge and width.
    pub fn lay(&self, side: &BarSide) -> Vec<(&'static str, f32, f32)> {
        let ids: Vec<_> = (0..side.count()).map(|n| side.group(n)).collect();
        let parts: Vec<_> = ids.iter().enumerate().map(|(n, g)| (side.align(n), g.iter().map(|i| (1.0, self.sizes[i])).collect())).collect();
        let at = lay(&parts, self.w, self.from, self.gap);
        ids.into_iter().flatten().zip(at.into_iter().flatten()).map(|(id, x)| (id, x, self.sizes[id])).collect()
    }

    /// Its back alone.
    pub fn back(&self, p: &egui::Painter) {
        let mut d = self.d.clone();
        for s in &mut d.sides {
            s.items.clear();
        }
        let how = How { full: 1.0, show: 1.0, seen: None, free: egui::Rangef::EVERYTHING, blur: None };
        draw(p, &d, self.mode, "", self.lk, self.w, self.edge, &how, &mut Vec::new());
    }

    pub fn paint(&self, p: &egui::Painter, id: &str, x: f32) {
        if self.item(p, id, x, true) > 0.0 {
            self.item(p, id, x, false);
        } else {
            mark(p, id, pos2(x + self.sizes.get(id).copied().unwrap_or(0.0) / 2.0, self.bar.center().y), self.icon(), DIM);
        }
    }
}

/// `w` wide, at the screen's edge `edge`.
#[allow(clippy::too_many_arguments)]
fn draw(p: &egui::Painter, d: &Data, mode: PadMode, clock: &str, lk: Look, w: f32, edge: f32, how: &How, hits: &mut Vec<(Hit, Rect)>) {
    let h = tall(lk.big, lk.pad, lk.ui);
    let flared = d.corners == Corners::Out && !d.bubble;
    let beyond = if flared { lk.round } else { 0.0 };
    // Into the screen from the edge.
    let into = if d.bottom { -1.0 } else { 1.0 };
    let out = (1.0 - how.show) * (h * 1.3 + beyond);
    // A bubble keeps off the edges.
    let mg = d.off() * lk.ui;
    let bar_out = out + (1.0 - how.full) * (h + mg + beyond);
    let bar_mid = edge + into * (h / 2.0 + mg - bar_out);
    let isl_mid = edge + into * (h * (0.5 + OFF) - out);
    let t = crate::theme::get();
    let (pad, gap) = (t.room(10.0) * lk.ui, between(lk));
    let own = d.side();
    let on_isl = |id: &str| island(d, id);
    // How much of it is there, and its width.
    let seen: Vec<(&str, f32, f32)> = ITEMS
        .iter()
        .map(|(id, ..)| match how.seen.and_then(|s| s.get(*id)) {
            Some(s) => (*id, s.k.now(), s.width),
            None => {
                let iw = item(p, id, d, mode, clock, lk, 0.0, 0.0, true);
                (*id, if iw > 0.0 { 1.0 } else { 0.0 }, iw)
            }
        })
        .collect();
    let of = |id: &str| seen.iter().find(|s| s.0 == id).map_or((0.0, 0.0), |s| (s.1, s.2));
    // One just taken off stays till it has faded.
    let going = |id: &str| how.seen.is_some() && !on_isl(id) && of(id).0 > 0.0;
    let on_bar = |id: &str| own.items.iter().any(|i| i == id) || going(id);
    // Where items go: each in its part, in the order of the items' list.
    // Left edges, with so much at the sides and between.
    let in_order = in_order(&own.order);
    let place = |has: &dyn Fn(&str) -> bool, side: f32, between: f32| -> HashMap<&str, f32> {
        let ids: Vec<Vec<&str>> = (0..own.count()).map(|n| in_order.iter().copied().filter(|id| has(id) && own.part_of(id) == n).collect()).collect();
        let parts: Vec<_> = ids.iter().enumerate().map(|(n, g)| (own.align(n), g.iter().map(|id| of(id)).collect())).collect();
        ids.into_iter().flatten().zip(lay(&parts, w, side, between).into_iter().flatten()).collect()
    };
    let bar = place(&on_bar, sides(d, lk), gap);
    let isl = place(&on_isl, pad + h * 0.45, h + gap * 0.5);
    if how.full > 0.0 {
        let fill = t.dock().gamma_multiply(how.full);
        let back = || {
            if d.bubble {
                let r = Rect::from_center_size(pos2(w / 2.0, bar_mid), vec2(w - mg * 2.0, h));
                crate::glass::filled(p, r, h / 2.0, fill);
                p.rect_stroke(r, h / 2.0, Stroke::new(1.0, Color32::from_white_alpha((28.0 * how.full) as u8)), egui::StrokeKind::Inside);
            } else {
                let r = edge::snap(p, Rect::from_center_size(pos2(w / 2.0, bar_mid), vec2(w, h)));
                let k = if d.corners == Corners::In { lk.round.min(h) } else { 0.0 };
                // Something stands in that corner: no gap between.
                let (a, b) = (if how.free.min > r.left() { 0.0 } else { k }, if how.free.max < r.right() { 0.0 } else { k });
                edge::body(p, r, if d.bottom { [a, b, 0.0, 0.0] } else { [0.0, 0.0, b, a] }, fill);
                if flared {
                    let y = if d.bottom { r.top() } else { r.bottom() };
                    let p = p.with_clip_rect(p.clip_rect().intersect(Rect::from_x_y_ranges(how.free, egui::Rangef::EVERYTHING)));
                    edge::flare(&p, pos2(r.left(), y), vec2(1.0, into), lk.round, fill);
                    edge::flare(&p, pos2(r.right(), y), vec2(-1.0, into), lk.round, fill);
                }
            }
        };
        match &how.blur {
            Some(b) => {
                let under = p.add(egui::Shape::Noop);
                let ((), backs) = crate::glass::keep(back);
                p.set(under, b.under(p, backs));
            }
            None => back(),
        }
    }
    for (id, k, iw) in &seen {
        let (a, x, y) = match (bar.get(id), isl.get(id)) {
            (Some(b), Some(i)) => (*k, i + (b - i) * how.full, isl_mid + (bar_mid + into * (bar_out - out) - isl_mid) * how.full),
            (Some(b), None) => (k * how.full, *b, bar_mid),
            (None, Some(i)) => (k * (1.0 - how.full), *i, isl_mid),
            (None, None) => continue,
        };
        if a <= 0.0 {
            continue;
        }
        let mut p = p.clone();
        p.multiply_opacity(a);
        if isl.contains_key(id) && how.full < 1.0 {
            // A pill of its own, off the edge.
            let mut p = p.clone();
            p.multiply_opacity(1.0 - how.full);
            let r = Rect::from_min_size(pos2(x - h * 0.45, y - h / 2.0), vec2(iw + h * 0.9, h));
            crate::glass::filled(&p, r, h / 2.0, crate::theme::get().back(10, 12, 18, 190));
            p.rect_stroke(r, h / 2.0, Stroke::new(1.0, Color32::from_white_alpha(28)), egui::StrokeKind::Inside);
        }
        item(&p, id, d, mode, clock, lk, x, y, false);
        // Islands lie over games: nothing there takes a touch.
        let which = match *id {
            "tray" => Hit::Pop(Which::Tray),
            "notes" => Hit::Pop(Which::Notes),
            "update" => Hit::Update,
            "record" => Hit::Record,
            // Cards when pointed at (src/cards.rs).
            "clock" => Hit::Pop(Which::Card(Card::Clock)),
            "battery" => Hit::Pop(Which::Card(Card::Battery)),
            "mode" => Hit::Pop(Which::Card(Card::Mode)),
            "tdp" => Hit::Pop(Which::Card(Card::Tdp)),
            "devices" => Hit::Pop(Which::Card(Card::Devices)),
            "start" => Hit::Start,
            "panel" => Hit::Panel,
            "layout" => Hit::Layout,
            "net" => Hit::Net,
            "spaces" => Hit::Spaces,
            _ => continue,
        };
        if how.full >= 1.0 && how.show >= 1.0 && *k >= 1.0 {
            // Each of the tray's icons its own.
            if *id == "tray" {
                for (hit, r, _) in tray_marks(lk, x, y) {
                    hits.push((hit, Rect::from_min_max(pos2(r.left() - 2.0, y - h / 2.0), pos2(r.right() + 2.0, y + h / 2.0))));
                }
                continue;
            }
            // Each dot first: what a click finds before the whole.
            if which == Hit::Spaces {
                for Mark { id: ws, r, .. } in marks(d, lk, x, y) {
                    hits.push((Hit::Space(ws), Rect::from_min_max(pos2(r.left() - 3.0, y - h / 2.0), pos2(r.right() + 3.0, y + h / 2.0))));
                }
            }
            hits.push((which, Rect::from_center_size(pos2(x + iw / 2.0, y), vec2(iw + gap, h))));
        }
    }
    if how.full >= 1.0 && how.show >= 1.0 {
        let r = Rect::from_center_size(pos2(w / 2.0, bar_mid), vec2(if d.bubble { w - mg * 2.0 } else { w }, h));
        for (i, z) in d.zones.iter().enumerate().filter(|(_, z)| !matches!(z.as_str(), "" | "none")) {
            debug_assert!(ZONES.iter().any(|k| k.0 == z));
            hits.push((Hit::Zone(i), Rect::from_min_size(pos2(r.left() + r.width() / 3.0 * i as f32, r.top()), vec2(r.width() / 3.0, h))));
        }
    }
}

/// An arrow down in a ring, the ring filled so far.
fn update_icon(p: &egui::Painter, c: egui::Pos2, s: f32, pct: u8, col: Color32) {
    let (r, w) = (s * 0.42, s * 0.09);
    p.circle_stroke(c, r, Stroke::new(w, col.gamma_multiply(0.3)));
    let end = pct.min(100) as f32 / 100.0;
    let n = (end * 40.0).ceil() as usize;
    if n > 0 {
        let at = |i: usize| c + r * egui::Vec2::angled(std::f32::consts::TAU * (end * i as f32 / n as f32 - 0.25));
        p.add(egui::Shape::line((0..=n).map(at).collect(), Stroke::new(w, col)));
    }
    let v = |x: f32, y: f32| c + vec2(x, y) * s;
    p.line_segment([v(0.0, -0.2), v(0.0, 0.17)], Stroke::new(w, col));
    p.add(egui::Shape::line(vec![v(-0.15, 0.03), v(0.0, 0.18), v(0.15, 0.03)], Stroke::new(w, col)));
}

/// Arcs by the strength, or a plug; crossed out: not connected; amber: no
/// internet behind it.
fn net_icon(p: &egui::Painter, c: Pos2, s: f32, net: crate::link::Link) {
    let col = if net.stuck { Color32::from_rgb(255, 200, 110) } else { FG };
    let wifi = |col, arcs: u8| crate::panel::wifi_icon(p, c, s, col, [10, 30, 60, 100][arcs.min(3) as usize]);
    match net.way {
        Way::None => {}
        Way::Wifi(n) => wifi(col, n),
        Way::Joining => wifi(DIM, 1),
        Way::Off | Way::Down => {
            wifi(DIM, 3);
            p.line_segment([c + vec2(-s * 0.5, -s * 0.5), c + vec2(s * 0.5, s * 0.5)], Stroke::new(s * 0.11, DIM));
        }
        Way::Wire => {
            // A plug: its body, two contacts, the cable.
            let st = Stroke::new((s * 0.11).max(1.3), col);
            let body = Rect::from_min_max(c + vec2(-s * 0.32, -s * 0.18), c + vec2(s * 0.32, s * 0.2));
            p.rect_stroke(body, s * 0.1, st, egui::StrokeKind::Middle);
            for x in [-0.15, 0.15] {
                p.line_segment([c + vec2(x * s, -s * 0.18), c + vec2(x * s, -s * 0.48)], st);
            }
            p.line_segment([c + vec2(0.0, s * 0.2), c + vec2(0.0, s * 0.5)], st);
        }
    }
    if net.stuck {
        // Beside the dot, where the arcs are not.
        let at = c + vec2(s * 0.42, s * 0.12);
        p.line_segment([at, at + vec2(0.0, s * 0.18)], Stroke::new((s * 0.12).max(1.4), col));
        p.circle_filled(at + vec2(0.0, s * 0.34), s * 0.07, col);
    }
}

/// A dot, or a dot drawn out, as one outline (a corner radius past half
/// the height leaves seams in such small rectangles).
pub fn pill(p: &egui::Painter, r: Rect, c: Color32) {
    let rad = r.height() / 2.0;
    let (a, b) = (pos2(r.left() + rad, r.center().y), pos2(r.right() - rad, r.center().y));
    if b.x - a.x < 0.5 {
        p.circle_filled(r.center(), rad, c);
        return;
    }
    const STEPS: usize = 12;
    let mut pts = Vec::with_capacity(STEPS * 2 + 2);
    for i in 0..=STEPS {
        let t = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / STEPS as f32;
        pts.push(b + vec2(t.cos(), t.sin()) * rad);
    }
    for i in 0..=STEPS {
        let t = std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / STEPS as f32;
        pts.push(a + vec2(t.cos(), t.sin()) * rad);
    }
    p.add(egui::Shape::convex_polygon(pts, c, Stroke::NONE));
}

pub fn battery_icon(p: &egui::Painter, at: Pos2, s: f32, pct: u8, charging: bool, col: Color32) {
    let body = Rect::from_min_size(pos2(at.x, at.y - s * 0.32), vec2(s * 1.3, s * 0.64));
    p.rect_stroke(body, s * 0.1, Stroke::new((s * 0.08).max(1.0), col), egui::StrokeKind::Inside);
    let nub = Rect::from_min_size(pos2(body.right(), at.y - s * 0.14), vec2(s * 0.1, s * 0.28));
    p.rect_filled(nub, s * 0.04, col);
    let inner = body.shrink(s * 0.13);
    let fill = Rect::from_min_size(inner.min, vec2(inner.width() * pct.min(100) as f32 / 100.0, inner.height()));
    p.rect_filled(fill, s * 0.04, col);
    if charging {
        let c = body.center();
        let z = s * 0.3;
        let bolt = vec![
            c + vec2(z * 0.15, -z * 1.1),
            c + vec2(-z * 0.55, z * 0.15),
            c + vec2(-z * 0.05, z * 0.15),
            c + vec2(-z * 0.15, z * 1.1),
            c + vec2(z * 0.55, -z * 0.15),
            c + vec2(z * 0.05, -z * 0.15),
        ];
        p.add(egui::Shape::convex_polygon(bolt[..3].to_vec(), Color32::from_rgb(255, 214, 90), Stroke::new(1.0, Color32::BLACK)));
        p.add(egui::Shape::convex_polygon(bolt[3..].to_vec(), Color32::from_rgb(255, 214, 90), Stroke::new(1.0, Color32::BLACK)));
    }
}

pub fn pad_icon(p: &egui::Painter, c: Pos2, s: f32, col: Color32) {
    let body = Rect::from_center_size(c, vec2(s * 1.25, s * 0.72));
    p.rect_stroke(body, s * 0.32, Stroke::new((s * 0.09).max(1.0), col), egui::StrokeKind::Inside);
    let r = s * 0.08;
    p.circle_filled(c + vec2(-s * 0.3, 0.0), r * 1.3, col);
    p.circle_filled(c + vec2(s * 0.27, -s * 0.07), r, col);
    p.circle_filled(c + vec2(s * 0.38, s * 0.08), r, col);
}

fn device_icon(p: &egui::Painter, c: Pos2, s: f32, kind: &str, col: Color32) {
    let st = Stroke::new((s * 0.09).max(1.0), col);
    match kind {
        "gaming-input" => pad_icon(p, c, s, col),
        "headset" | "headphones" | "audio" => {
            // A band over two cups.
            let r = s * 0.42;
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 16.0);
                    c + vec2(a.cos() * r, a.sin() * r + s * 0.08)
                })
                .collect();
            p.add(egui::Shape::line(pts, st));
            for sx in [-1.0, 1.0] {
                p.rect_filled(Rect::from_center_size(c + vec2(sx * r, s * 0.22), vec2(s * 0.2, s * 0.34)), s * 0.06, col);
            }
        }
        "mouse" => {
            p.rect_stroke(Rect::from_center_size(c, vec2(s * 0.55, s * 0.85)), s * 0.27, st, egui::StrokeKind::Inside);
            p.line_segment([c + vec2(0.0, -s * 0.38), c + vec2(0.0, -s * 0.12)], st);
        }
        "keyboard" => {
            p.rect_stroke(Rect::from_center_size(c, vec2(s * 1.1, s * 0.6)), s * 0.08, st, egui::StrokeKind::Inside);
            for i in 0..3 {
                p.circle_filled(c + vec2((i as f32 - 1.0) * s * 0.28, -s * 0.08), s * 0.05, col);
            }
            p.line_segment([c + vec2(-s * 0.25, s * 0.14), c + vec2(s * 0.25, s * 0.14)], st);
        }
        _ => {
            p.circle_stroke(c, s * 0.32, st);
        }
    }
}

impl CompositorHandler for Bar {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(s) = self.surfs.iter_mut().find(|s| s.layer.wl_surface() == surface) {
            s.frame_pending = false;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Bar {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    /// Hyprland may have told of it before it could be drawn on.
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.layout(qh);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Bar {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.surfs.retain(|s| &s.layer != layer);
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(s) = self.surfs.iter_mut().find(|s| &s.layer == layer) else { return };
        s.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        match &s.egl_window {
            Some(_) => {}
            None => {
                let (w, h) = s.px();
                let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), w as i32, h as i32) else { return };
                let surf = unsafe {
                    self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
                };
                let Ok(surf) = surf else { return };
                s.egl_window = Some(win);
                s.egl_surface = Some(surf);
                let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
                let _ = self.gl.egl.swap_interval(self.gl.display, 0);
            }
        }
        // It comes in from now, not from when it was asked for.
        if !s.configured {
            s.show.since = Instant::now();
        }
        s.configured = true;
        s.fit();
    }
}

impl ProvidesRegistryState for Bar {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Bar {
    fn icon_at(&self, surface: &wl_surface::WlSurface, x: f64) -> Option<(Hit, popup::Place)> {
        let s = self.surfs.iter().find(|s| s.layer.wl_surface() == surface)?;
        let (which, r) = s.hits.iter().find(|h| (h.1.left()..h.1.right()).contains(&(x as f32)))?;
        Some((*which, popup::Place { output: s.output.clone(), ui: s.ui, card: self.data.card(&s.output), x: r.center().x, bottom: s.bottom }))
    }

    /// A click or a tap on it.
    fn click(&self, h: Hit, output: &str) {
        use crate::chord::Action;
        // A tap leaves the focus where it was: what opens is to open here.
        if matches!(h, Hit::Start | Hit::Panel | Hit::Update | Hit::Net | Hit::Space(..0)) {
            let lua = format!("hl.dsp.focus({{ monitor = {} }})", crate::hypr::lua_str(output));
            let there = self.data.monitors.get(self.data.focused).is_some_and(|m| m.name == output);
            if !there && let Err(e) = crate::hypr::request_blocking(&format!("dispatch {lua}")) {
                log::warn!("dock: focus {output}: {e:#}");
            }
        }
        let a = match h {
            Hit::Start => Action::StartMenu,
            Hit::Panel => Action::QuickSettings,
            Hit::Update => Action::Panel(crate::updates::PAGE),
            Hit::Record => Action::Record,
            Hit::Net => Action::Panel("wifi"),
            Hit::Space(..0) => Action::Hidden,
            Hit::Space(ws) => Action::WsGo(ws),
            Hit::Layout => return next_layout(),
            Hit::Pop(_) | Hit::Spaces | Hit::Zone(_) => return,
        };
        crate::actions::ask(a);
    }

    /// The third of the dock there, and where a chip of it is to be.
    fn zone_at(&self, surface: &wl_surface::WlSurface, x: f64) -> Option<(usize, popup::Place)> {
        let s = self.surfs.iter().find(|s| s.layer.wl_surface() == surface)?;
        let z = s.hits.iter().find_map(|h| match h.0 {
            Hit::Zone(z) if (h.1.left()..h.1.right()).contains(&(x as f32)) => Some(z),
            _ => None,
        })?;
        Some((z, popup::Place { output: s.output.clone(), ui: s.ui, card: self.data.card(&s.output), x: x as f32, bottom: s.bottom }))
    }

    /// The wheel turned over a third (10: a step; more: up or to the right).
    fn turned(&mut self, zone: usize, at: popup::Place, by: f64) {
        use crate::quick::Level;
        let level = match self.data.zones[zone].as_str() {
            "volume" => Level::Speaker,
            "light" => Level::Brightness,
            "mic" => Level::Mic,
            // Down is on, as over the dots.
            "spaces" => return self.wheel(&at.output, -by),
            "tracks" => {
                self.wheeled += by;
                if self.wheeled.abs() >= 10.0 {
                    if self.track_at.elapsed() > Duration::from_millis(500) {
                        self.track_at = Instant::now();
                        crate::actions::ask(crate::chord::Action::Media(if self.wheeled < 0.0 { "next" } else { "prev" }));
                    }
                    self.wheeled = 0.0;
                }
                return;
            }
            _ => return,
        };
        // What opens when pointed at would be under the chip.
        popup::send(popup::Cmd::Hide);
        crate::osd::nudge(level, (by * 0.005) as f32, Some(at));
    }

    fn pressed(&mut self, id: Option<i32>, surface: &wl_surface::WlSurface, x: f64) {
        if self.drag.is_none() {
            let zone = self.zone_at(surface, x).map(|z| z.0);
            self.drag = Some(Drag { id, surface: surface.clone(), start: x, done: x, moved: false, zone });
        }
    }

    fn dragged(&mut self, id: Option<i32>, x: f64) {
        let Some(d) = self.drag.as_mut().filter(|d| d.id == id) else { return };
        let (Some(zone), surface, start) = (d.zone, d.surface.clone(), d.start) else { return };
        let Some((_, at)) = self.zone_at(&surface, start) else { return };
        let ui = (at.ui as f64).max(0.1);
        let Some(d) = self.drag.as_mut() else { return };
        if !d.moved {
            if (x - start).abs() < SLIP * ui {
                return;
            }
            (d.moved, d.done) = (true, x);
            self.wheeled = 0.0;
            return;
        }
        let what = self.data.zones[zone].clone();
        if matches!(what.as_str(), "spaces" | "tracks") {
            // Pulled along: what is at the right comes from there.
            let way = x - d.done;
            if way.abs() >= LEAF * ui {
                d.done = x;
                self.wheeled = 0.0;
                self.turned(zone, at, 10.0 * way.signum());
            }
        } else {
            let by = (x - d.done) / (WHOLE * ui);
            d.done = x;
            if by != 0.0 {
                self.turned(zone, at, by / 0.005);
            }
        }
    }

    /// Let go of: a click where it began, if it stayed there.
    fn released(&mut self, id: Option<i32>) {
        let Some(d) = self.drag.take_if(|d| d.id == id).filter(|d| !d.moved) else { return };
        match self.icon_at(&d.surface, d.start) {
            Some((Hit::Pop(which), at)) if id.is_some() => popup::send(popup::Cmd::Dock { which, at, tap: true }),
            Some((h, at)) => self.click(h, &at.output),
            None => {}
        }
    }

    /// The wheel over the dots: the next workspace that way, no further.
    fn wheel(&mut self, output: &str, by: f64) {
        self.wheeled += by;
        if self.wheeled.abs() < 10.0 {
            return;
        }
        let step = self.wheeled.signum() as i64;
        self.wheeled = 0.0;
        let Some(m) = self.data.monitors.iter().find(|m| m.name == output) else { return };
        let Some(i) = m.spaces.iter().position(|s| s.id == m.active) else { return };
        if let Some(to) = m.spaces.get((i as i64 + step).max(0) as usize).map(|s| s.id).filter(|&w| w != m.active) {
            crate::actions::ask(crate::chord::Action::WsGo(to));
        }
    }
}

impl TouchHandler for Bar {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        surface: wl_surface::WlSurface,
        id: i32,
        p: (f64, f64),
    ) {
        self.pressed(Some(id), &surface, p.0);
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        self.released(Some(id));
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        self.dragged(Some(id), p.0);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.drag = self.drag.take().filter(|d| d.id.is_none());
    }
}

impl PointerHandler for Bar {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        self.pointed(events);
    }
}

impl Bar {
    /// The virtual finger's hover (src/hover.rs), as the mouse's motion.
    fn hovered(&mut self, h: crate::hover::Hover) {
        if let Some(surface) = self.surfs.iter().find(|s| s.output == h.at.output).map(|s| s.layer.wl_surface().clone()) {
            self.pointed(&[h.event(&surface)]);
        }
    }

    /// The strip has the lowest or the topmost pixels, and the dock is as wide:
    /// what is done there is done to the item under it.
    fn edge(&mut self, output: &str, t: crate::dash::Touch) {
        use crate::dash::Touch;
        const LEFT: u32 = 0x110;
        let Some(surface) = self.surfs.iter().find(|s| s.output == output).map(|s| s.layer.wl_surface().clone()) else { return };
        let kind = match t {
            Touch::At(x) => {
                self.edge_x = x as f64;
                PointerEventKind::Motion { time: 0 }
            }
            Touch::Left => PointerEventKind::Leave { serial: 0 },
            Touch::Press => PointerEventKind::Press { time: 0, button: LEFT, serial: 0 },
            Touch::Release => PointerEventKind::Release { time: 0, button: LEFT, serial: 0 },
            Touch::Tap(x) => {
                self.pressed(Some(i32::MIN), &surface, x as f64);
                return self.released(Some(i32::MIN));
            }
            Touch::Cancel => {
                self.drag = None;
                return;
            }
        };
        self.pointed(&[PointerEvent { surface, position: (self.edge_x, 0.0), kind }]);
    }

    /// The keyboard comes to the dock of this monitor, or goes.
    fn walked(&mut self, to: Option<String>) {
        self.keyed = Instant::now();
        for s in &mut self.surfs {
            let mine = to.as_ref() == Some(&s.output);
            if !mine && s.walk.is_none() {
                continue;
            }
            s.walk = stops(&s.hits).first().map(|h| h.0).filter(|_| mine);
            s.dirty = true;
            s.layer.set_keyboard_interactivity(if s.walk.is_some() { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
            s.layer.commit();
        }
        if to.is_none() {
            popup::send(popup::Cmd::Hide);
        }
        self.peeped();
    }

    /// The card of what the keyboard is on, as under the mouse.
    fn peeped(&mut self) {
        let Some(s) = self.surfs.iter().find(|s| s.walk.is_some()) else { return };
        let on = s.walk.and_then(|w| Some((shows(w)?, s.hits.iter().find(|h| h.0 == w)?.1)));
        popup::send(match on {
            Some((which, r)) => popup::Cmd::Dock {
                which,
                at: popup::Place { output: s.output.clone(), ui: s.ui, card: self.data.card(&s.output), x: r.center().x, bottom: s.bottom },
                tap: false,
            },
            None => popup::Cmd::Hide,
        });
    }

    fn key(&mut self, conn: &Connection, k: Keysym) {
        let Some(i) = self.surfs.iter().position(|s| s.walk.is_some()) else { return };
        self.keyed = Instant::now();
        let s = &mut self.surfs[i];
        let all = stops(&s.hits);
        let at = all.iter().position(|h| Some(h.0) == s.walk).unwrap_or(0);
        let to = match k {
            Keysym::Left => crate::docks::step(at, all.len(), -1),
            Keysym::Right => crate::docks::step(at, all.len(), 1),
            Keysym::Home => 0,
            Keysym::End => all.len().saturating_sub(1),
            Keysym::Escape => return crate::docks::leave(),
            Keysym::Tab | Keysym::ISO_Left_Tab => return crate::docks::other(),
            Keysym::Return | Keysym::KP_Enter | Keysym::space | Keysym::Menu => {
                let (Some((h, _)), output) = (all.get(at).copied(), s.output.clone()) else { return };
                // Pressed once more, on to the next.
                if h == Hit::Layout && k != Keysym::Menu {
                    return self.click(h, &output);
                }
                // Hyprland gives nothing else the focus till it lets go.
                self.walked(None);
                crate::docks::leave();
                let _ = conn.flush();
                std::thread::sleep(Duration::from_millis(40));
                return match h {
                    Hit::Pop(w) => crate::actions::ask(crate::chord::Action::Panel(page_for(w))),
                    Hit::Layout => crate::actions::ask(crate::chord::Action::Panel(page_for(Which::Card(Card::Layout)))),
                    h => self.click(h, &output),
                };
            }
            _ => return,
        };
        s.walk = all.get(to).map(|h| h.0);
        s.dirty = true;
        crate::sfx::play(crate::sfx::Sound::Navigate);
        self.peeped();
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        const LEFT: u32 = 0x110;
        for e in events {
            // The mouse took over.
            if matches!(e.kind, PointerEventKind::Motion { .. } | PointerEventKind::Press { .. }) && self.surfs.iter().any(|s| s.walk.is_some()) {
                crate::docks::leave();
            }
            let at = self.icon_at(&e.surface, e.position.0);
            match e.kind {
                PointerEventKind::Press { button: LEFT, .. } => {
                    self.pressed(None, &e.surface, e.position.0);
                    continue;
                }
                PointerEventKind::Release { button: LEFT, .. } => {
                    self.released(None);
                    continue;
                }
                PointerEventKind::Motion { .. } if self.drag.as_ref().is_some_and(|d| d.id.is_none()) => {
                    self.dragged(None, e.position.0);
                    continue;
                }
                PointerEventKind::Axis { vertical, horizontal, .. } => {
                    let steps = |a: &smithay_client_toolkit::seat::pointer::AxisScroll| match (a.value120, a.discrete) {
                        (0, 0) => a.absolute,
                        (0, d) => d as f64 * 10.0,
                        (v, _) => v as f64 / 12.0,
                    };
                    let (v, h) = (steps(&vertical), steps(&horizontal));
                    if let Some((Hit::Space(_) | Hit::Spaces, place)) = &at {
                        self.wheel(&place.output.clone(), v);
                    } else if let Some((zone, place)) = self.zone_at(&e.surface, e.position.0) {
                        self.turned(zone, place, if v.abs() >= h.abs() { -v } else { h });
                    }
                    continue;
                }
                _ => {}
            }
            let on = match e.kind {
                PointerEventKind::Leave { .. } => None,
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => at.and_then(|(h, p)| Some((shows(h)?, p))),
                _ => continue,
            };
            let now = on.as_ref().map(|o| o.0);
            if now == self.over {
                continue;
            }
            self.over = now;
            popup::send(match on {
                Some((which, at)) => popup::Cmd::Dock { which, at, tap: false },
                None => popup::Cmd::Leave,
            });
        }
    }
}

impl KeyboardHandler for Bar {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, conn: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(conn, e.keysym);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        self.mods = m;
    }
}

impl SeatHandler for Bar {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch && self.touch.is_none() {
            self.touch = self.seats.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seats.get_keyboard(qh, &seat, None).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch
            && let Some(t) = self.touch.take()
        {
            t.release();
        }
        if cap == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
        if cap == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Bar {
    fn event(
        me: &mut Self,
        of: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            let Some(s) = me.surfs.iter_mut().find(|s| s.frac.as_ref() == Some(of)) else { return };
            s.scale = scale as f64 / 120.0;
            s.fit();
        }
    }
}

delegate_noop!(Bar: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Bar: ignore wp_viewporter::WpViewporter);
delegate_noop!(Bar: ignore wp_viewport::WpViewport);
delegate_compositor!(Bar);
delegate_output!(Bar);
delegate_layer!(Bar);
delegate_registry!(Bar);
delegate_seat!(Bar);
delegate_touch!(Bar);
delegate_pointer!(Bar);
delegate_keyboard!(Bar);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_stops_at_each_once() {
        let at = |x: f32| Rect::from_min_size(pos2(x, 0.0), vec2(10.0, 10.0));
        let h = [(Hit::Panel, at(90.0)), (Hit::Space(1), at(10.0)), (Hit::Space(2), at(20.0)), (Hit::Spaces, at(12.0)), (Hit::Start, at(0.0)), (Hit::Zone(0), at(5.0))];
        assert_eq!(stops(&h).iter().map(|h| h.0).collect::<Vec<_>>(), [Hit::Start, Hit::Space(1), Hit::Space(2), Hit::Panel]);
        // As a number alone, all of them are one.
        assert_eq!(stops(&h[3..5]).len(), 2);
    }

    #[test]
    fn the_clock_as_set() {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_mday, tm.tm_mon, tm.tm_wday) = (14, 5, 9, 21, 11, 1);
        assert_eq!(clock_of(&tm, false, false, "none"), "14:05");
        assert_eq!(clock_of(&tm, true, false, "none"), "2:05 PM");
        assert_eq!(clock_of(&tm, false, true, "none"), "14:05:09");
        assert_eq!(clock_of(&tm, false, false, "weekday"), "Пн 14:05");
        assert_eq!(clock_of(&tm, false, false, "date"), "21 дек 14:05");
        assert_eq!(clock_of(&tm, true, true, "full"), "Пн, 21 дек 2:05:09 PM");
        tm.tm_hour = 0;
        assert_eq!(clock_of(&tm, true, false, "none"), "12:05 AM");
    }

    #[test]
    fn power_words() {
        assert_eq!(watts(Some(17), None).as_deref(), Some("17 Вт"));
        assert_eq!(watts(None, Some(7)).as_deref(), Some("7 Вт"));
        assert_eq!(watts(Some(17), Some(7)).as_deref(), Some("7 / 17 Вт"));
        assert_eq!(watts(None, None), None);
    }

    #[test]
    fn a_change_turns_without_a_jump() {
        let mut f = Flow { from: 0.0, to: 1.0, since: Instant::now() - Duration::from_secs_f32(FLOW / 2.0) };
        let half = f.now();
        assert!((0.4..0.65).contains(&half));
        f.go(0.0);
        assert!((f.after(0.0) - half).abs() < 0.1);
        assert_eq!(f.after(FLOW), 0.0);
        assert!(!Flow::at(1.0).moving());
    }

    #[test]
    fn the_surface_has_room_for_both() {
        let side = |pad| BarSide { size: 1.2, pad, ..Default::default() };
        let mut d = Data { game_profile: true, sides: [side(0.0), side(0.0)], round: 20.0, ..Default::default() };
        let game = height(&d, 2.0);
        d.game_profile = false;
        assert!(height(&d, 2.0) < game);
        assert!(room(2.0, 1.0, 1.2, 0.0, &d) as f32 >= game as f32 * (1.0 + OFF));
        d.corners = Corners::Out;
        assert!(room(2.0, 1.0, 1.2, 0.0, &d) as f32 >= game as f32 + 40.0);
    }

    #[test]
    fn a_new_item_goes_by_its_neighbour() {
        let order: Vec<String> = ["spaces", "clock", "tray", "notes", "devices", "tdp", "battery", "start", "mode", "panel"].map(String::from).to_vec();
        let o = in_order(&order);
        assert_eq!(o[2..6], ["tray", "layout", "update", "record"]);
        assert_eq!(o.len(), ITEMS.len());
        assert_eq!(in_order(&[]), ITEMS.iter().map(|i| i.0).collect::<Vec<_>>());
    }

    #[test]
    fn three_parts_are_as_ever() {
        // Two on the left, one in the middle, two on the right.
        let parts = [(Align::Left, vec![(1.0, 20.0), (1.0, 30.0)]), (Align::Center, vec![(1.0, 60.0)]), (Align::Right, vec![(1.0, 40.0), (1.0, 50.0)])];
        assert_eq!(lay(&parts, 1000.0, 10.0, 14.0), [vec![10.0, 44.0], vec![470.0], vec![886.0, 940.0]]);
    }

    #[test]
    fn a_full_part_pushes_the_next() {
        let full = |a, iw| (a, vec![(1.0, iw)]);
        let at = lay(&[full(Align::Left, 300.0), full(Align::Center, 200.0), full(Align::Right, 50.0)], 620.0, 10.0, 10.0);
        assert_eq!(at, [[10.0], [320.0], [560.0]]);
        // And back from the right end.
        let at = lay(&[full(Align::Left, 50.0), full(Align::Center, 100.0), full(Align::Right, 350.0)], 620.0, 10.0, 10.0);
        assert_eq!(at, [[10.0], [150.0], [260.0]]);
        // An empty one takes no room; one that is going, less and less.
        let at = lay(&[(Align::Left, vec![]), (Align::Center, vec![(0.0, 90.0), (1.0, 100.0)])], 420.0, 10.0, 10.0);
        assert_eq!(at, [vec![], vec![260.0, 260.0]]);
    }

    #[test]
    fn layouts() {
        let kb = |name: &str, on: u32| serde_json::json!({ "name": name, "layout": "us,ru", "active_layout_index": on });
        let v = serde_json::json!({ "keyboards": [kb("a", 0), kb("hl-virtual-keyboard-pad-shell", 0), kb("b", 1)] });
        let k = layouts_of(&v, "a").unwrap();
        assert_eq!((k.codes, k.on, k.names), (vec!["EN".to_owned(), "RU".into()], 0, vec!["a".to_owned(), "b".into()]));
        assert_eq!(layouts_of(&v, "").unwrap().on, 1);
        assert!(layouts_of(&serde_json::json!({ "keyboards": [{ "name": "a", "layout": "us", "active_layout_index": 0 }] }), "").is_none());
    }

    #[test]
    fn upower_gear() {
        let text = "Device: /org/freedesktop/UPower/devices/battery_BAT0
  model:                L24B4PC0
  power supply:         yes
  battery
    percentage:          80%

Device: /org/freedesktop/UPower/devices/headset_dev_B8
  native-path:          /org/bluez/hci0/dev_B8
  model:                Technics EAH-AZ100
  power supply:         no
  headset
    warning-level:       none
    percentage:          70%
  History (charge):
";
        let d = super::parse_devices(text);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].0.kind.as_str(), d[0].0.name.as_str(), d[0].0.pct, d[0].1.as_str()), ("headset", "Technics EAH-AZ100", 70, "/org/bluez/hci0/dev_B8"));
    }

    #[test]
    fn earbuds_in_pairs() {
        use super::{Device, pairs, parse_sets, side};
        let dev = |kind: &str, name: &str, pct: u8, path: &str| (Device { kind: kind.into(), name: name.into(), pct, pair: None }, path.to_owned());
        assert_eq!(side("Buds2 Pro (R)"), Some(("Buds2 Pro".into(), false)));
        assert_eq!(side("QCY T13-L"), Some(("QCY T13".into(), true)));
        assert_eq!(side("Soundcore Left"), Some(("Soundcore".into(), true)));
        assert_eq!(side("Pearl"), None);
        assert_eq!(side("R"), None);
        assert_eq!(parse_sets("a{oa{sv}} 1 \"/org/bluez/hci0/set_3\" 1 \"Rank\" y 2\n"), Some(("/org/bluez/hci0/set_3".into(), 2)));
        assert_eq!(parse_sets("a{oa{sv}} 0\n"), None);
        // By names, the right one first in the list.
        let got = pairs(
            vec![dev("headset", "QCY T13 R", 60, "/a"), dev("gaming-input", "Pad", 90, "/p"), dev("headset", "QCY T13 L", 80, "/b")],
            |_| None,
        );
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].name.as_str(), got[0].pct, got[0].pair), ("QCY T13", 80, Some((60, true))));
        // By a Bluetooth set: same names, sides unknown.
        let set = |p: &str| (p != "/p").then(|| ("/set_1".to_owned(), if p == "/a" { 2 } else { 1 }));
        let got = pairs(vec![dev("headset", "AZ100", 55, "/a"), dev("headset", "AZ100", 70, "/b")], set);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].name.as_str(), got[0].pct, got[0].pair), ("AZ100", 70, Some((55, false))));
        // A pad is never a pair.
        assert_eq!(pairs(vec![dev("gaming-input", "Pad L", 1, "/x"), dev("gaming-input", "Pad R", 2, "/y")], |_| None).len(), 2);
    }
}
