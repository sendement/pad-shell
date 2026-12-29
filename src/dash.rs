//! The apps dock on a side of the screen: the pinned programs and the running ones as
//! icons that grow under the pointer. A click starts a program or goes to
//! its window (and on to its next one), the right button or a long touch
//! opens a menu, a drag moves a pinned icon. One surface a monitor; which
//! profiles have it is set apart (`dash_pc`, `dash_game`).
//!
//! Two threads as in the dock bar: one gathers (Hyprland's windows, the
//! .desktop files, the settings), one draws.

use crate::thumbs::{self, Mode, Thumbs};
use crate::apps::{self, App};
use crate::bar::Flow;
use crate::config::Config;
use crate::edge::{self, Corners};
use crate::icons::{Pic, Textures};
use crate::switcher::{Gl, init_egl};
use egui::{Color32, FontId, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use khronos_egl as egl;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_shm, delegate_touch,
    registry_handlers,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

pub const PAGE: &str = "dash";
/// The button of the apps menu among the items.
const APPS: &str = "@apps";

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);
const LIGHT: Color32 = Color32::from_rgb(150, 190, 255);

// Points of the dock's own zoom.
const ICON: f32 = 28.0;
const GAP: f32 = 8.0;
const PAD: f32 = 8.0;
const ENDS: f32 = 10.0;
const THICK: f32 = ICON + PAD * 2.0;
const LABEL: f32 = 34.0;
/// A name is cut at this width.
const NAME: f32 = 190.0;
const HOP: f32 = 12.0;

/// How long a hop takes, and the hopping at most (the window never came).
const HOPS: f32 = 0.62;
const WAITS: f32 = 8.0;
/// A touch this long opens the menu.
const LONG: Duration = Duration::from_millis(450);
/// Called by a tap at the edge, it stays so long.
const CALLED: Duration = Duration::from_secs(3);
/// Away from it for so long, it hides (when it does).
const LEAVES: Duration = Duration::from_millis(450);

// ------------------------------------------------------------ gathering

#[derive(Debug, Clone, PartialEq)]
struct Win {
    address: String,
    title: String,
    class: String,
    ws: i64,
    /// Hyprland's order of use: 0 is in focus.
    used: i64,
    /// For its picture, and its proportions.
    id: String,
    size: (f32, f32),
}

#[derive(Debug, Clone, PartialEq)]
struct Item {
    /// The desktop file's id, or the window's class when there is none.
    key: String,
    name: String,
    pic: Option<Pic>,
    app: Option<App>,
    windows: Vec<Win>,
    pinned: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Mon {
    name: String,
    /// What its profile is written down under.
    key: String,
    ui: f32,
    /// Logical px, and pixels to one.
    size: (u32, u32),
    scale: f32,
    /// What the dock bar takes of its top and bottom, logical px.
    strip: (f32, f32),
    /// Its profile has the dock.
    on: bool,
    /// What the windows keep off it by themselves, logical px.
    gap: f32,
    /// Nothing open on the workspace shown.
    empty: bool,
    /// Our room was taken before the dock bar's, which had to move over.
    shoved: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Align {
    Left,
    #[default]
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Style {
    /// Off the edge, round.
    #[default]
    Bubble,
    /// On the edge, all along it.
    Solid,
    /// On the edge, as wide as its icons.
    Compact,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Side {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

impl Side {
    /// Along the width.
    pub fn flat(self) -> bool {
        matches!(self, Side::Top | Side::Bottom)
    }
}

/// From the dock's own measures (along its edge, and off it) to the screen's.
#[derive(Debug, Clone, Copy)]
struct Map {
    side: Side,
    area: Rect,
    /// Moved out beyond the edge by so much.
    drop: f32,
}

impl Map {
    fn len(&self) -> f32 {
        if self.side.flat() { self.area.width() } else { self.area.height() }
    }

    fn at(&self, along: f32, off: f32) -> Pos2 {
        let (r, off) = (self.area, off - self.drop);
        match self.side {
            Side::Top => pos2(r.left() + along, r.top() + off),
            Side::Bottom => pos2(r.left() + along, r.bottom() - off),
            Side::Left => pos2(r.left() + off, r.top() + along),
            Side::Right => pos2(r.right() - off, r.top() + along),
        }
    }

    fn dir(&self, along: f32, off: f32) -> egui::Vec2 {
        match self.side {
            Side::Top => vec2(along, off),
            Side::Bottom => vec2(along, -off),
            Side::Left => vec2(off, along),
            Side::Right => vec2(-off, along),
        }
    }

    fn rect(&self, from: f32, to: f32, low: f32, high: f32) -> Rect {
        Rect::from_two_pos(self.at(from, low), self.at(to, high))
    }

    fn along(&self, p: Pos2) -> f32 {
        if self.side.flat() { p.x - self.area.left() } else { p.y - self.area.top() }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Data {
    side: Side,
    /// The dock bar: is it at the bottom, and one to stand against (not a
    /// bubble)?
    bar: Option<(bool, bool)>,
    mons: Vec<Mon>,
    items: Vec<Item>,
    size: f32,
    /// How much the icon under the pointer grows (1: not at all).
    grow: f32,
    style: Style,
    align: Align,
    /// Hides while there are windows.
    hides: bool,
    margin: f32,
    corners: Corners,
    round: f32,
    thumbs: Mode,
}

impl Data {
    fn off(&self) -> f32 {
        if self.style == Style::Bubble { self.margin.max(6.0) } else { 0.0 }
    }

    /// What it takes of the screen, logical px, at this zoom of a monitor.
    fn high(&self, ui: f32) -> f32 {
        (THICK + self.off() * 2.0) * ui * self.size
    }

    /// Is there something to flow into at the top (or the bottom) of where
    /// the dock may be: the screen's edge or the solid dock bar?
    fn joined(&self, bottom: bool) -> bool {
        self.bar.is_none_or(|(b, solid)| b != bottom || solid)
    }

    /// The edge it is on, and its two ends.
    fn joints(&self) -> (bool, bool, bool) {
        match self.side {
            Side::Top => (self.joined(false), true, true),
            Side::Bottom => (self.joined(true), true, true),
            _ => (true, self.joined(false), self.joined(true)),
        }
    }

    /// Where the thumbnails begin: over the grown icons.
    fn above(&self, ui: f32) -> f32 {
        let u = ui * self.size;
        (self.off() + THICK.max(PAD + ICON * self.grow)) * u + 8.0 * ui
    }

    /// How far the surface goes off the edge: the grown icon, its name
    /// beyond it.
    fn room(&self, ui: f32, scale: f32) -> u32 {
        let u = ui * self.size;
        let up = ICON * (self.grow - 1.0) + HOP + if self.side.flat() { LABEL } else { NAME + 24.0 };
        let flare = if self.corners == Corners::Out && self.style != Style::Bubble { self.round * ui } else { 0.0 };
        edge::fit((self.high(ui) + (up * u).max(flare)).ceil() as u32, scale, true)
    }
}

fn pins_path() -> PathBuf {
    crate::profile::state_dir().join("dash.json")
}

fn pins() -> Option<Vec<String>> {
    serde_json::from_str(&std::fs::read_to_string(pins_path()).ok()?).ok()
}

fn save_pins(all: &[String]) {
    let save = || -> anyhow::Result<()> {
        let (path, new) = (pins_path(), pins_path().with_extension("new"));
        std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new("/")))?;
        std::fs::write(&new, serde_json::to_string(all)?)?;
        std::fs::rename(new, path)?;
        Ok(())
    };
    if let Err(e) = save() {
        log::warn!("apps dock: {e:#}");
    }
}

/// For the apps menu: is it pinned, and make it so or not.
pub fn pinned(id: &str) -> bool {
    pins().unwrap_or_default().iter().any(|k| k == id)
}

pub fn pin(id: &str, on: bool) {
    let mut all = pins().unwrap_or_default();
    all.retain(|k| k != id);
    if on {
        all.push(id.to_owned());
    }
    save_pins(&all);
}

fn ask(what: &str) -> Option<serde_json::Value> {
    serde_json::from_str(&crate::hypr::request_blocking(&format!("j/{what}")).ok()?).ok()
}

/// The program a window of this class is of.
fn app_of(all: &[App], class: &str) -> Option<usize> {
    let fit = |a: &App| crate::icons::suits(&a.id, (!a.class.is_empty()).then_some(a.class.as_str()), class);
    let (best, i) = all.iter().enumerate().map(|(i, a)| (fit(a), i)).max_by_key(|(f, i)| (*f, std::cmp::Reverse(*i)))?;
    (best > 0).then_some(i)
}

fn windows(clients: &serde_json::Value) -> Vec<Win> {
    let s = |c: &serde_json::Value, k: &str| c[k].as_str().unwrap_or_default().to_owned();
    clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["mapped"] == true && c["class"].as_str().is_some_and(|c| !c.is_empty()))
        // Steam's notifications are windows too.
        .filter(|c| !c["title"].as_str().unwrap_or_default().starts_with("notificationtoasts"))
        .map(|c| Win {
            address: s(c, "address"),
            title: s(c, "title"),
            class: s(c, "class"),
            ws: crate::hypr::ws_id(&c["workspace"]).unwrap_or(0),
            used: c["focusHistoryID"].as_i64().unwrap_or(i64::MAX),
            id: crate::cards::stable(c),
            size: (c["size"][0].as_f64().unwrap_or(0.0) as f32, c["size"][1].as_f64().unwrap_or(0.0) as f32),
        })
        .collect()
}

/// Remembered between looks: the programs, their pictures, and in what
/// order things were opened.
#[derive(Default)]
struct Known {
    apps: Vec<App>,
    read: Option<Instant>,
    /// By class: the program's place in `apps`.
    of: HashMap<String, Option<usize>>,
    pics: HashMap<String, Option<Pic>>,
    px: u32,
    /// Windows and running programs, first opened first.
    windows: Vec<String>,
    running: Vec<String>,
    pins: Vec<String>,
}

impl Known {
    fn read(&mut self) {
        self.apps = apps::all();
        self.of.clear();
        self.read = Some(Instant::now());
    }

    fn pic(&mut self, key: &str, icon: Option<&str>) -> Option<Pic> {
        let px = self.px;
        self.pics
            .entry(key.to_owned())
            .or_insert_with(|| {
                let own = icon.and_then(|i| crate::icons::by_name(i, px, None));
                own.or_else(|| crate::icons::of(key, px)).map(Pic::new)
            })
            .clone()
    }

    fn items(&mut self, open: Vec<Win>, button: bool) -> Vec<Item> {
        // A program not known may be a new one: the files again, not too often.
        let stale = self.read.is_none_or(|t| t.elapsed() > Duration::from_secs(60));
        let strange = open.iter().any(|w| !self.of.contains_key(&w.class) && app_of(&self.apps, &w.class).is_none());
        if self.read.is_none() || (stale && strange) {
            self.read();
        }
        self.windows.retain(|a| open.iter().any(|w| w.address == *a));
        let mut by: HashMap<String, Vec<Win>> = HashMap::new();
        for w in open {
            if !self.windows.contains(&w.address) {
                self.windows.push(w.address.clone());
            }
            let apps = &self.apps;
            let i = *self.of.entry(w.class.clone()).or_insert_with(|| app_of(apps, &w.class));
            let key = i.map_or(w.class.clone(), |i| self.apps[i].id.clone());
            by.entry(key).or_default().push(w);
        }
        self.running.retain(|k| by.contains_key(k));
        let mut new: Vec<&String> = by.keys().filter(|k| !self.running.contains(k)).collect();
        new.sort_by_key(|k| by[*k].iter().filter_map(|w| self.windows.iter().position(|a| *a == w.address)).min());
        let new: Vec<String> = new.into_iter().cloned().collect();
        self.running.extend(new);

        let mut out = Vec::new();
        if button {
            out.push(Item { key: APPS.into(), name: "Приложения".into(), pic: None, app: None, windows: Vec::new(), pinned: true });
        }
        let pinned = self.pins.clone();
        let rest: Vec<String> = self.running.iter().filter(|k| !pinned.contains(k)).cloned().collect();
        for (key, pinned) in pinned.into_iter().map(|k| (k, true)).chain(rest.into_iter().map(|k| (k, false))) {
            let app = self.apps.iter().find(|a| a.id == key).cloned();
            let mut windows = by.remove(&key).unwrap_or_default();
            // Pinned and gone from the system since.
            if app.is_none() && windows.is_empty() {
                continue;
            }
            windows.sort_by_key(|w| self.windows.iter().position(|a| *a == w.address));
            let name = match &app {
                Some(a) => a.name.clone(),
                None => windows.first().map(|w| w.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| key.clone()),
            };
            let pic = self.pic(&key, app.as_ref().map(|a| a.icon.as_str()));
            out.push(Item { key, name, pic, app, windows, pinned });
        }
        out
    }
}

fn gather(k: &mut Known) -> Option<Data> {
    let cfg = Config::load();
    let (mons, clients, layers) = (ask("monitors")?, ask("clients")?, ask("layers")?);
    let open = windows(&clients);
    let size = cfg.size_of("dash_size").clamp(0.5, 2.0);
    let grow = cfg.dash_grow.clamp(1.0, 2.5);
    let mut px = 32.0f64;
    let gap = crate::theme::gap(&cfg);
    let mons: Vec<Mon> = mons
        .as_array()?
        .iter()
        .map(|m| {
            let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
            let scale = f("scale").max(0.1);
            let ui = crate::screen::ui(m, &cfg, "dash_size");
            let pc = crate::profile::of_monitor(m) == "pc";
            let on = if pc { cfg.dash_pc } else { cfg.dash_game };
            if on {
                px = px.max((ICON * ui * size * grow) as f64 * scale);
            }
            // Turned on its side.
            let turned = m["transform"].as_i64().unwrap_or(0) % 2 == 1;
            let ws = m["activeWorkspace"]["id"].as_i64().unwrap_or(0);
            Mon {
                name: m["name"].as_str().unwrap_or_default().to_owned(),
                key: crate::profile::key_of(m).to_owned(),
                ui,
                size: {
                    let (w, h) = if turned { ("height", "width") } else { ("width", "height") };
                    ((f(w) / scale).round() as u32, (f(h) / scale).round() as u32)
                },
                scale: scale as f32,
                strip: crate::bar::strip_on(m["name"].as_str().unwrap_or_default()),
                on,
                gap: if pc { gap } else { 0.0 },
                empty: !open.iter().any(|w| w.ws == ws),
                shoved: {
                    let whole = (f(if turned { "height" } else { "width" }) / scale).round();
                    let levels = layers[m["name"].as_str().unwrap_or_default()]["levels"].as_object();
                    let mut all = levels.into_iter().flat_map(|l| l.values()).filter_map(|l| l.as_array()).flatten();
                    all.any(|l| l["namespace"] == "pad-shell-bar" && l["w"].as_f64().is_some_and(|w| w > 1.0 && (w - whole).abs() > 1.5)
                        || l["namespace"] == "pad-shell-bar" && cfg.bar_edge != "bottom" && l["y"].as_f64().is_some_and(|y| y > f("y") + 1.5))
                },
            }
        })
        .collect();
    let mut data = Data {
        side: match cfg.dash_edge() {
            "top" => Side::Top,
            "left" => Side::Left,
            "right" => Side::Right,
            _ => Side::Bottom,
        },
        bar: cfg.bar.then_some((cfg.bar_edge == "bottom", cfg.bar_style != "bubble")),
        size,
        grow,
        style: match cfg.dash_style.as_str() {
            "solid" => Style::Solid,
            "compact" => Style::Compact,
            _ => Style::Bubble,
        },
        align: match cfg.dash_align.as_str() {
            "left" => Align::Left,
            "right" => Align::Right,
            _ => Align::Middle,
        },
        hides: cfg.dash_hides,
        margin: cfg.theme_margin.clamp(0.0, 60.0),
        corners: Corners::of(if cfg.dash_corners == "bar" { &cfg.bar_corners } else { &cfg.dash_corners }),
        round: cfg.edge_round.clamp(0.0, 60.0),
        thumbs: Mode::of(&cfg.dash_thumbs),
        ..Data::default()
    };
    // Nowhere to be: nothing more to find out.
    if mons.iter().any(|m| m.on) {
        let px = [48u32, 64, 96, 128, 192].into_iter().find(|s| *s as f64 >= px).unwrap_or(256);
        if px != k.px {
            k.px = px;
            k.pics.clear();
        }
        if k.read.is_none() {
            k.read();
        }
        k.pins = pins().unwrap_or_else(|| {
            // The first time: what is used the most.
            let used = apps::counts();
            let top = apps::top(&k.apps, &used, &[], 5).into_iter().map(|i| k.apps[i].id.clone()).filter(|id| used.contains_key(id)).collect::<Vec<_>>();
            save_pins(&top);
            top
        });
        data.items = k.items(open, cfg.dash_apps);
    }
    data.mons = mons;
    Some(data)
}

/// `last` without the docks of the monitors that have gone over to a profile
/// without one: known from the files alone, Hyprland has much to do just then.
fn left(last: &Data) -> Option<Data> {
    if !last.mons.iter().any(|m| m.on) {
        return None;
    }
    let cfg = Config::load();
    let off = |p: String| !(if p == "pc" { cfg.dash_pc } else { cfg.dash_game });
    let mut now = last.clone();
    for m in now.mons.iter_mut().filter(|m| m.on) {
        m.on = !crate::profile::written(&m.key).is_some_and(off);
    }
    (now != *last).then_some(now)
}

static NUDGE: std::sync::OnceLock<std::sync::mpsc::Sender<()>> = std::sync::OnceLock::new();

/// Look again: the dock bar takes another strip.
pub fn nudge() {
    if let Some(n) = NUDGE.get() {
        let _ = n.send(());
    }
}

fn gather_loop(tx: channel::Sender<Cmd>) {
    let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
    let _ = NUDGE.set(wake_tx.clone());
    let files = wake_tx.clone();
    std::thread::Builder::new()
        .name("dash-files".into())
        .spawn(move || {
            let dirs = [crate::config::path().parent().map(std::path::Path::to_owned), Some(crate::profile::state_dir())];
            if let Err(e) = crate::bar::watch(dirs.into_iter().flatten(), || files.send(()).is_ok()) {
                log::warn!("apps dock: watching the settings: {e}");
            }
        })
        .ok();
    std::thread::Builder::new()
        .name("dash-events".into())
        .spawn(move || {
            use std::io::BufRead;
            loop {
                if let Ok(path) = crate::hypr::event_socket()
                    && let Ok(s) = std::os::unix::net::UnixStream::connect(path)
                {
                    for line in std::io::BufReader::new(s).lines() {
                        let Ok(line) = line else { break };
                        let layer = matches!(line.as_str(), "openlayer>>pad-shell-bar" | "openlayer>>pad-shell-room");
                        if (layer || matches!(
                            line.split_once(">>").map_or(line.as_str(), |l| l.0),
                            "openwindow" | "closewindow" | "movewindowv2" | "activewindowv2" | "workspacev2" | "focusedmonv2"
                                | "monitoraddedv2" | "monitorremovedv2" | "configreloaded"
                        )) && wake_tx.send(()).is_err()
                        {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
    let mut known = Known::default();
    let mut last = None;
    loop {
        let from = Instant::now();
        let now = gather(&mut known);
        let answered = now.is_some();
        if from.elapsed() > Duration::from_millis(200) || !answered {
            log::info!("apps dock: a look took {:?}{}", from.elapsed(), if answered { "" } else { ", with no answer" });
        }
        if now.is_some() && now != last {
            last = now.clone();
            if let Some(d) = now
                && tx.send(Cmd::Data(d)).is_err()
            {
                return;
            }
        }
        // Events tell of all but a monitor's new scale: a look now and then.
        // No answer: again soon.
        let wait = Duration::from_millis(if !answered { 300 } else if last.is_some() { 20_000 } else { 2000 });
        if wake_rx.recv_timeout(wait).is_ok() {
            if let Some(d) = last.as_ref().and_then(left) {
                last = Some(d.clone());
                if tx.send(Cmd::Data(d)).is_err() {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
            while wake_rx.try_recv().is_ok() {}
        }
    }
}

// ------------------------------------------------------------ doing

/// Ask Hyprland for these one after another, off the drawing thread.
fn tell(all: Vec<String>) {
    std::thread::spawn(move || {
        for r in all {
            if let Err(e) = crate::hypr::request_blocking(&r) {
                log::warn!("apps dock: {e:#}");
            }
        }
    });
}

fn window_at(address: &str) -> String {
    crate::hypr::lua_str(&format!("address:{address}"))
}

fn go_to(w: &Win) {
    if w.ws < 0 {
        return tell(vec![format!("eval padshell.show_hidden({})", crate::hypr::lua_str(&w.address))]);
    }
    tell(vec!["eval padshell.hidden(false)".into(), format!("dispatch {}", crate::hypr::focus_by(&format!("{{ window = {} }}", window_at(&w.address))))]);
}

fn close(all: &[Win]) {
    let mut v = Vec::new();
    for w in all {
        // It would be started again, as if it fell.
        if crate::actions::is_launcher(&w.class) {
            v.push("eval padshell.let_launcher_go()".to_owned());
        }
        v.push(format!("dispatch hl.dsp.window.close({{ window = {} }})", window_at(&w.address)));
    }
    tell(v);
}

/// Which window a click goes to: the one used last, or with the program in
/// front already, its next one.
fn next_window(all: &[Win], by: i64) -> Option<&Win> {
    match all.iter().position(|w| w.used == 0) {
        Some(_) if all.len() < 2 => None,
        Some(i) => all.get((i as i64 + by).rem_euclid(all.len() as i64) as usize),
        None => all.iter().min_by_key(|w| w.used),
    }
}

// ------------------------------------------------------------ laying out

#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    /// The middle, the icon's side, the room it takes.
    x: f32,
    side: f32,
    w: f32,
}

/// Icons in a row from `x0`, those near `at` grown (`hot`: 0 none are, 1
/// fully): each with how much of it is there. What is under the pointer
/// stays there, the rest gives way to both sides.
fn lay(there: &[f32], x0: f32, icon: f32, gap: f32, grow: f32, hot: f32, at: f32) -> Vec<Slot> {
    let cell = icon + gap;
    let reach = cell * 2.6;
    let mut rest = Vec::with_capacity(there.len());
    let mut x = x0;
    for k in there {
        rest.push((x, k * cell));
        x += k * cell;
    }
    let end = x;
    let grown: Vec<(f32, f32)> = rest
        .iter()
        .zip(there)
        .map(|((x, w), k)| {
            let d = ((at - (x + w / 2.0)).abs() / reach).min(1.0);
            let side = icon * (1.0 + (grow - 1.0) * hot * (d * std::f32::consts::FRAC_PI_2).cos().powi(2));
            (side, k * (side + gap))
        })
        .collect();
    // How far into the grown row the pointer is.
    let at = at.clamp(x0, end);
    let mut into = 0.0;
    for ((x, w), (_, g)) in rest.iter().zip(&grown) {
        if at <= x + w {
            into += if *w > 0.0 { g * (at - x) / w } else { 0.0 };
            break;
        }
        into += g;
    }
    let mut x = at - into;
    grown
        .into_iter()
        .map(|(side, w)| {
            let s = Slot { x: x + w / 2.0, side, w };
            x += w;
            s
        })
        .collect()
}

/// Off the line by so much (of 1), `t` s after the start of the hopping.
fn hop(t: f32) -> f32 {
    (std::f32::consts::PI * (t / HOPS).fract()).sin()
}

// ------------------------------------------------------------ drawing

/// The dock of a monitor as it stands at rest, for what is drawn beside it.
#[derive(Clone)]
struct Rest {
    data: Data,
    items: Vec<Item>,
    ui: f32,
    /// Of its edge, and the monitor's width, logical px.
    len: f32,
    width: f32,
}

static REST: std::sync::Mutex<Option<HashMap<String, Rest>>> = std::sync::Mutex::new(None);

/// Where the dock stands on a monitor, logical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Foot {
    pub side: Side,
    /// Along its edge, from what the dock bar leaves of it.
    pub from: f32,
    pub to: f32,
    /// How far it comes off its edge (or the dock bar there), and what is to
    /// be left free beyond it.
    pub high: f32,
    pub gap: f32,
    /// It takes its place from the windows.
    pub zone: bool,
    /// It stands on the edge: what stands on it may join it.
    pub joins: bool,
}

impl Foot {
    /// What it leaves of `r`, at `z` logical px to a point.
    pub fn leave(&self, mut r: Rect, z: f32) -> Rect {
        let by = (self.high + self.gap) / z;
        match self.side {
            Side::Top => r.min.y += by,
            Side::Bottom => r.max.y -= by,
            Side::Left => r.min.x += by,
            Side::Right => r.max.x -= by,
        }
        r
    }
}

impl Rest {
    fn foot(&self) -> Foot {
        let (d, u) = (&self.data, self.ui * self.data.size);
        let (from, to) = match d.style {
            Style::Solid => (0.0, self.len),
            _ => {
                let n = self.items.len() as f32;
                let (x0, fit) = start(d, n, u, self.len);
                ((x0 - ENDS * u).max(0.0), (x0 + n * (ICON + GAP) * u * fit + ENDS * u).min(self.len))
            }
        };
        let off = d.off() * u;
        Foot { side: d.side, from, to, high: THICK * u + off, gap: off, zone: !d.hides, joins: d.style != Style::Bubble && d.joints().0 }
    }
}

/// As seen now: none if it hides, or is under a full-screen window.
fn rest_on(output: &str) -> Option<Rest> {
    let r = REST.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(output)?.clone();
    (!r.items.is_empty() && crate::bar::full_on(output) >= 1.0).then_some(r)
}

pub fn foot(output: &str) -> Option<Foot> {
    Some(rest_on(output)?.foot())
}

/// Where the dock bar has its lower corners to itself (across, in points of
/// `z` logical px): in the others this dock stands.
pub fn bar_free(output: &str, z: f32) -> egui::Rangef {
    let all = egui::Rangef::EVERYTHING;
    let Some(r) = rest_on(output) else { return all };
    let (f, Some((bottom, _))) = (r.foot(), r.data.bar) else { return all };
    if !f.joins {
        return all;
    }
    let (first, last) = (f.from < 0.5, f.to > r.len - 0.5);
    let (left, right) = match f.side {
        Side::Left if (if bottom { last } else { first }) => (Some(f.high), None),
        Side::Right if (if bottom { last } else { first }) => (None, Some(r.width - f.high)),
        s if s.flat() && (s == Side::Bottom) == bottom => (first.then_some(f.to), last.then_some(f.from)),
        _ => (None, None),
    };
    egui::Rangef::new(left.map_or(all.min, |v| v / z), right.map_or(all.max, |v| v / z))
}

/// The control panel's sheet, from and to (across), and whether it stands on
/// the dock or beside it.
#[derive(Debug, Clone, Copy)]
pub struct Sheet {
    pub left: f32,
    pub right: f32,
    pub stands: bool,
}

/// The dock's picture for the control panel, which is over it: in `area`, what
/// the dock bar leaves of the screen (points, `z` logical px to one), and as
/// it meets the sheet.
pub fn paint_beside(p: &egui::Painter, output: &str, z: f32, area: Rect, sheet: Option<Sheet>, pics: &mut Textures) {
    let Some(r) = rest_on(output) else { return };
    let live: Vec<Live> = r.items.into_iter().map(|item| Live { item, k: Flow::at(1.0), gone: false, off: Flow::at(0.0), hops: None }).collect();
    let sheet = sheet.filter(|_| r.data.side.flat());
    let v = View { ui: r.ui / z, show: 1.0, hot: 0.0, names: false, at: 0.0, press: None, walk: None, sheet };
    paint(p, &r.data, &live, &v, pics, area);
}

static COVER: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The dock of this monitor is drawn by something over it (as `bar::cover`).
pub fn cover(output: Option<&str>) {
    let mut c = COVER.lock().unwrap_or_else(|e| e.into_inner());
    if c.as_deref() != output {
        *c = output.map(str::to_owned);
        if let Some(tx) = EDGE.get() {
            let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Cover(c.clone()));
        }
    }
}

/// Drawn again: something came to stand on it, or went.
pub fn redraw() {
    if let Some(tx) = EDGE.get() {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Redraw);
    }
}

enum Cmd {
    /// The virtual finger hovers over it.
    Hover(crate::hover::Hover),
    Data(Data),
    Redraw,
    Cover(Option<String>),
    /// The keyboard walks the dock of this monitor (src/docks.rs).
    Walk(Option<String>),
    /// On the strip at the bottom of the screen, or at the top.
    Edge(String, bool, Touch),
}

/// What goes on over the gestures' strips (edges.rs), which have the lowest
/// and the topmost pixels of the screen, the dock's under them.
#[derive(Debug, Clone, Copy)]
pub enum Touch {
    At(f32),
    Left,
    Press,
    Release,
    /// A finger there and away.
    Tap(f32),
    /// The press was a swipe's.
    Cancel,
}

static EDGE: std::sync::OnceLock<std::sync::Mutex<channel::Sender<Cmd>>> = std::sync::OnceLock::new();

pub fn at_edge(output: &str, bottom: bool, t: Touch) {
    if let Some(tx) = EDGE.get() {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Edge(output.to_owned(), bottom, t));
    }
}

/// The monitors that have it.
static HERE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// It is on this monitor, not under a full-screen window.
pub fn here(output: &str) -> bool {
    HERE.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|o| o == output) && crate::bar::full_on(output) > 0.0
}

pub fn walk(output: Option<String>) {
    if let Some(tx) = EDGE.get() {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Walk(output));
    }
}

/// An item as it is shown: coming, going, moving over, hopping.
struct Live {
    item: Item,
    k: Flow,
    gone: bool,
    /// So many places from where it belongs, on the way there.
    off: Flow,
    /// Started at, with so many windows then.
    hops: Option<(Instant, usize)>,
}

impl Live {
    fn moving(&self) -> bool {
        self.k.moving() || self.off.moving() || self.hops.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Act {
    Go(Win),
    New,
    Pin(bool),
    Close,
}

struct Menu {
    key: String,
    rows: Vec<(String, Act, bool)>,
    since: Instant,
    /// Where its rows are, as drawn.
    at: Vec<Rect>,
    body: Rect,
    hover: Option<usize>,
}

/// Its windows' pictures over an icon.
struct Peek {
    key: String,
    wins: Vec<Win>,
    since: Instant,
    closing: Option<Instant>,
    /// The pointer is on neither it nor its icon since then.
    left: Option<Instant>,
    /// As drawn: all of it with the way there from the dock, each window's
    /// cell, its picture, its cross.
    body: Rect,
    cells: Vec<Rect>,
    pics: Vec<Rect>,
    cross: Vec<Rect>,
    hover: Option<Pos2>,
}

/// The first one waits so long under the pointer, the next ones less; they
/// stay so long without it.
const PEEKS: Duration = Duration::from_millis(400);
const NEXT: Duration = Duration::from_millis(110);
const STAYS: Duration = Duration::from_millis(300);
const PEEK_FADE: f32 = 0.14;
/// A picture's height and its widths, the words over it, the space around;
/// points.
const SHOT: f32 = 116.0;
const SHOT_W: egui::Rangef = egui::Rangef { min: 96.0, max: 210.0 };
const WORDS: f32 = 26.0;
const AROUND: f32 = 8.0;
/// No more windows than this.
const PEEKED: usize = 12;

impl Peek {
    fn new(key: &str, wins: &[Win], since: Instant) -> Peek {
        let wins = wins[..wins.len().min(PEEKED)].to_vec();
        Peek { key: key.into(), wins, since, closing: None, left: None, body: Rect::NOTHING, cells: Vec::new(), pics: Vec::new(), cross: Vec::new(), hover: None }
    }

    fn shut(&mut self) {
        self.closing.get_or_insert_with(Instant::now);
    }

    fn fading(&self) -> bool {
        self.closing.is_some() || self.since.elapsed().as_secs_f32() < PEEK_FADE + 0.05
    }
}

/// The windows' cells along a dock, points: each one's place in the sheet,
/// and the sheet's size. In a row, or in a column at the sides; all of them
/// smaller when there are too many for `room`.
fn cells(sizes: &[(f32, f32)], flat: bool, room: f32) -> (Vec<Rect>, egui::Vec2) {
    let n = sizes.len().max(1) as f32;
    let wide = |s: &(f32, f32)| SHOT_W.clamp(SHOT * if s.1 > 0.0 { s.0 / s.1 } else { 1.6 });
    let between = AROUND * (n - 1.0) + AROUND * 2.0;
    let mut out = Vec::new();
    let mut at = AROUND;
    if flat {
        let k = ((room - between) / sizes.iter().map(wide).sum::<f32>().max(1.0)).clamp(0.2, 1.0);
        for s in sizes {
            out.push(Rect::from_min_size(pos2(at, AROUND), vec2(wide(s) * k, WORDS + SHOT * k)));
            at += wide(s) * k + AROUND;
        }
        (out, vec2(at, WORDS + SHOT * k + AROUND * 2.0))
    } else {
        let k = ((room - between - WORDS * n) / (SHOT * n)).clamp(0.2, 1.0);
        let w = sizes.iter().map(wide).fold(SHOT_W.min, f32::max) * k.max(0.5);
        for _ in sizes {
            out.push(Rect::from_min_size(pos2(AROUND, at), vec2(w, WORDS + SHOT * k)));
            at += WORDS + SHOT * k + AROUND;
        }
        (out, vec2(w + AROUND * 2.0, at))
    }
}

struct Press {
    key: String,
    x: f32,
    since: Instant,
    touch: bool,
    /// It goes with the pointer.
    drags: bool,
    /// The menu came of it: the release does nothing.
    spent: bool,
}

/// What keeps the windows off the dock. Not the dock itself: Hyprland gives
/// room to the lower layers first, and the dock bar would be pushed aside.
/// This one is on the bar's layer, made after it.
struct Room {
    layer: LayerSurface,
    buffer: Option<Buffer>,
}

struct Surf {
    output: String,
    side: Side,
    room: Option<Room>,
    /// The dock bar's, as last kept clear of.
    strip: (f32, f32),
    /// The monitor's pixels to a logical one.
    dots: f32,
    ui: f32,
    layer: LayerSurface,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    viewport: Option<wp_viewport::WpViewport>,
    win: Option<wayland_egl::WlEglSurface>,
    egl: Option<egl::Surface>,
    size: (u32, u32),
    scale: f64,
    ready: bool,
    pending: bool,
    dirty: bool,
    tall: u32,
    zone: i32,
    empty: bool,
    /// The pointer or a finger on it, where, and how much the icons mind.
    on: bool,
    /// The same on the gestures' strip over its lowest pixels.
    on_edge: bool,
    /// Called by a tap there: stays till then.
    till: Option<Instant>,
    at: f32,
    hot: Flow,
    left: Instant,
    /// 0: beyond the edge.
    show: Flow,
    /// 0: something over it draws it (`cover`).
    bare: Flow,
    /// Where each item is, as last drawn, and what takes a touch.
    hits: Vec<(String, Rect)>,
    region: Vec<[i32; 4]>,
    menu: Option<Menu>,
    press: Option<Press>,
    peek: Option<Peek>,
    /// The icon whose windows are to show, since when; one clicked shows
    /// none till the pointer was elsewhere.
    want: Option<(String, Instant)>,
    quiet: Option<String>,
    /// Only their pictures are new.
    fed: bool,
    /// The item the keyboard is on, and the way there, in places.
    walk: Option<String>,
    pace: Flow,
}

impl Surf {
    fn px(&self) -> (u32, u32) {
        let p = |v: u32| ((v as f64 * self.scale).round() as u32).max(1);
        (p(self.size.0), p(self.size.1))
    }

    fn fit(&mut self) {
        let (w, h) = self.px();
        if let Some(win) = &self.win {
            win.resize(w as i32, h as i32, 0, 0);
        }
        if let Some(vp) = &self.viewport
            && self.size.0 > 0
        {
            vp.set_destination(self.size.0 as i32, self.size.1 as i32);
        }
        self.dirty = true;
    }

    fn map(&self) -> Map {
        // Margins are whole, the bar's edge may be between.
        let part = |v: f32, on: bool| if on { v - edge::fit(v as u32, self.dots, false) as f32 } else { 0.0 };
        let (top, bottom) = (part(self.strip.0, self.side != Side::Bottom), part(self.strip.1, self.side != Side::Top));
        Map { side: self.side, area: Rect::from_min_max(pos2(0.0, top), pos2(self.size.0 as f32, self.size.1 as f32 - bottom)), drop: 0.0 }
    }

    /// Off the dock bar.
    fn margins(&self) {
        let of = |v: f32, on: bool| if on { edge::fit(v as u32, self.dots, false) as i32 } else { 0 };
        self.layer.set_margin(of(self.strip.0, self.side != Side::Bottom), 0, of(self.strip.1, self.side != Side::Top), 0);
    }

    /// So far off its edge.
    fn reach(&self, v: u32) {
        let (w, h) = if self.side.flat() { (0, v) } else { (v, 0) };
        self.layer.set_size(w, h);
    }

    fn moving(&self) -> bool {
        self.hot.moving() || self.pace.moving() || self.show.moving() || self.bare.moving() || self.menu.as_ref().is_some_and(|m| m.since.elapsed().as_secs_f32() < 0.2) || self.peek.as_ref().is_some_and(Peek::fading)
    }

    fn hit(&self, at: Pos2) -> Option<String> {
        self.hits.iter().find(|h| h.1.contains(at)).map(|h| h.0.clone())
    }
}

struct Dash {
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
    /// The surface the finger is on.
    finger: Option<wl_surface::WlSurface>,
    shm: Shm,
    pool: SlotPool,
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    pics: Textures,
    surfs: Vec<Surf>,
    data: Data,
    live: Vec<Live>,
    was_moving: bool,
    wheeled: f64,
    thumbs: Thumbs,
}

pub fn spawn() -> anyhow::Result<()> {
    let (tx, rx) = channel::channel::<Cmd>();
    {
        let tx = tx.clone();
        crate::hover::sink(&["pad-shell-dash"], move |h| {
            let _ = tx.send(Cmd::Hover(h));
        });
    }
    let _ = EDGE.set(std::sync::Mutex::new(tx.clone()));
    std::thread::Builder::new().name("dash".into()).spawn(move || {
        if let Err(e) = run(rx) {
            log::error!("apps dock: {e:#}");
        }
    })?;
    std::thread::Builder::new().name("dash-data".into()).spawn(move || gather_loop(tx))?;
    Ok(())
}

fn run(rx: channel::Channel<Cmd>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Dash>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let shm = Shm::bind(&globals, &qh)?;
    let mut d = Dash {
        pool: SlotPool::new(4096, &shm)?,
        shm,
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        touch: None,
        pointer: None,
        keyboard: None,
        mods: Modifiers::default(),
        keyed: Instant::now(),
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        finger: None,
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        painter: egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok(),
        gl,
        ctx: crate::osk::fonted(),
        pics: Textures::default(),
        surfs: Vec::new(),
        data: Data::default(),
        live: Vec::new(),
        was_moving: false,
        wheeled: 0.0,
        thumbs: Thumbs::default(),
    };
    let mut event_loop = EventLoop::<Dash>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, d: &mut Dash| {
            match ev {
                channel::Event::Msg(Cmd::Data(new)) => d.take(new, &qh2),
                channel::Event::Msg(Cmd::Redraw) => d.surfs.iter_mut().for_each(|s| s.dirty = true),
                channel::Event::Msg(Cmd::Hover(h)) => d.hovered(h),
                channel::Event::Msg(Cmd::Cover(o)) => {
                    for s in &mut d.surfs {
                        s.bare.go(if o.as_ref() == Some(&s.output) { 0.0 } else { 1.0 });
                        s.dirty = true;
                    }
                }
                channel::Event::Msg(Cmd::Walk(o)) => d.walked(o),
                channel::Event::Msg(Cmd::Edge(output, bottom, t)) => d.edge(&output, bottom, t),
                channel::Event::Closed => {}
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    loop {
        let wait = d.wait();
        event_loop.dispatch(wait, &mut d)?;
        d.step();
        d.render(&qh);
        let _ = conn.flush();
    }
}

/// `live` brought to `items`: those gone stay where they were till faded,
/// those in another place slide there.
fn merge(live: &mut Vec<Live>, items: Vec<Item>, first: bool) {
    let was: HashMap<String, f32> = live.iter().filter(|l| !l.gone).enumerate().map(|(i, l)| (l.item.key.clone(), i as f32 + l.off.now())).collect();
    let order = |l: &[Live]| l.iter().filter(|l| !l.gone).map(|l| l.item.key.clone()).collect::<Vec<_>>();
    let before: Vec<String> = order(live).into_iter().filter(|k| items.iter().any(|i| i.key == *k)).collect();
    let mut old: Vec<Option<Live>> = std::mem::take(live).into_iter().map(Some).collect();
    for item in items {
        let found = old.iter().position(|o| o.as_ref().is_some_and(|o| o.item.key == item.key));
        match found {
            Some(i) => {
                // Those before it that are no more.
                for o in &mut old[..i] {
                    if o.as_ref().is_some_and(|o| o.gone) {
                        live.extend(o.take());
                    }
                }
                let mut l = old[i].take().expect("found");
                l.gone = false;
                l.k.go(1.0);
                if l.hops.is_some_and(|h| item.windows.len() > h.1) {
                    l.hops = l.hops.map(|h| (h.0, usize::MAX));
                }
                l.item = item;
                live.push(l);
            }
            None => {
                let mut k = Flow::at(if first { 1.0 } else { 0.0 });
                k.go(1.0);
                live.push(Live { item, k, gone: false, off: Flow::at(0.0), hops: None });
            }
        }
    }
    for (i, o) in old.into_iter().enumerate() {
        if let Some(mut l) = o {
            l.gone = true;
            l.k.go(0.0);
            live.insert(i.min(live.len()), l);
        }
    }
    // Only a new order slides: room for what comes and goes opens by itself.
    let after: Vec<String> = order(live).into_iter().filter(|k| before.contains(k)).collect();
    if after != before {
        for (i, l) in live.iter_mut().filter(|l| !l.gone).enumerate() {
            if let Some(x) = was.get(&l.item.key).filter(|x| (**x - i as f32).abs() > 0.01) {
                l.off = Flow::at(x - i as f32);
                l.off.go(0.0);
            }
        }
    }
}

impl Dash {
    fn wait(&self) -> Option<Duration> {
        if self.was_moving || self.live.iter().any(Live::moving) || self.surfs.iter().any(Surf::moving) {
            return Some(Duration::from_millis(4));
        }
        if self.thumbs.any() {
            return Some(self.thumbs.wait().min(Duration::from_millis(40)));
        }
        if self.surfs.iter().any(|s| s.want.is_some() || s.peek.is_some()) {
            return Some(Duration::from_millis(20));
        }
        // A long touch, a dock about to hide.
        if self.surfs.iter().any(|s| s.walk.is_some()) {
            return Some(Duration::from_millis(500));
        }
        let soon = self.surfs.iter().any(|s| s.press.as_ref().is_some_and(|p| p.touch && !p.spent) || s.till.is_some() || self.leaving(s));
        soon.then(|| Duration::from_millis(40))
    }

    fn wanted(&self, s: &Surf) -> bool {
        !self.data.hides || s.empty || s.on || s.on_edge || s.till.is_some() || s.menu.is_some() || s.press.is_some() || s.peek.is_some() || s.walk.is_some()
    }

    fn leaving(&self, s: &Surf) -> bool {
        s.show.to > 0.0 && !self.wanted(s)
    }

    fn take(&mut self, new: Data, qh: &QueueHandle<Dash>) {
        let first = self.live.is_empty();
        let dragging = self.surfs.iter().any(|s| s.press.as_ref().is_some_and(|p| p.drags));
        // While one is dragged the order is the hand's.
        if !dragging {
            merge(&mut self.live, new.items.clone(), first);
        }
        self.data = new;
        let gl = &self.gl;
        let mons = &self.data.mons;
        let side = self.data.side;
        self.surfs.retain_mut(|s| (s.side == side && mons.iter().any(|m| m.on && m.name == s.output)) || drop_egl(gl, s));
        for m in self.data.mons.iter().filter(|m| m.on) {
            // As the dock bar (`bar::taken`): the margin towards the windows is
            // their own gap.
            let spare = (self.data.off() * m.ui * self.data.size).min(m.gap);
            let zone = if self.data.hides { 0 } else { (self.data.high(m.ui) - spare).round() as i32 };
            let tall = self.data.room(m.ui, m.scale);
            if let Some(s) = self.surfs.iter_mut().find(|s| s.output == m.name) {
                s.ui = m.ui;
                s.empty = m.empty;
                s.dirty = true;
                // The menu's program went, or it has other windows now.
                if let Some(menu) = &mut s.menu {
                    match self.live.iter().find(|l| !l.gone && l.item.key == menu.key) {
                        Some(l) => menu.rows = rows(&l.item),
                        None => s.menu = None,
                    }
                }
                // Another window of its, or one less.
                if let Some(k) = s.peek.as_mut().filter(|k| k.closing.is_none()) {
                    let l = self.live.iter().find(|l| !l.gone && l.item.key == k.key);
                    let wins = l.map_or(&[][..], |l| &l.item.windows[..l.item.windows.len().min(PEEKED)]);
                    if wins.is_empty() || self.data.thumbs == Mode::Off {
                        k.shut();
                    } else {
                        k.wins = wins.to_vec();
                    }
                }
                let tall = if s.menu.is_some() || s.peek.is_some() { s.tall.max(tall) } else { tall };
                if (s.strip, s.dots, s.tall) != (m.strip, m.scale, tall) {
                    (s.strip, s.dots, s.tall) = (m.strip, m.scale, tall);
                    s.margins();
                    s.reach(tall);
                    s.layer.commit();
                }
                if m.shoved || zone <= 0 {
                    s.room = None;
                }
                if let Some(r) = s.room.as_ref().filter(|_| s.zone != zone) {
                    r.layer.set_exclusive_zone(zone);
                    r.layer.commit();
                }
                s.zone = zone;
                continue;
            }
            let out = self.outputs.outputs().find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(m.name.as_str()));
            let Some(out) = out else { continue };
            let surface = self.compositor.create_surface(qh);
            if let Ok(region) = Region::new(&self.compositor) {
                surface.set_input_region(Some(region.wl_region()));
            }
            let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
            let viewport = if frac.is_some() { self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ())) } else { None };
            // Under full-screen windows: they have the screen to themselves.
            let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Top, Some("pad-shell-dash"), Some(&out));
            layer.set_anchor(anchor(side));
            if side.flat() { layer.set_size(0, tall) } else { layer.set_size(tall, 0) }
            // The whole monitor is its own; the dock bar it keeps off itself.
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            let s = Surf {
                output: m.name.clone(),
                side,
                room: None,
                strip: m.strip,
                dots: m.scale,
                ui: m.ui,
                layer,
                frac,
                viewport,
                win: None,
                egl: None,
                size: (0, 0),
                scale: 1.0,
                ready: false,
                pending: false,
                dirty: true,
                tall,
                zone,
                empty: m.empty,
                on: false,
                on_edge: false,
                till: None,
                at: 0.0,
                hot: Flow::at(0.0),
                left: Instant::now(),
                show: Flow::at(0.0),
                bare: Flow::at(1.0),
                hits: Vec::new(),
                region: Vec::new(),
                menu: None,
                press: None,
                peek: None,
                want: None,
                quiet: None,
                fed: false,
                walk: None,
                pace: Flow::at(0.0),
            };
            s.margins();
            s.layer.commit();
            self.surfs.push(s);
        }
        for s in self.surfs.iter_mut().filter(|s| s.zone > 0 && s.room.is_none()) {
            let out = self.outputs.outputs().find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(s.output.as_str()));
            let surface = self.compositor.create_surface(qh);
            if let Ok(region) = Region::new(&self.compositor) {
                surface.set_input_region(Some(region.wl_region()));
            }
            let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some("pad-shell-room"), out.as_ref());
            layer.set_anchor(anchor(side));
            if side.flat() { layer.set_size(0, 1) } else { layer.set_size(1, 0) }
            layer.set_exclusive_zone(s.zone);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.commit();
            s.room = Some(Room { layer, buffer: None });
        }
        self.publish();
    }

    fn publish(&self) {
        *HERE.lock().unwrap_or_else(|e| e.into_inner()) =
            self.surfs.iter().filter(|_| !self.data.items.is_empty()).map(|s| s.output.clone()).collect();
        let all: HashMap<String, Rest> = self
            .surfs
            .iter()
            .filter(|s| s.size.0 > 0 && (!self.data.hides || s.empty))
            .filter_map(|s| {
                let width = self.data.mons.iter().find(|m| m.name == s.output)?.size.0 as f32;
                Some((s.output.clone(), Rest { data: self.data.clone(), items: self.data.items.clone(), ui: s.ui, len: s.map().len(), width }))
            })
            .collect();
        let feet = |m: &HashMap<String, Rest>| m.iter().map(|(k, r)| (k.clone(), (r.foot(), r.items.is_empty()))).collect::<HashMap<_, _>>();
        let new = feet(&all);
        let old = REST.lock().unwrap_or_else(|e| e.into_inner()).replace(all);
        // The dock bar's corners are as this one leaves them.
        if old.is_none_or(|o| feet(&o) != new) {
            crate::bar::redraw();
        }
    }

    fn step(&mut self) {
        self.live.retain(|l| !l.gone || l.k.moving());
        if self.surfs.iter().any(|s| s.walk.is_some()) && self.keyed.elapsed() >= crate::docks::IDLE {
            crate::docks::leave();
        }
        for l in &mut self.live {
            // A hop begun is ended.
            if let Some((t, n)) = l.hops {
                let t = t.elapsed().as_secs_f32();
                let ended = (t / HOPS).floor() * HOPS;
                if (n == usize::MAX && t - ended < 0.03 && t > 0.1) || t > WAITS {
                    l.hops = None;
                }
            }
        }
        for i in 0..self.surfs.len() {
            if self.surfs[i].till.is_some_and(|t| t <= Instant::now()) {
                self.surfs[i].till = None;
            }
            let want = self.wanted(&self.surfs[i]);
            let s = &mut self.surfs[i];
            if s.ready && (want || s.left.elapsed() >= LEAVES) {
                s.show.go(if want { 1.0 } else { 0.0 });
            }
            let long = s.press.as_ref().filter(|p| p.touch && !p.spent && !p.drags && p.since.elapsed() >= LONG).map(|p| p.key.clone());
            if let Some(key) = long {
                if let Some(p) = &mut s.press {
                    p.spent = true;
                }
                self.open_menu(i, &key);
            }
            self.peek_step(i);
        }
        self.feed();
        let moving = self.live.iter().any(Live::moving) || self.surfs.iter().any(Surf::moving);
        // One frame more, for where it all came to.
        if moving || self.was_moving {
            for s in &mut self.surfs {
                s.dirty = true;
            }
        }
        self.was_moving = moving;
    }

    /// The thumbnails come and go.
    fn peek_step(&mut self, i: usize) {
        let s = &mut self.surfs[i];
        if s.menu.is_some() || s.press.as_ref().is_some_and(|p| p.drags) {
            s.want = None;
        }
        let shown = s.peek.as_ref().filter(|k| k.closing.is_none()).map(|k| k.key.clone());
        if let Some((key, t)) = &s.want
            && t.elapsed() >= if shown.is_some() { NEXT } else { PEEKS }
        {
            let key = key.clone();
            s.want = None;
            if shown.as_ref() != Some(&key) {
                self.open_peek(i, &key, shown.is_some());
            }
        }
        let s = &mut self.surfs[i];
        let Some(k) = &mut s.peek else { return };
        if k.left.is_some_and(|t| t.elapsed() >= STAYS) {
            k.shut();
        }
        if k.closing.is_some_and(|t| t.elapsed().as_secs_f32() >= PEEK_FADE) {
            self.drop_peek(i);
        }
    }

    /// `on`: others were out, they only change.
    fn open_peek(&mut self, i: usize, key: &str, on: bool) {
        let Some(l) = self.find(key).filter(|_| self.data.thumbs != Mode::Off) else { return };
        let wins = &self.live[l].item.windows;
        if wins.is_empty() {
            return;
        }
        let now = Instant::now();
        let peek = Peek::new(key, wins, if on { now - Duration::from_secs(1) } else { now });
        for j in 0..self.surfs.len() {
            if j != i && self.surfs[j].peek.is_some() {
                self.drop_peek(j);
            }
        }
        let s = &mut self.surfs[i];
        // Room for any of them: no new size from icon to icon.
        let most = if s.side.flat() { WORDS + SHOT } else { SHOT_W.max };
        let tall = edge::fit((self.data.above(s.ui) + (most + AROUND * 2.0 + 12.0) * s.ui).ceil() as u32, s.dots, true).max(s.tall);
        s.peek = Some(peek);
        s.dirty = true;
        if tall != s.tall {
            s.tall = tall;
            s.reach(tall);
            s.layer.commit();
        }
    }

    fn drop_peek(&mut self, i: usize) {
        let tall = self.data.room(self.surfs[i].ui, self.surfs[i].dots);
        let s = &mut self.surfs[i];
        if s.peek.take().is_none() {
            return;
        }
        (s.dirty, s.left) = (true, Instant::now());
        if s.menu.is_none() && s.tall != tall {
            s.tall = tall;
            s.reach(tall);
            s.layer.commit();
        }
    }

    /// Where the pointer is, for the thumbnails; it is on them: true.
    fn peeked(&mut self, i: usize, at: Option<Pos2>) -> bool {
        let over = at.and_then(|at| self.surfs[i].hit(at));
        let has = over.as_ref().and_then(|k| self.find(k)).is_some_and(|l| !self.live[l].item.windows.is_empty());
        let s = &mut self.surfs[i];
        let on = s.peek.as_ref().is_some_and(|k| k.closing.is_none() && at.is_some_and(|at| k.body.contains(at)));
        if let Some(k) = &mut s.peek {
            if (k.hover.is_some() || on) && k.hover != at {
                s.dirty = true;
            }
            k.hover = at.filter(|_| on);
            if on || over.as_ref() == Some(&k.key) {
                k.left = None;
            } else {
                k.left.get_or_insert_with(Instant::now);
            }
        }
        if on {
            s.want = None;
            return true;
        }
        if s.quiet != over {
            s.quiet = None;
        }
        match over.filter(|k| has && self.data.thumbs != Mode::Off && s.quiet.as_ref() != Some(k)) {
            Some(k) => {
                if s.want.as_ref().is_none_or(|w| w.0 != k) {
                    s.want = Some((k, Instant::now()));
                }
            }
            None => s.want = None,
        }
        false
    }

    /// A press on the thumbnails: to the window, or it is closed. False: not
    /// on them.
    fn peek_press(&mut self, i: usize, at: Pos2, middle: bool) -> bool {
        let s = &mut self.surfs[i];
        let Some(k) = s.peek.as_mut().filter(|k| k.closing.is_none() && k.body.contains(at)) else { return false };
        s.dirty = true;
        let on = |all: &[Rect]| all.iter().position(|r| r.contains(at));
        if let Some(w) = on(&k.cells).and_then(|n| k.wins.get(n)) {
            if middle || on(&k.cross).is_some() {
                close(std::slice::from_ref(w));
            } else {
                crate::sfx::play(crate::sfx::Sound::Tab);
                go_to(w);
                k.shut();
            }
        }
        true
    }

    /// The pictures of the windows that are out.
    fn feed(&mut self) {
        let Some(painter) = &mut self.painter else { return };
        let Some(s) = self.surfs.iter_mut().find(|s| s.peek.is_some()) else {
            if self.thumbs.any() && self.gl.bare() {
                self.thumbs.clear(&self.gl, painter);
            }
            return;
        };
        let (Some(k), Some(surf)) = (&s.peek, s.egl) else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        let ids: Vec<&str> = k.wins.iter().map(|w| w.id.as_str()).collect();
        self.thumbs.show(&self.gl, painter, self.data.thumbs, &ids);
        s.fed |= self.thumbs.step(&self.gl, painter);
        // Hyprland tells of no resize: the pictures' own proportions, once
        // they are there.
        for w in s.peek.iter_mut().flat_map(|k| &mut k.wins) {
            if let Some((_, px)) = self.thumbs.picture(&w.id)
                && (w.size.0 * px.y - w.size.1 * px.x).abs() > px.x * px.y * 0.02 * (w.size.1 / px.y).max(0.01)
            {
                w.size = (px.x, px.y);
                s.dirty = true;
            }
        }
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.live.iter().position(|l| !l.gone && l.item.key == key)
    }

    fn start(&mut self, key: &str) {
        let Some(i) = self.find(key) else { return };
        let Some(a) = self.live[i].item.app.clone() else { return };
        self.live[i].hops = Some((Instant::now(), self.live[i].item.windows.len()));
        crate::sfx::play(crate::sfx::Sound::Activate);
        std::thread::spawn(move || apps::launch(&a));
    }

    fn click(&mut self, s: usize, key: &str) {
        if key == APPS {
            // A tap leaves the focus where it was: the menu is to open here.
            let there = format!("dispatch hl.dsp.focus({{ monitor = {} }})", crate::hypr::lua_str(&self.surfs[s].output));
            std::thread::spawn(move || {
                let _ = crate::hypr::request_blocking(&there);
                crate::actions::ask(crate::chord::Action::StartMenu);
            });
            return;
        }
        let Some(i) = self.find(key) else { return };
        let all = &self.live[i].item.windows;
        if all.is_empty() {
            self.start(key);
        } else if let Some(w) = next_window(all, 1) {
            crate::sfx::play(crate::sfx::Sound::Tab);
            go_to(w);
        }
    }

    /// The screen's whole height for the menu: a click beside it shuts it.
    fn open_menu(&mut self, s: usize, key: &str) {
        let Some(i) = self.find(key).filter(|_| key != APPS) else { return };
        let rows = rows(&self.live[i].item);
        let s = &mut self.surfs[s];
        (s.peek, s.want) = (None, None);
        s.menu = Some(Menu { key: key.to_owned(), rows, since: Instant::now(), at: Vec::new(), body: Rect::NOTHING, hover: None });
        s.hot.go(0.0);
        s.dirty = true;
        let bars = (s.strip.0 + s.strip.1).ceil() as u32;
        let full = self.data.mons.iter().find(|m| m.name == s.output).map(|m| if s.side.flat() { m.size.1.saturating_sub(bars) } else { m.size.0 });
        let h = full.map_or(s.tall, |v| edge::fit(v, s.dots, false).max(s.tall));
        if h != s.tall {
            s.tall = h;
            s.reach(h);
            s.layer.commit();
        }
        crate::sfx::play(crate::sfx::Sound::MenuIn);
    }

    fn close_menu(&mut self, s: usize) {
        let tall = self.data.room(self.surfs[s].ui, self.surfs[s].dots);
        let s = &mut self.surfs[s];
        if s.menu.take().is_some() {
            s.tall = tall;
            s.reach(tall);
            s.layer.commit();
            s.left = Instant::now();
            s.dirty = true;
            if s.walk.is_some() {
                s.hot.go(1.0);
            }
        }
    }

    fn act(&mut self, key: &str, a: Act) {
        let Some(i) = self.find(key) else { return };
        match a {
            Act::Go(w) => go_to(&w),
            Act::New => self.start(key),
            Act::Close => close(&self.live[i].item.windows),
            Act::Pin(on) => {
                let mut all = self.pins();
                all.retain(|k| k != key);
                if on {
                    all.push(key.to_owned());
                }
                std::thread::spawn(move || save_pins(&all));
            }
        }
    }

    /// The pinned ones as they stand now.
    fn pins(&self) -> Vec<String> {
        self.live.iter().filter(|l| !l.gone && l.item.pinned && l.item.key != APPS).map(|l| l.item.key.clone()).collect()
    }

    fn of(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.surfs.iter().position(|s| s.layer.wl_surface() == surface)
    }

    fn edge(&mut self, output: &str, bottom: bool, t: Touch) {
        // Only with the dock right under that strip, no dock bar between.
        if self.data.side != (if bottom { Side::Bottom } else { Side::Top }) || self.data.bar.is_some_and(|b| b.0 == bottom) {
            return;
        }
        let Some(i) = self.surfs.iter().position(|s| s.output == output) else { return };
        let map = self.surfs[i].map();
        let there = self.surfs[i].show.to > 0.0;
        match t {
            Touch::At(x) => {
                self.surfs[i].on_edge = true;
                self.moved(i, map.at(x, 1.0));
                if self.surfs[i].menu.is_none() {
                    self.surfs[i].hot.go(1.0);
                }
            }
            Touch::Left => {
                let s = &mut self.surfs[i];
                (s.on_edge, s.left, s.dirty) = (false, Instant::now(), true);
                if !s.on {
                    s.hot.go(0.0);
                }
            }
            Touch::Press => self.down(i, map.at(self.surfs[i].at, 1.0), false),
            Touch::Release => self.up(i),
            Touch::Cancel => {
                if let Some(p) = &mut self.surfs[i].press {
                    p.spent = true;
                }
                self.up(i);
            }
            Touch::Tap(x) if there => {
                self.down(i, map.at(x, 1.0), true);
                self.up(i);
            }
            Touch::Tap(_) => self.surfs[i].till = Some(Instant::now() + CALLED),
        }
    }

    fn down(&mut self, s: usize, at: Pos2, touch: bool) {
        let f = &mut self.surfs[s];
        f.dirty = true;
        // Beyond the edge yet: this one only calls it.
        if f.show.to <= 0.0 {
            f.till = Some(Instant::now() + CALLED);
            return;
        }
        if let Some(m) = &f.menu {
            if m.body.contains(at) {
                let row = m.at.iter().position(|r| r.contains(at));
                let (key, act) = (m.key.clone(), row.map(|i| m.rows[i].1.clone()));
                if let Some(a) = act {
                    self.close_menu(s);
                    self.act(&key, a);
                }
            } else {
                self.close_menu(s);
            }
            return;
        }
        if self.peek_press(s, at, false) {
            return;
        }
        let f = &mut self.surfs[s];
        let x = f.map().along(at);
        f.at = x;
        f.press = f.hit(at).map(|key| Press { key, x, since: Instant::now(), touch, drags: false, spent: false });
    }

    fn moved(&mut self, s: usize, at: Pos2) {
        let cell = (ICON + GAP) * self.surfs[s].ui * self.data.size;
        let f = &mut self.surfs[s];
        f.dirty = true;
        let map = f.map();
        let x = map.along(at);
        f.at = x;
        if let Some(m) = &mut f.menu {
            m.hover = m.at.iter().position(|r| r.contains(at));
            return;
        }
        let Some(p) = &mut f.press else { return };
        if !p.drags && !p.spent && (x - p.x).abs() > cell * 0.35 {
            let pinned = self.live.iter().any(|l| l.item.key == p.key && l.item.pinned && p.key != APPS);
            (p.drags, p.spent) = (pinned, !pinned);
        }
        if !p.drags {
            return;
        }
        // Past the middle of a neighbour: they change places.
        let key = p.key.clone();
        let at: HashMap<&str, f32> = f.hits.iter().map(|(k, r)| (k.as_str(), map.along(r.center()))).collect();
        let Some(i) = self.live.iter().position(|l| l.item.key == key) else { return };
        let swap = |j: usize| self.live.get(j).is_some_and(|l| l.item.pinned && !l.gone && l.item.key != APPS);
        let mid = |j: usize| at.get(self.live[j].item.key.as_str()).copied();
        let to = if i > 0 && swap(i - 1) && mid(i - 1).is_some_and(|m| x < m) {
            i - 1
        } else if swap(i + 1) && mid(i + 1).is_some_and(|m| x > m) {
            i + 1
        } else {
            return;
        };
        self.live.swap(i, to);
        let by = if to < i { -1.0 } else { 1.0 };
        let l = &mut self.live[i];
        l.off = Flow::at(l.off.now() + by);
        l.off.go(0.0);
    }

    fn up(&mut self, s: usize) {
        let Some(p) = self.surfs[s].press.take() else { return };
        self.surfs[s].dirty = true;
        self.surfs[s].left = Instant::now();
        if p.drags {
            let all = self.pins();
            std::thread::spawn(move || save_pins(&all));
        } else if !p.spent {
            let f = &mut self.surfs[s];
            (f.want, f.quiet) = (None, Some(p.key.clone()));
            if let Some(k) = &mut f.peek {
                k.shut();
            }
            self.click(s, &p.key);
        }
    }

    fn render(&mut self, qh: &QueueHandle<Dash>) {
        for s in &mut self.surfs {
            if !(s.dirty || s.fed) || !s.ready || s.pending {
                continue;
            }
            let Some(surf) = s.egl else { continue };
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
            self.pics.turn();
            let (data, live, pics, shots) = (&self.data, &self.live, &mut self.pics, &self.thumbs);
            let mut region = Vec::new();
            let (mut out, backs) =
                crate::glass::record(|| self.ctx.run_ui(raw, |u| region = draw(&faded(u.painter(), s.bare.now()), data, live, s, pics, shots, vec2(w as f32, h as f32))));
            crate::glass::put("dash", &s.output, 1.0, backs);
            crate::theme::reshape(&mut out.shapes);
            crate::emoji::dress(&self.ctx, &mut out);
            let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
            crate::theme::recolor(&mut prims);
            if let Some(p) = &mut self.painter {
                egui_glow::painter::clear(&self.gl.gl, [pw, ph], [0.0; 4]);
                p.paint_and_update_textures([pw, ph], ppp, &prims, &mut out.textures_delta);
            }
            // The windows' pictures alone: the rest is as it was.
            let only = if s.dirty { None } else { s.peek.as_ref().and_then(|k| thumbs::damage(k.pics.iter().copied(), ppp, ph)) };
            (s.dirty, s.fed) = (false, false);
            let wl = s.layer.wl_surface().clone();
            if s.region != region
                && let Ok(r) = Region::new(&self.compositor)
            {
                for [x, y, w, h] in &region {
                    r.add(*x, *y, *w, *h);
                }
                wl.set_input_region(Some(r.wl_region()));
                crate::hover::region("pad-shell-dash", &s.output, region.iter().map(|q| (true, *q)).collect());
                s.region = region;
            }
            wl.frame(qh, wl.clone());
            s.pending = true;
            self.gl.swap(surf, only);
        }
    }
}

/// What the menu of this one offers; the flag: a line over it.
fn rows(i: &Item) -> Vec<(String, Act, bool)> {
    let mut v: Vec<(String, Act, bool)> = i
        .windows
        .iter()
        .take(8)
        .map(|w| (if w.title.is_empty() { i.name.clone() } else { w.title.clone() }, Act::Go(w.clone()), false))
        .collect();
    let any = !v.is_empty();
    if i.app.is_some() {
        v.push((if any { "Новое окно" } else { "Открыть" }.into(), Act::New, any));
        v.push((if i.pinned { "Убрать из дока" } else { "Закрепить в доке" }.into(), Act::Pin(!i.pinned), false));
    }
    if any {
        let n = i.windows.len();
        v.push((if n > 1 { format!("Закрыть все окна ({n})") } else { "Закрыть".into() }, Act::Close, true));
    }
    v
}

fn anchor(side: Side) -> Anchor {
    match side {
        Side::Top => Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
        Side::Bottom => Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        Side::Left => Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
        Side::Right => Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM,
    }
}

fn faded(p: &egui::Painter, k: f32) -> egui::Painter {
    let mut p = p.clone();
    p.multiply_opacity(k);
    p
}

/// How the dock is to be seen.
struct View<'a> {
    ui: f32,
    show: f32,
    /// How much the icons mind the pointer, and where it is.
    hot: f32,
    names: bool,
    at: f32,
    press: Option<&'a Press>,
    /// The keyboard's place among them, and the item it is on.
    walk: Option<(f32, &'a str)>,
    sheet: Option<Sheet>,
}

/// Where the icons start at rest, `n` of them, and how much smaller they are
/// for all of them to fit.
fn start(d: &Data, n: f32, u: f32, len: f32) -> (f32, f32) {
    let off = (d.off() + ENDS) * u;
    let want = n * (ICON + GAP) * u;
    let fit = ((len - off * 2.0) / want.max(1.0)).clamp(0.2, 1.0);
    let x0 = match d.align {
        Align::Left => off,
        Align::Middle => (len - want * fit) / 2.0,
        Align::Right => len - off - want * fit,
    };
    (x0, fit)
}

/// One end of a dock that stands on the edge, as radii.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct End {
    /// Its upper corner, rounded in.
    corner: f32,
    /// Flares: up the screen's side, down into the bottom edge, and up into
    /// a sheet that stands over it.
    up: f32,
    down: f32,
    under: f32,
}

/// The end at `x`, looking to `out` (-1, 1), of a dock `thick` high, with
/// something to flow into at the side there (`joined`) or not.
#[allow(clippy::too_many_arguments)]
fn end(corners: Corners, round: f32, thick: f32, x: f32, out: f32, width: f32, joined: bool, sheet: Option<Sheet>) -> End {
    // To the screen's side that way.
    let side = if out < 0.0 { x } else { width - x };
    let touches = side < 0.5 && joined;
    let mut e = End::default();
    let round = round.min(thick / 2.0);
    let over = sheet.filter(|s| s.stands && s.left - 0.5 <= x && x <= s.right + 0.5);
    // To a sheet's nearer side, when it is that way.
    let to_sheet = |s: &Sheet| if out < 0.0 { x - s.right } else { s.left - x };
    if let Some(s) = over {
        if corners == Corners::Out && !touches {
            let room = if out < 0.0 { x - s.left.max(0.0) } else { s.right.min(width) - x };
            e.under = round.min(room.max(0.0) / 2.0);
        }
    } else {
        // The sheet on its top: what is left beside it, for two corners.
        let room = sheet.filter(|s| s.stands).map_or(f32::MAX, |s| if out < 0.0 { s.left - x } else { x - s.right });
        match corners {
            Corners::Square => {}
            Corners::Out if touches => e.up = round,
            _ => e.corner = round.min(room.max(0.0) / 2.0),
        }
    }
    if corners == Corners::Out && !touches {
        let beside = sheet.filter(|s| !s.stands).map(|s| to_sheet(&s)).filter(|g| *g >= 0.0).map_or(f32::MAX, |g| g / 2.0);
        e.down = round.min(side).min(beside);
    }
    e
}

/// All of it; what of the surface takes the pointer.
fn draw(p: &egui::Painter, d: &Data, live: &[Live], s: &mut Surf, pics: &mut Textures, shots: &Thumbs, size: egui::Vec2) -> Vec<[i32; 4]> {
    let u = s.ui * d.size;
    let show = s.show.now();
    let sheet = crate::stick::on_dock(&s.output).map(|(r, stands)| Sheet { left: r.min, right: r.max, stands });
    let v = View { ui: s.ui, show, hot: s.hot.now(), names: s.hot.to > 0.0 && s.menu.is_none() && s.peek.is_none(), at: s.at, press: s.press.as_ref(), walk: s.walk.as_deref().map(|w| (s.pace.now(), w)), sheet };
    let map = s.map();
    let (body, hits) = paint(p, d, live, &v, pics, map.area);
    s.hits = hits;
    let t = crate::theme::get();
    let int = |r: Rect| [r.left().floor() as i32, r.top().floor() as i32, r.width().ceil() as i32 + 1, r.height().ceil() as i32 + 1];
    if let Some(m) = &mut s.menu {
        let at = s.hits.iter().find(|h| h.0 == m.key).map_or(map.len() / 2.0, |h| map.along(h.1.center()));
        menu(p, m, s.ui, map.side, map.at(at, (d.off() + THICK + 8.0) * u), size, &t);
        return vec![[0, 0, size.x.ceil() as i32, size.y.ceil() as i32]];
    }
    let mut region = Vec::new();
    if show > 0.5 && !live.is_empty() {
        region.push(int(body));
        if s.hot.to > 0.0 {
            region.extend(s.hits.iter().map(|h| int(h.1)));
        }
        if let Some(k) = &mut s.peek
            && let Some(l) = live.iter().find(|l| l.item.key == k.key)
        {
            let at = s.hits.iter().find(|h| h.0 == k.key).map_or(map.len() / 2.0, |h| map.along(h.1.center()));
            peek(p, k, l, d, s.ui, &map, at, pics, shots, &t);
            if k.closing.is_none() {
                region.push(int(k.body));
            }
        }
    }
    if d.hides && !live.is_empty() {
        // The way back: a strip along the edge, as wide as it is. At the
        // sides no gestures' strip helps a finger: a bit more there.
        let (a, b) = (map.along(body.min), map.along(body.max));
        region.push(int(map.rect(a, b, 0.0, if map.side.flat() { 2.0 } else { 3.0 })));
    }
    region
}

/// The dock on its edge of `area`: its body, and where each item is.
fn paint(p: &egui::Painter, d: &Data, live: &[Live], s: &View, pics: &mut Textures, area: Rect) -> (Rect, Vec<(String, Rect)>) {
    let u = s.ui * d.size;
    let there: Vec<f32> = live.iter().map(|l| l.k.now()).collect();
    let n: f32 = there.iter().sum();
    let len = Map { side: d.side, area, drop: 0.0 }.len();
    let (x0, fit) = start(d, n, u, len);
    let (icon, gap, ends, mg, thick) = (ICON * u * fit, GAP * u * fit, ENDS * u, d.off() * u, THICK * u);
    // No more than there is room for.
    let spare = (len - (mg + ends) * 2.0 - n * (icon + gap)).max(0.0);
    let grow = d.grow.min(1.0 + spare / ((icon + gap) * 2.6));
    let t = crate::theme::get();
    let (show, round) = (s.show, d.round * s.ui);
    let flare = if d.corners == Corners::Out && d.style != Style::Bubble { round } else { 0.0 };
    let map = Map { side: d.side, area, drop: (1.0 - show) * (thick + mg + flare) };

    // The keyboard is where a pointer in the middle of its icon would be.
    let at = s.walk.map_or(s.at, |(i, _)| {
        let rest = lay(&there, x0, icon, gap, 1.0, 0.0, 0.0);
        let x = |i: usize| rest.get(i).or(rest.last()).map_or(x0, |s| s.x);
        let i = i.max(0.0);
        x(i as usize) + (x(i as usize + 1) - x(i as usize)) * i.fract()
    });
    let mut slots = lay(&there, x0, icon, gap, grow, s.hot, at);
    // Never off the screen.
    if let (Some(a), Some(b)) = (slots.first().copied(), slots.last().copied()) {
        let (l, r) = (a.x - a.w / 2.0, b.x + b.w / 2.0);
        let by = (mg + ends - l).max(0.0) - (r - (len - mg - ends)).max(0.0);
        for s in &mut slots {
            s.x += by;
        }
    }
    let (first, last) = match (slots.first(), slots.last()) {
        (Some(a), Some(b)) => (a.x - a.w / 2.0, b.x + b.w / 2.0),
        _ => (x0, x0),
    };

    let (from, to) = if d.style == Style::Solid { (0.0, len) } else { (first - ends, last + ends) };
    let body = map.rect(from, to, mg, mg + thick);
    let seen = !live.is_empty() && show > 0.0;
    if seen && d.style == Style::Bubble {
        crate::glass::filled(p, body, 14.0 * u, t.dock());
        p.rect_stroke(body, 14.0 * u, Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
    } else if seen {
        let b = edge::snap(p, body);
        let (edge_on, first_on, last_on) = d.joints();
        let (from, to) = (map.along(b.min), map.along(b.max));
        let mut l = end(d.corners, round, thick, from, -1.0, len, first_on, s.sheet);
        let mut r = end(d.corners, round, thick, to, 1.0, len, last_on, s.sheet);
        // On its edge, or on nothing (the dock bar there is a bubble).
        let mut base = 0.0;
        if !edge_on {
            base = if d.corners == Corners::Square { 0.0 } else { round.min(thick / 2.0) };
            (l.down, r.down) = (0.0, 0.0);
        }
        let middle = map.at((from + to) / 2.0, mg + thick / 2.0);
        let rad = [b.left_top(), b.right_top(), b.right_bottom(), b.left_bottom()].map(|c| {
            let v = c - middle;
            // Off the edge, and towards the last one.
            let (off, on) = (map.dir(0.0, 1.0), map.dir(1.0, 0.0));
            if v.dot(off) < 0.0 {
                base
            } else if v.dot(on) < 0.0 {
                l.corner
            } else {
                r.corner
            }
        });
        edge::body(p, b, rad, t.dock());
        // Its corners as snapped: near the edge, and off it.
        let corner = |x: f32, high: bool| {
            let c = map.at(x, if high { mg + thick } else { mg });
            pos2(if (c.x - b.left()).abs() < (c.x - b.right()).abs() { b.left() } else { b.right() }, if (c.y - b.top()).abs() < (c.y - b.bottom()).abs() { b.top() } else { b.bottom() })
        };
        for (e, x, out) in [(l, from, -1.0), (r, to, 1.0)] {
            edge::flare(p, corner(x, true), map.dir(-out, 1.0), e.up, t.dock());
            edge::flare(p, corner(x, false), map.dir(out, 1.0), e.down, t.dock());
            edge::flare(p, corner(x, true), map.dir(out, -1.0), e.under, t.dock());
        }
    }

    let mut hits = Vec::new();
    let foot = mg + (thick - icon) / 2.0;
    let dragged = s.press.filter(|p| p.drags).map(|p| p.key.clone());
    let mut name: Option<(String, f32, f32)> = None;
    // The dragged one over the others.
    let mut order: Vec<usize> = (0..live.len()).collect();
    order.sort_by_key(|&i| dragged.as_ref() == Some(&live[i].item.key));
    for i in order {
        let (l, slot) = (&live[i], slots[i]);
        let k = there[i];
        let mine = dragged.as_ref() == Some(&l.item.key);
        let x = if mine { s.at } else { slot.x + l.off.now() * (icon + gap) };
        let up = l.hops.map_or(0.0, |(t, _)| hop(t.elapsed().as_secs_f32())) * HOP * u;
        let side = slot.side * k;
        let r = Rect::from_center_size(map.at(x, foot + slot.side / 2.0 + up), vec2(side, side));
        let p = faded(p, k);
        let pressed = s.press.is_some_and(|q| q.key == l.item.key && !q.spent && !q.drags);
        let r = if pressed { r.shrink(side * 0.05) } else { r };
        match &l.item.pic {
            Some(pic) => pics.paint(&p, pic, r),
            None if l.item.key == APPS => {
                p.rect_filled(r, r.width() * 0.26, Color32::from_white_alpha(18));
                crate::panel::windows_icon(&p, r.center(), r.width() * 0.62, LIGHT);
            }
            None => {
                p.rect_filled(r, r.width() * 0.26, Color32::from_rgb(70, 90, 140));
                let first: String = l.item.name.chars().take(1).flat_map(char::to_uppercase).collect();
                p.text(r.center(), egui::Align2::CENTER_CENTER, first, FontId::proportional((side * 0.5).max(1.0)), FG);
            }
        }
        if s.walk.is_some_and(|w| w.1 == l.item.key) {
            p.rect_stroke(r.expand(3.0 * u), r.width() * 0.26 + 3.0 * u, Stroke::new(2.0 * u, LIGHT), StrokeKind::Outside);
        }
        // Its windows as dots, the program in front as a dash.
        let n = l.item.windows.len().min(4);
        if n > 0 {
            let front = l.item.windows.iter().any(|w| w.used == 0);
            let (dot, y) = (1.5 * u, mg + PAD * u * 0.45);
            let c = if front { LIGHT } else { DIM };
            let wide = if front { 7.0 * u } else { 0.0 };
            let all = wide + dot * 2.0 * n as f32 + dot * 1.4 * (n - 1) as f32;
            let mut at = x - all / 2.0;
            for j in 0..n {
                let w = dot * 2.0 + if j == 0 { wide } else { 0.0 };
                let r = map.rect(at, at + w, y - dot, y + dot);
                p.rect_filled(r, dot, c);
                at += w + dot * 1.4;
            }
        }
        // Between the pinned and the rest.
        if !l.item.pinned && i > 0 && live[..i].iter().rev().find(|l| !l.gone).is_some_and(|b| b.item.pinned) {
            let x = slot.x - slot.w / 2.0;
            p.line_segment([map.at(x, foot + icon * 0.85), map.at(x, foot + icon * 0.1)], Stroke::new(1.0, Color32::from_white_alpha(46)));
        }
        if !l.gone {
            let hit = map.rect(slot.x - slot.w / 2.0, slot.x + slot.w / 2.0, 0.0, (foot + slot.side).max(mg + thick));
            if s.names && dragged.is_none() && (l.item.key != APPS || s.walk.is_some()) && (slot.x - slot.w / 2.0..slot.x + slot.w / 2.0).contains(&at) {
                name = Some((l.item.name.clone(), x, foot + slot.side));
            }
            hits.push((l.item.key.clone(), hit));
        }
    }
    if let Some((name, x, high)) = name {
        let mut job = egui::text::LayoutJob::single_section(name, egui::TextFormat::simple(FontId::proportional(11.5 * u), FG));
        job.wrap = egui::text::TextWrapping { max_width: NAME * u, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        let g = p.layout_job(job);
        let size = g.size() + vec2(16.0, 8.0) * u;
        let off = if d.side.flat() { 15.0 * u } else { 7.0 * u + size.x / 2.0 };
        let r = Rect::from_center_size(map.at(x, high + off), size);
        let keep = |lo: f32, hi: f32, a: f32, b: f32| (a + 4.0 - lo).max(0.0) - (hi - b + 4.0).max(0.0);
        let r = r.translate(if d.side.flat() {
            vec2(keep(r.left(), r.right(), area.left(), area.right()), 0.0)
        } else {
            vec2(0.0, keep(r.top(), r.bottom(), area.top(), area.bottom()))
        });
        let p = faded(p, s.hot * show);
        crate::glass::filled(&p, r, 8.0 * u, Color32::from_rgba_unmultiplied(14, 16, 22, 240));
        p.galley(r.center() - g.size() / 2.0, g, FG);
    }
    (body, hits)
}

/// The windows of an icon at `along`, as pictures over it.
#[allow(clippy::too_many_arguments)]
fn peek(p: &egui::Painter, k: &mut Peek, l: &Live, d: &Data, ui: f32, map: &Map, along: f32, pics: &mut Textures, shots: &Thumbs, t: &crate::theme::Theme) {
    let grown = |t: Instant| (t.elapsed().as_secs_f32() / PEEK_FADE).min(1.0);
    let q = k.closing.map_or_else(|| grown(k.since), |c| 1.0 - grown(c));
    let q = 1.0 - (1.0 - q) * (1.0 - q);
    let sizes: Vec<(f32, f32)> = k.wins.iter().map(|w| w.size).collect();
    let flat = map.side.flat();
    let (at, size) = cells(&sizes, flat, map.len() / ui - 16.0);
    let size = size * ui;
    let (wide, deep) = if flat { (size.x, size.y) } else { (size.y, size.x) };
    let low = d.above(ui);
    let from = (along - wide / 2.0).clamp(8.0, (map.len() - wide - 8.0).max(8.0));
    let slid = (1.0 - q) * -8.0 * ui;
    let r = map.rect(from, from + wide, low + slid, low + slid + deep);
    // With the way up from the dock: the pointer does not fall between.
    k.body = map.rect(from, from + wide, (d.off() + THICK) * ui * d.size, low + deep);
    let mut p = p.clone();
    p.multiply_opacity(q);
    crate::glass::filled(&p, r, 14.0 * ui, t.back(18, 20, 27, 246));
    p.rect_stroke(r, 14.0 * ui, Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
    (k.cells, k.pics, k.cross) = (Vec::new(), Vec::new(), Vec::new());
    for (w, at) in k.wins.iter().zip(at) {
        let cell = Rect::from_min_size(r.min + at.min.to_vec2() * ui, at.size() * ui);
        let on = k.hover.is_some_and(|h| cell.contains(h));
        if on {
            p.rect_filled(cell.expand(3.0 * ui), 10.0 * ui, Color32::from_white_alpha(20));
        }
        let mid = cell.top() + (WORDS / 2.0 - 1.0) * ui;
        let cross = Rect::from_center_size(pos2(cell.right() - 10.0 * ui, mid), vec2(20.0, 20.0) * ui);
        let mut left = cell.left() + 4.0 * ui;
        if w.used == 0 {
            p.circle_filled(pos2(left + 2.5 * ui, mid), 2.5 * ui, LIGHT);
            left += 10.0 * ui;
        }
        let words = if w.title.is_empty() { l.item.name.clone() } else { w.title.clone() };
        let mut job = egui::text::LayoutJob::single_section(words, egui::TextFormat::simple(FontId::proportional(12.0 * ui), FG));
        let room = if on { cross.left() } else { cell.right() } - left - 4.0 * ui;
        job.wrap = egui::text::TextWrapping { max_width: room.max(1.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        let g = p.layout_job(job);
        p.galley(pos2(left, mid - g.size().y / 2.0), g, FG);
        if on {
            let hot = k.hover.is_some_and(|h| cross.contains(h));
            if hot {
                p.circle_filled(cross.center(), 9.0 * ui, Color32::from_rgb(200, 70, 60));
            }
            let (c, s) = (cross.center(), 3.5 * ui);
            for v in [vec2(s, s), vec2(s, -s)] {
                p.line_segment([c - v, c + v], Stroke::new(1.5 * ui, if hot { Color32::WHITE } else { DIM }));
            }
        }
        let shot = Rect::from_min_max(pos2(cell.left(), cell.top() + WORDS * ui), cell.max);
        match shots.picture(&w.id) {
            Some((id, px)) => thumbs::paint(&p, thumbs::within(shot, px), 6.0 * ui, id),
            None => {
                p.rect_filled(shot, 6.0 * ui, Color32::from_white_alpha(12));
                if let Some(pic) = l.item.pic.as_ref().filter(|_| shots.hopeless(&w.id)) {
                    pics.paint(&p, pic, Rect::from_center_size(shot.center(), vec2(36.0, 36.0) * ui));
                }
            }
        }
        k.cells.push(cell);
        k.pics.push(shot);
        k.cross.push(cross);
    }
}

/// Beyond the dock from `foot`.
fn menu(p: &egui::Painter, m: &mut Menu, ui: f32, side: Side, foot: Pos2, size: egui::Vec2, t: &crate::theme::Theme) {
    let k = (m.since.elapsed().as_secs_f32() / 0.14).min(1.0);
    let k = 1.0 - (1.0 - k) * (1.0 - k);
    let (row, pad, w) = (34.0 * ui, 6.0 * ui, 250.0 * ui);
    let lines = m.rows.iter().filter(|r| r.2).count() as f32 * 9.0 * ui;
    let h = m.rows.len() as f32 * row + lines + pad * 2.0;
    let x = (foot.x - w / 2.0).clamp(8.0, (size.x - w - 8.0).max(8.0));
    let y = (foot.y - h / 2.0).clamp(8.0, (size.y - h - 8.0).max(8.0));
    let in_ = (1.0 - k) * 10.0 * ui;
    let at = match side {
        Side::Bottom => pos2(x, foot.y - h + in_),
        Side::Top => pos2(x, foot.y - in_),
        Side::Left => pos2(foot.x - in_, y),
        Side::Right => pos2(foot.x - w + in_, y),
    };
    let r = Rect::from_min_size(at, vec2(w, h));
    let mut p = p.clone();
    p.multiply_opacity(k);
    crate::glass::filled(&p, r, 14.0 * ui, t.back(18, 20, 27, 246));
    p.rect_stroke(r, 14.0 * ui, Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
    let mut y = r.top() + pad;
    m.at.clear();
    for (i, (words, act, line)) in m.rows.iter().enumerate() {
        if *line {
            p.hline(r.left() + 14.0 * ui..=r.right() - 14.0 * ui, y + 4.5 * ui, Stroke::new(1.0, Color32::from_white_alpha(26)));
            y += 9.0 * ui;
        }
        let b = Rect::from_min_size(pos2(r.left() + pad, y), vec2(w - pad * 2.0, row));
        if m.hover == Some(i) {
            p.rect_filled(b, 9.0 * ui, Color32::from_white_alpha(18));
        }
        let front = matches!(act, Act::Go(w) if w.used == 0);
        if front {
            p.circle_filled(pos2(b.left() + 9.0 * ui, b.center().y), 2.5 * ui, LIGHT);
        }
        let c = if *act == Act::Close { Color32::from_rgb(255, 120, 110) } else { FG };
        let mut job = egui::text::LayoutJob::single_section(words.clone(), egui::TextFormat::simple(FontId::proportional(13.0 * ui), c));
        job.wrap = egui::text::TextWrapping { max_width: b.width() - 30.0 * ui, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        let g = p.layout_job(job);
        p.galley(pos2(b.left() + 18.0 * ui, b.center().y - g.size().y / 2.0), g, c);
        m.at.push(b);
        y += row;
    }
    m.body = r;
}

fn drop_egl(gl: &Gl, s: &mut Surf) -> bool {
    // Its back out of the common blur too, or that stays.
    crate::glass::gone("dash", &s.output);
    log::info!("apps dock: off {}, {:?} after the profile was written", s.output, crate::profile::age().unwrap_or_default());
    if let Some(e) = s.egl.take() {
        let _ = gl.egl.destroy_surface(gl.display, e);
    }
    s.win = None;
    if let Some(v) = s.viewport.take() {
        v.destroy();
    }
    if let Some(f) = s.frac.take() {
        f.destroy();
    }
    false
}

// ------------------------------------------------------------ Wayland

impl CompositorHandler for Dash {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(i) = self.of(surface) {
            self.surfs[i].pending = false;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Dash {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: wl_output::WlOutput) {
        // What was gathered may have come before the monitors did.
        self.take(self.data.clone(), qh);
    }
    fn update_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.take(self.data.clone(), qh);
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Dash {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        let gl = &self.gl;
        for s in &mut self.surfs {
            s.room.take_if(|r| &r.layer == layer);
        }
        self.surfs.retain_mut(|s| &s.layer != layer || drop_egl(gl, s));
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        if let Some(r) = self.surfs.iter_mut().filter_map(|s| s.room.as_mut()).find(|r| &r.layer == layer) {
            // Nothing to see, but it has to be there.
            if r.buffer.is_none() {
                let Ok((buffer, canvas)) = self.pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888) else { return };
                canvas.fill(0);
                let _ = buffer.attach_to(layer.wl_surface());
                r.buffer = Some(buffer);
            }
            layer.commit();
            return;
        }
        let Some(s) = self.surfs.iter_mut().find(|s| &s.layer == layer) else { return };
        let size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if s.size != size {
            // Its top went elsewhere: the glass under it too.
            crate::glass::moved();
        }
        s.size = size;
        if s.win.is_none() {
            let (w, h) = s.px();
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), w as i32, h as i32) else { return };
            let surf =
                unsafe { self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None) };
            let Ok(surf) = surf else { return };
            s.win = Some(win);
            s.egl = Some(surf);
            let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
            let _ = self.gl.egl.swap_interval(self.gl.display, 0);
        }
        s.ready = true;
        s.fit();
        self.publish();
    }
}

impl TouchHandler for Dash {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        surface: wl_surface::WlSurface,
        _: i32,
        p: (f64, f64),
    ) {
        // A second finger: the first goes on alone.
        let Some(i) = self.of(&surface).filter(|_| self.finger.is_none()) else { return };
        self.finger = Some(surface);
        self.surfs[i].on = true;
        self.down(i, pos2(p.0 as f32, p.1 as f32), true);
        if self.surfs[i].menu.is_none() {
            self.surfs[i].hot.go(1.0);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: i32) {
        let Some(i) = self.finger.take().and_then(|s| self.of(&s)) else { return };
        self.up(i);
        let s = &mut self.surfs[i];
        (s.on, s.left) = (false, Instant::now());
        s.hot.go(0.0);
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: i32, p: (f64, f64)) {
        if let Some(i) = self.finger.as_ref().and_then(|s| self.of(s)) {
            self.moved(i, pos2(p.0 as f32, p.1 as f32));
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        if let Some(i) = self.finger.take().and_then(|s| self.of(&s)) {
            let s = &mut self.surfs[i];
            (s.on, s.left, s.press) = (false, Instant::now(), None);
            s.hot.go(0.0);
            s.dirty = true;
        }
    }
}

impl PointerHandler for Dash {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        self.pointed(events);
    }
}

impl Dash {
    /// The virtual finger's hover (src/hover.rs), as the mouse's motion.
    fn hovered(&mut self, h: crate::hover::Hover) {
        if let Some(surface) = self.surfs.iter().find(|s| s.output == h.at.output).map(|s| s.layer.wl_surface().clone()) {
            self.pointed(&[h.event(&surface)]);
        }
    }

    /// The keyboard comes to the dock of this monitor, or goes.
    fn walked(&mut self, to: Option<String>) {
        self.keyed = Instant::now();
        // From the program in front, else from the first.
        let first = self.live.iter().filter(|l| !l.gone).position(|l| l.item.windows.iter().any(|w| w.used == 0)).unwrap_or(0);
        let key = self.live.iter().filter(|l| !l.gone).nth(first).map(|l| l.item.key.clone());
        for i in 0..self.surfs.len() {
            let mine = to.as_ref() == Some(&self.surfs[i].output);
            if !mine && self.surfs[i].walk.is_none() {
                continue;
            }
            self.close_menu(i);
            let s = &mut self.surfs[i];
            s.walk = key.clone().filter(|_| mine);
            s.pace = Flow::at(first as f32);
            (s.peek, s.want, s.left, s.dirty) = (None, None, Instant::now(), true);
            s.hot.go(if mine || s.on { 1.0 } else { 0.0 });
            s.layer.set_keyboard_interactivity(if s.walk.is_some() { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
            s.layer.commit();
        }
    }

    /// Off the dock, and what is chosen has the focus: Hyprland gives a
    /// window none till the dock has let go of it.
    fn unwalk(&mut self, conn: &Connection) {
        self.walked(None);
        crate::docks::leave();
        let _ = conn.flush();
        std::thread::sleep(Duration::from_millis(40));
    }

    fn key(&mut self, conn: &Connection, k: Keysym) {
        let Some(i) = self.surfs.iter().position(|s| s.walk.is_some()) else { return };
        self.keyed = Instant::now();
        let s = &mut self.surfs[i];
        s.dirty = true;
        let Some(key) = s.walk.clone() else { return };
        // Along the dock; off it, to where the menu opens; back.
        let (back, on, open, shut) = match s.side {
            Side::Bottom => (Keysym::Left, Keysym::Right, Keysym::Up, Keysym::Down),
            Side::Top => (Keysym::Left, Keysym::Right, Keysym::Down, Keysym::Up),
            Side::Left => (Keysym::Up, Keysym::Down, Keysym::Right, Keysym::Left),
            Side::Right => (Keysym::Up, Keysym::Down, Keysym::Left, Keysym::Right),
        };
        let enter = matches!(k, Keysym::Return | Keysym::KP_Enter | Keysym::space);
        if let Some(m) = &mut s.menu {
            let at = m.hover.unwrap_or(0);
            let flat = s.side.flat();
            match k {
                Keysym::Up => m.hover = Some(crate::docks::step(at, m.rows.len(), -1)),
                Keysym::Down | Keysym::Tab => m.hover = Some(crate::docks::step(at, m.rows.len(), 1)),
                Keysym::Escape | Keysym::Menu => self.close_menu(i),
                _ if k == shut && !flat => self.close_menu(i),
                _ if enter => {
                    let Some(a) = m.rows.get(at).map(|r| r.1.clone()) else { return };
                    // One pinned stays in sight.
                    if matches!(a, Act::Pin(_)) { self.close_menu(i) } else { self.unwalk(conn) }
                    self.act(&key, a);
                }
                _ => {}
            }
            return;
        }
        let all: Vec<&str> = self.live.iter().filter(|l| !l.gone).map(|l| l.item.key.as_str()).collect();
        let at = all.iter().position(|a| *a == key).unwrap_or(0);
        let to = match k {
            _ if k == back => crate::docks::step(at, all.len(), -1),
            _ if k == on => crate::docks::step(at, all.len(), 1),
            Keysym::Home => 0,
            Keysym::End => all.len().saturating_sub(1),
            Keysym::Escape => return crate::docks::leave(),
            Keysym::Tab | Keysym::ISO_Left_Tab => return crate::docks::other(),
            _ if k == open || k == Keysym::Menu || (k == Keysym::F10 && self.mods.shift) => {
                self.open_menu(i, &key);
                if let Some(m) = &mut self.surfs[i].menu {
                    m.hover = Some(0);
                }
                return;
            }
            _ if enter => {
                self.unwalk(conn);
                return self.click(i, &key);
            }
            _ => return,
        };
        let key = all.get(to).map(|a| a.to_string());
        let s = &mut self.surfs[i];
        s.walk = key;
        s.pace.go(to as f32);
        crate::sfx::play(crate::sfx::Sound::Navigate);
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        const LEFT: u32 = 0x110;
        const RIGHT: u32 = 0x111;
        const MIDDLE: u32 = 0x112;
        for e in events {
            let Some(i) = self.of(&e.surface) else { continue };
            let at = pos2(e.position.0 as f32, e.position.1 as f32);
            // The mouse took over.
            if self.surfs[i].walk.is_some() && matches!(e.kind, PointerEventKind::Motion { .. } | PointerEventKind::Press { .. }) {
                crate::docks::leave();
            }
            match e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    self.surfs[i].on = true;
                    // On the thumbnails the icons stay as they are.
                    if self.surfs[i].menu.is_none() && self.surfs[i].press.is_none() && self.peeked(i, Some(at)) {
                        continue;
                    }
                    self.moved(i, at);
                    if self.surfs[i].menu.is_none() {
                        self.surfs[i].hot.go(1.0);
                    }
                }
                PointerEventKind::Leave { .. } => {
                    self.peeked(i, None);
                    let s = &mut self.surfs[i];
                    (s.on, s.left) = (false, Instant::now());
                    if !s.on_edge {
                        s.hot.go(0.0);
                    }
                    s.dirty = true;
                }
                PointerEventKind::Press { button: LEFT, .. } => self.down(i, at, false),
                PointerEventKind::Release { button: LEFT, .. } => self.up(i),
                PointerEventKind::Press { button: RIGHT, .. } => {
                    let key = self.surfs[i].hit(at);
                    self.close_menu(i);
                    if let Some(k) = key {
                        self.open_menu(i, &k);
                    }
                }
                PointerEventKind::Press { button: MIDDLE, .. } => {
                    if self.peek_press(i, at, true) {
                        continue;
                    }
                    if let Some(k) = self.surfs[i].hit(at).filter(|_| self.surfs[i].menu.is_none()) {
                        self.start(&k);
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    // Through the windows of the program it is over.
                    self.wheeled += if vertical.discrete != 0 { vertical.discrete as f64 * 10.0 } else { vertical.absolute };
                    if self.wheeled.abs() < 10.0 {
                        continue;
                    }
                    let by = std::mem::take(&mut self.wheeled).signum() as i64;
                    let over = self.surfs[i].hit(at).and_then(|k| self.find(&k));
                    if let Some(w) = over.and_then(|l| next_window(&self.live[l].item.windows, by)) {
                        go_to(w);
                    }
                }
                _ => {}
            }
        }
    }
}

impl KeyboardHandler for Dash {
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

impl SeatHandler for Dash {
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

impl ShmHandler for Dash {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Dash {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Dash {
    fn event(
        d: &mut Self,
        obj: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev
            && let Some(s) = d.surfs.iter_mut().find(|s| s.frac.as_ref() == Some(obj))
        {
            s.scale = scale as f64 / 120.0;
            s.fit();
        }
    }
}

delegate_noop!(Dash: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Dash: ignore wp_viewporter::WpViewporter);
delegate_noop!(Dash: ignore wp_viewport::WpViewport);
delegate_seat!(Dash);
delegate_touch!(Dash);
delegate_pointer!(Dash);
delegate_keyboard!(Dash);
delegate_compositor!(Dash);
delegate_output!(Dash);
delegate_layer!(Dash);
delegate_shm!(Dash);
delegate_registry!(Dash);

#[cfg(test)]
mod tests {
    use super::*;

    fn win(address: &str, class: &str, used: i64) -> Win {
        Win { address: address.into(), title: String::new(), class: class.into(), ws: 1, used, id: address.into(), size: (1600.0, 900.0) }
    }

    fn item(key: &str) -> Item {
        Item { key: key.into(), name: key.into(), pic: None, app: None, windows: Vec::new(), pinned: true }
    }

    #[test]
    fn what_is_under_the_pointer_stays_there() {
        let there = [1.0; 7];
        for at in [12.0, 100.0, 133.0, 240.0] {
            let (cell, x0) = (36.0, 10.0);
            let cold = lay(&there, x0, 28.0, 8.0, 1.6, 0.0, at);
            let hot = lay(&there, x0, 28.0, 8.0, 1.6, 1.0, at);
            let i = ((at - x0) / cell) as usize;
            assert!(hot[i].x - hot[i].w / 2.0 <= at && at <= hot[i].x + hot[i].w / 2.0);
            assert_eq!(cold[i].side, 28.0);
            assert!(hot[i].side > 28.0 * 1.4);
            // Side by side still.
            assert!(hot.windows(2).all(|w| (w[0].x + w[0].w / 2.0 - (w[1].x - w[1].w / 2.0)).abs() < 0.01));
        }
    }

    #[test]
    fn ends_flow_into_what_they_touch() {
        let (r, t, w) = (16.0, 60.0, 1000.0);
        let e = |x, out, sheet| end(Corners::Out, r, t, x, out, w, true, sheet);
        // In the corner of the screen: up its side. In the middle: down.
        assert_eq!(e(0.0, -1.0, None), End { up: r, ..End::default() });
        assert_eq!(e(300.0, 1.0, None), End { corner: r, down: r, ..End::default() });
        // Near the side there is less room for it.
        assert_eq!(e(990.0, 1.0, None).down, 10.0);
        // Under a sheet on the right: no corner of its own, into the sheet.
        let sheet = |stands| Some(Sheet { left: 600.0, right: 1000.0, stands });
        assert_eq!(e(1000.0, 1.0, sheet(true)), End::default());
        assert_eq!(e(700.0, 1.0, sheet(true)), End { under: r, down: r, ..End::default() });
        assert_eq!(e(590.0, -1.0, sheet(true)).corner, 5.0);
        // Beside one that goes down to the edge: half of the gap each.
        assert_eq!(e(580.0, 1.0, sheet(false)).down, 10.0);
        assert_eq!(end(Corners::Square, r, t, 300.0, 1.0, w, true, None), End::default());
        assert_eq!(end(Corners::In, r, t, 0.0, -1.0, w, true, None).corner, r);
        // Nothing to flow into there: round, and no flare.
        assert_eq!(end(Corners::Out, r, t, 0.0, -1.0, w, false, None), End { corner: r, ..End::default() });
    }

    #[test]
    fn each_side_is_the_same_dock_turned() {
        let area = Rect::from_min_max(pos2(0.0, 40.0), pos2(1000.0, 640.0));
        let m = |side| Map { side, area, drop: 0.0 };
        assert_eq!(m(Side::Bottom).at(100.0, 10.0), pos2(100.0, 630.0));
        assert_eq!(m(Side::Top).at(100.0, 10.0), pos2(100.0, 50.0));
        assert_eq!(m(Side::Left).at(100.0, 10.0), pos2(10.0, 140.0));
        assert_eq!(m(Side::Right).at(100.0, 10.0), pos2(990.0, 140.0));
        for s in [Side::Top, Side::Bottom, Side::Left, Side::Right] {
            let m = m(s);
            assert_eq!(m.along(m.at(123.0, 7.0)), 123.0);
            assert_eq!(m.at(5.0, 5.0) + m.dir(1.0, 2.0), m.at(6.0, 7.0));
        }
    }

    #[test]
    fn many_icons_get_smaller() {
        let d = Data { size: 1.0, ..Data::default() };
        assert_eq!(start(&d, 5.0, 1.0, 600.0).1, 1.0);
        let (x0, fit) = start(&d, 40.0, 1.0, 600.0);
        assert!(fit < 0.5 && x0 >= ENDS);
        assert!((x0 * 2.0 + 40.0 * (ICON + GAP) * fit - 600.0).abs() < 0.01);
    }

    #[test]
    fn thumbnails_fit_along_the_dock() {
        let wide = (1600.0, 900.0);
        let (all, size) = cells(&[wide, (900.0, 1600.0)], true, 1200.0);
        assert_eq!(all[0].height(), WORDS + SHOT);
        assert!(all[1].left() >= all[0].right() && all[1].width() < all[0].width());
        assert_eq!(size.x, all[1].right() + AROUND);
        // Too many: smaller, within what there is.
        for flat in [true, false] {
            let (all, size) = cells(&[wide; 8], flat, 900.0);
            assert_eq!(all.len(), 8);
            assert!((if flat { size.x } else { size.y }) <= 900.5, "{size:?}");
        }
    }

    #[test]
    fn a_click_goes_round_the_windows() {
        let all = [win("a", "x", 2), win("b", "x", 0), win("c", "x", 1)];
        assert_eq!(next_window(&all, 1).unwrap().address, "c");
        assert_eq!(next_window(&all, -1).unwrap().address, "a");
        // Another program in front: to the one used last.
        assert_eq!(next_window(&[win("a", "x", 5), win("b", "x", 3)], 1).unwrap().address, "b");
        assert!(next_window(&[win("a", "x", 0)], 1).is_none());
    }

    #[test]
    fn those_gone_stay_till_faded() {
        let mut live = Vec::new();
        merge(&mut live, vec![item("a"), item("b"), item("c")], true);
        merge(&mut live, vec![item("a"), item("c"), item("d")], false);
        let keys: Vec<(&str, bool)> = live.iter().map(|l| (l.item.key.as_str(), l.gone)).collect();
        assert_eq!(keys, [("a", false), ("b", true), ("c", false), ("d", false)]);
        // Nothing slid: the order of those that stayed is the same.
        assert!(live.iter().all(|l| l.off.to == 0.0 && !l.off.moving()));
        merge(&mut live, vec![item("c"), item("a"), item("d")], false);
        assert!(live.iter().any(|l| l.item.key == "a" && l.off.moving()));
    }

    #[test]
    fn items_pinned_first_then_as_opened() {
        let mut k = Known { read: Some(Instant::now()), px: 48, pins: vec!["b".into()], ..Default::default() };
        for c in ["a", "b", "c"] {
            k.pics.insert(c.into(), None);
        }
        let got = k.items(vec![win("1", "c", 0), win("2", "a", 1)], false);
        assert_eq!(got.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["c", "a"]);
        // The pinned one runs now; the rest keep their places.
        let got = k.items(vec![win("2", "a", 0), win("3", "b", 2), win("1", "c", 1)], true);
        assert_eq!(got.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), [APPS, "b", "c", "a"]);
    }
}
