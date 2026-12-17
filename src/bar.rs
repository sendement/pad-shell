//! The dock bar: clock, battery, TDP, Bluetooth gear and the pad's mode
//! along an edge of each monitor. Big in the game profile, small in the PC
//! one; windows keep clear of it. Over full-screen windows only "islands"
//! show: the items chosen for that, each on its own, not clickable.
//!
//! Two threads: one gathers (sysfs, UPower, Hyprland's events), one draws
//! (egui on layer-shell surfaces).

use crate::config::Config;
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
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_touch,
    registry_handlers,
};
use std::time::{Duration, Instant, SystemTime};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Proxy, QueueHandle};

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
    Mode(PadMode),
    Data(Data),
    /// The notifications or the tray changed.
    Own,
}

/// The bar's items: id, words (for settings).
pub const ITEMS: &[(&str, &str, &str)] = &[
    ("mode", "Pad mode", "Режим геймпада"),
    ("clock", "Clock", "Часы"),
    ("tray", "Background programs (PC profile)", "Лоток (в профиле ПК)"),
    ("notes", "Notifications", "Уведомления"),
    ("devices", "Bluetooth gear", "Bluetooth-аксессуары"),
    ("tdp", "TDP", "TDP"),
    ("battery", "Battery", "Батарея"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// UPower's kind: "gaming-input", "headset", "headphones", "mouse", "keyboard"…
    pub kind: String,
    pub name: String,
    pub pct: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mon {
    pub name: String,
    pub ui: f32,
    /// A full-screen window is in front.
    pub fullscreen: bool,
}

/// Everything shown, gathered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Data {
    /// Percent, charging, watts.
    pub battery: Option<(u8, bool)>,
    /// The sustained power limit, W.
    pub tdp: Option<u32>,
    pub devices: Vec<Device>,
    pub game_profile: bool,
    pub monitors: Vec<Mon>,
    /// The settings that shape the bar.
    pub on: bool,
    pub bottom: bool,
    pub size: f32,
    pub items: Vec<String>,
    pub islands: Vec<String>,
}

/// What the bar shows now, for drawing it elsewhere too (the switcher).
static NOW: std::sync::Mutex<Option<(Data, PadMode)>> = std::sync::Mutex::new(None);

fn tell(data: &Data, mode: PadMode) {
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some((data.clone(), mode));
}

/// What the pad does, and whether the console profile is on.
pub fn state() -> (PadMode, bool) {
    match &*NOW.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((d, m)) => (*m, d.game_profile),
        None => (PadMode::Games, true),
    }
}

/// Fill in what [`paint_over`] shows with no bar running (for tests).
pub fn gather_once() {
    tell(&gather(devices()), PadMode::Games);
}

/// What the bar takes of the top and the bottom of a monitor, logical px.
pub fn strip(ui_scale: f32) -> (f32, f32) {
    match &*NOW.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((d, _)) if d.on && d.bottom => (0.0, height(d, ui_scale) as f32),
        Some((d, _)) if d.on => (height(d, ui_scale) as f32, 0.0),
        _ => (0.0, 0.0),
    }
}

/// The bar's picture over something full-screen that hides the bar itself.
/// `ui_scale` is the monitor's, `z` logical pixels to a point of `ui`;
/// `full`: 1 = the bar, 0 = islands, between = one turning into the other.
/// Returns how much of the bottom edge it takes, in points.
pub fn paint_over(ui: &mut egui::Ui, ui_scale: f32, z: f32, full: f32) -> f32 {
    let Some((data, mode)) = NOW.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return 0.0 };
    if !data.on {
        return 0.0;
    }
    let screen = ui.max_rect();
    let clock = clock();
    let look = Look { ui: ui_scale * data.size / z, big: data.game_profile };
    let bar = height(&data, ui_scale);
    for (kind, a) in [(Kind::Islands, 1.0 - full), (Kind::Bar, full)] {
        if a <= 0.0 {
            continue;
        }
        let h = island_or_bar(bar, kind) as f32 / z;
        let top = if data.bottom { screen.bottom() - h } else { screen.top() };
        ui.scope(|ui| {
            ui.multiply_opacity(a);
            draw(ui, kind, &data, mode, &clock, look, (screen.width(), h), top, &mut Vec::new());
        });
    }
    if data.bottom { bar as f32 / z * full } else { 0.0 }
}

pub fn spawn() -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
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
    let gather = tx.clone();
    std::thread::Builder::new().name("bar-data".into()).spawn(move || gather_loop(gather))?;
    Ok(tx)
}

// ------------------------------------------------------------ gathering

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn battery() -> Option<(u8, bool)> {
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

fn tdp() -> Option<u32> {
    for path in [
        "/sys/class/firmware-attributes/asus-armoury/attributes/ppt_pl1_spl/current_value",
        "/sys/devices/platform/asus-nb-wmi/ppt_pl1_spl",
    ] {
        if let Some(v) = read(path).and_then(|v| v.parse().ok()) {
            return Some(v);
        }
    }
    None
}

/// Battery-powered gear UPower knows (Bluetooth headsets, pads, mice…).
fn devices() -> Vec<Device> {
    let Ok(out) = std::process::Command::new("upower").arg("-d").output() else { return Vec::new() };
    parse_devices(&String::from_utf8_lossy(&out.stdout))
}

fn parse_devices(text: &str) -> Vec<Device> {
    let mut list = Vec::new();
    for block in text.split("\nDevice: ").skip(0) {
        if block.contains("DisplayDevice") || block.contains("line_power") {
            continue;
        }
        let mut kind = None;
        let (mut name, mut pct, mut supply) = (String::new(), None, false);
        for line in block.lines().skip(1) {
            let t = line.trim();
            if line.starts_with("  ") && !line.starts_with("   ") && !t.contains(':') && !t.is_empty() {
                kind.get_or_insert(t.to_owned());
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
            list.push(Device { kind, name, pct });
        }
    }
    list
}

/// Monitors and whether a full-screen window is in front on each.
fn monitors(cfg: &Config) -> Vec<Mon> {
    let get = |what: &str| -> Option<serde_json::Value> {
        serde_json::from_str(&crate::hypr::request_blocking(&format!("j/{what}")).ok()?).ok()
    };
    let (Some(mons), Some(clients)) = (get("monitors"), get("clients")) else { return Vec::new() };
    let clients = clients.as_array().cloned().unwrap_or_default();
    mons.as_array()
        .map(|a| {
            a.iter()
                .map(|m| {
                    let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
                    let ws = m["activeWorkspace"]["id"].as_i64();
                    let special = m["specialWorkspace"]["id"].as_i64().filter(|&i| i != 0);
                    let fullscreen = clients.iter().any(|c| {
                        let w = c["workspace"]["id"].as_i64();
                        (w == ws || (special.is_some() && w == special)) && c["fullscreen"].as_i64() == Some(2)
                    });
                    Mon {
                        name: m["name"].as_str().unwrap_or_default().to_owned(),
                        ui: cfg.ui_scale((f("width"), f("height")), f("scale").max(0.1), (f("physicalWidth"), f("physicalHeight"))),
                        fullscreen,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn gather(devices: Vec<Device>) -> Data {
    let cfg = Config::load();
    Data {
        battery: battery(),
        tdp: tdp(),
        devices,
        game_profile: crate::profile::current() != "pc",
        monitors: monitors(&cfg),
        on: cfg.bar,
        bottom: cfg.bar_edge == "bottom",
        size: cfg.bar_size.clamp(0.5, 2.0),
        items: cfg.bar_items.clone(),
        islands: cfg.bar_islands.clone(),
    }
}

/// Gathers now and then, and at once when Hyprland's windows change.
fn gather_loop(tx: channel::Sender<Cmd>) {
    // Hyprland's events only wake us; what they mean is asked for again.
    let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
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
                        let what = line.split(">>").next().unwrap_or_default();
                        if matches!(
                            what,
                            "fullscreen" | "workspacev2" | "focusedmonv2" | "activespecialv2" | "monitoraddedv2"
                                | "monitorremovedv2" | "closewindow" | "openwindow" | "movewindowv2"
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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Bar,
    Islands,
}

struct Surf {
    output: String,
    kind: Kind,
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
    hits: Vec<(Which, Rect)>,
}

struct Bar {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    /// The icon the mouse is on.
    over: Option<Which>,
    compositor: CompositorState,
    layer_shell: LayerShell,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    surfs: Vec<Surf>,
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
        over: None,
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        gl,
        painter,
        ctx: egui::Context::default(),
        surfs: Vec::new(),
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
                    Cmd::Mode(m) => {
                        b.mode = m;
                        tell(&b.data, m);
                        b.dirty_all();
                    }
                    Cmd::Own => b.dirty_all(),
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
        event_loop.dispatch(Some(Duration::from_secs(1)), &mut b)?;
        let m = now_minute();
        if m != b.minute {
            b.minute = m;
            b.dirty_all();
        }
        b.render(&qh);
        let _ = conn.flush();
    }
}

fn now_minute() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64 / 60).unwrap_or(0)
}

/// "HH:MM", local time.
fn clock() -> String {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    }
}

/// Bar height, logical px, on a monitor of this zoom.
fn height(d: &Data, ui: f32) -> u32 {
    let base = if d.game_profile { 26.0 } else { 17.0 };
    (base * ui * d.size).round() as u32
}

impl Bar {
    fn dirty_all(&mut self) {
        for s in &mut self.surfs {
            s.dirty = true;
        }
    }

    /// Make or drop surfaces so each monitor has what it should.
    fn layout(&mut self, qh: &QueueHandle<Bar>) {
        let mut want: Vec<(String, Kind, f32)> = Vec::new();
        if self.data.on {
            for m in &self.data.monitors {
                // Over a full-screen window: islands only. The bar is still
                // there but empty (see `render`): its place stays taken, or
                // windows elsewhere would be resized there and back.
                want.push((m.name.clone(), Kind::Bar, m.ui));
                if m.fullscreen && !self.data.islands.is_empty() {
                    want.push((m.name.clone(), Kind::Islands, m.ui));
                }
            }
        }
        let bottom = self.data.bottom;
        // Gone, or now of another size or edge: made again.
        let heights: Vec<u32> = want.iter().map(|w| height(&self.data, w.2)).collect();
        let keep: Vec<bool> = self
            .surfs
            .iter()
            .map(|s| {
                want.iter().zip(&heights).any(|(w, h)| {
                    w.0 == s.output && w.1 == s.kind && (w.2 - s.ui).abs() < 0.001 && s.size.1 == island_or_bar(*h, s.kind)
                }) && s.bottom == bottom
            })
            .collect();
        let mut i = 0;
        self.surfs.retain_mut(|s| {
            let k = keep[i];
            i += 1;
            if !k && let Some(surf) = s.egl_surface.take() {
                let _ = self.gl.egl.destroy_surface(self.gl.display, surf);
            }
            k
        });
        for (w, h) in want.iter().zip(heights) {
            if self.surfs.iter().any(|s| s.output == w.0 && s.kind == w.1) {
                continue;
            }
            let out = self
                .outputs
                .outputs()
                .find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(w.0.as_str()));
            let Some(out) = out else { continue };
            let surface = self.compositor.create_surface(qh);
            if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
                surface.set_input_region(Some(region.wl_region()));
            }
            let (layer_kind, name) = match w.1 {
                Kind::Bar => (Layer::Top, "pad-shell-bar"),
                Kind::Islands => (Layer::Overlay, "pad-shell-islands"),
            };
            let layer = self.layer_shell.create_layer_surface(qh, surface, layer_kind, Some(name.to_owned()), Some(&out));
            let edge = if bottom { Anchor::BOTTOM } else { Anchor::TOP };
            layer.set_anchor(edge | Anchor::LEFT | Anchor::RIGHT);
            let hh = island_or_bar(h, w.1);
            layer.set_size(0, hh);
            // The bar keeps windows clear of it; islands lie over them.
            layer.set_exclusive_zone(if w.1 == Kind::Bar { hh as i32 } else { -1 });
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.commit();
            self.surfs.push(Surf {
                output: w.0.clone(),
                kind: w.1,
                ui: w.2,
                bottom,
                layer,
                egl_window: None,
                egl_surface: None,
                size: (0, hh),
                configured: false,
                frame_pending: false,
                dirty: true,
                hits: Vec::new(),
            });
        }
    }

    fn render(&mut self, qh: &QueueHandle<Bar>) {
        let clock = clock();
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            if !s.dirty || !s.configured || s.frame_pending {
                continue;
            }
            let Some(surf) = s.egl_surface else { continue };
            if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
                continue;
            }
            let (w, h) = s.size;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32))),
                max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
                ..Default::default()
            };
            let look = Look { ui: s.ui * self.data.size, big: self.data.game_profile };
            let (kind, data, mode) = (s.kind, &self.data, self.mode);
            let empty = kind == Kind::Bar && data.monitors.iter().any(|m| m.name == s.output && m.fullscreen);
            let mut hits = Vec::new();
            let mut out = self.ctx.run_ui(raw, |ui| {
                hits.clear();
                if !empty {
                    draw(ui, kind, data, mode, &clock, look, (w as f32, h as f32), 0.0, &mut hits)
                }
            });
            let prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), 1.0);
            if let Some(p) = &mut self.painter {
                egui_glow::painter::clear(&self.gl.gl, [w, h], [0.0, 0.0, 0.0, 0.0]);
                p.paint_and_update_textures([w, h], 1.0, &prims, &mut out.textures_delta);
            }
            let s = &mut self.surfs[i];
            s.dirty = false;
            let wl = s.layer.wl_surface().clone();
            // Islands lie over games: nothing there takes a touch.
            if kind == Kind::Bar
                && s.hits != hits
                && let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor)
            {
                for (_, r) in &hits {
                    region.add(r.left() as i32, 0, r.width().ceil() as i32, h as i32);
                }
                wl.set_input_region(Some(region.wl_region()));
                log::debug!("dock: {hits:?}");
                s.hits = hits;
            }
            wl.frame(qh, wl.clone());
            s.frame_pending = true;
            let _ = self.gl.egl.swap_buffers(self.gl.display, surf);
        }
    }
}

/// Islands are a little lower than the bar and sit off the edge.
fn island_or_bar(h: u32, kind: Kind) -> u32 {
    match kind {
        Kind::Bar => h,
        Kind::Islands => (h as f32 * 1.25).round() as u32,
    }
}

#[derive(Clone, Copy)]
struct Look {
    ui: f32,
    big: bool,
}

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);

/// One item drawn from `x` (left edge) at mid-height `y`; its width.
fn item(p: &egui::Painter, id: &str, d: &Data, mode: PadMode, clock: &str, lk: Look, x: f32, y: f32, measure: bool) -> f32 {
    let fs = if lk.big { 15.0 } else { 11.0 } * lk.ui;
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
        "mode" => {
            let (words, col) = match mode {
                PadMode::Games => ("Игра", DIM),
                PadMode::Sticks => ("Стики", Color32::from_rgb(140, 190, 255)),
                PadMode::Desk => ("ПК", Color32::from_rgb(255, 200, 110)),
            };
            if !measure {
                pad_icon(p, pos2(x + icon * 0.65, y), icon, col);
            }
            icon * 1.3 + gap + text(words, x + icon * 1.3 + gap, col)
        }
        "tdp" => {
            let Some(w) = d.tdp else { return 0.0 };
            text(&format!("{w} Вт"), x, FG)
        }
        "tray" => {
            // In the game profile the panel has them.
            let (n, alert) = tray::count();
            if n == 0 || d.game_profile {
                return 0.0;
            }
            if !measure {
                let c = pos2(x + icon * 0.6, y);
                crate::panel::tray_icon(p, c, icon * 1.1, FG);
                if alert {
                    p.circle_filled(c + vec2(icon * 0.5, -icon * 0.4), icon * 0.2, Color32::from_rgb(255, 110, 100));
                }
            }
            icon * 1.2
        }
        "notes" => {
            let n = notes::unread();
            if n == 0 {
                return 0.0;
            }
            let col = Color32::from_rgb(140, 190, 255);
            if !measure {
                crate::panel::bell_icon(p, pos2(x + icon * 0.5, y), icon * 1.1, col);
            }
            icon + gap * 0.7 + text(&n.to_string(), x + icon + gap * 0.7, col)
        }
        "battery" => {
            let Some((pct, charging)) = d.battery else { return 0.0 };
            let col = if pct <= 15 && !charging { Color32::from_rgb(255, 110, 100) } else { FG };
            if !measure {
                battery_icon(p, pos2(x, y), icon, pct, charging, col);
            }
            icon * 1.5 + gap + text(&format!("{pct} %"), x + icon * 1.5 + gap, col)
        }
        "devices" => {
            let mut at = x;
            for (n, dev) in d.devices.iter().enumerate() {
                if n > 0 {
                    at += gap * 2.0;
                }
                let col = if dev.pct <= 15 { Color32::from_rgb(255, 110, 100) } else { FG };
                if !measure {
                    device_icon(p, pos2(at + icon * 0.6, y), icon, &dev.kind, DIM);
                }
                at += icon * 1.2 + gap * 0.6;
                at += text(&format!("{} %", dev.pct), at, col);
            }
            at - x
        }
        _ => 0.0,
    }
}

/// `w` × `h` with its top edge at `top`.
#[allow(clippy::too_many_arguments)]
fn draw(ui: &mut egui::Ui, kind: Kind, d: &Data, mode: PadMode, clock: &str, lk: Look, (w, h): (f32, f32), top: f32, hits: &mut Vec<(Which, Rect)>) {
    let p = ui.painter();
    let shown: Vec<&str> = match kind {
        Kind::Bar => d.items.iter().map(String::as_str).collect(),
        // The tray is for the mouse.
        Kind::Islands => d.islands.iter().map(String::as_str).filter(|i| *i != "tray").collect(),
    };
    let has = |id: &str| shown.contains(&id) && item(p, id, d, mode, clock, lk, 0.0, 0.0, true) > 0.0;
    let pad = 10.0 * lk.ui;
    let gap = 14.0 * lk.ui;
    // Where items go: the pad's mode left, the clock in the middle, the
    // rest right.
    let left: Vec<&str> = ["mode"].into_iter().filter(|i| has(i)).collect();
    let mid: Vec<&str> = ["clock"].into_iter().filter(|i| has(i)).collect();
    let right: Vec<&str> = ["tray", "notes", "devices", "tdp", "battery"].into_iter().filter(|i| has(i)).collect();
    let width = |id: &str| item(p, id, d, mode, clock, lk, 0.0, 0.0, true);
    match kind {
        Kind::Bar => {
            p.rect_filled(Rect::from_min_size(pos2(0.0, top), vec2(w, h)), 0.0, Color32::from_rgba_unmultiplied(14, 16, 22, 225));
            let y = top + h / 2.0;
            let mut x = pad;
            for id in &left {
                x += item(p, id, d, mode, clock, lk, x, y, false) + gap;
            }
            for id in &mid {
                let iw = width(id);
                item(p, id, d, mode, clock, lk, (w - iw) / 2.0, y, false);
            }
            let total: f32 = right.iter().map(|id| width(id)).sum::<f32>() + gap * right.len().saturating_sub(1) as f32;
            let mut x = w - pad - total;
            for id in &right {
                let iw = item(p, id, d, mode, clock, lk, x, y, false);
                let which = match *id {
                    "tray" => Some(Which::Tray),
                    "notes" => Some(Which::Notes),
                    _ => None,
                };
                if let Some(which) = which {
                    hits.push((which, Rect::from_min_max(pos2(x - gap / 2.0, top), pos2(x + iw + gap / 2.0, top + h))));
                }
                x += iw + gap;
            }
        }
        Kind::Islands => {
            // Each item a pill of its own, off the edge.
            let ph = h * 0.8;
            let off = (h - ph) / 2.0;
            let y = top + if d.bottom { h - off - ph / 2.0 } else { off + ph / 2.0 };
            let pill = |x: f32, iw: f32| {
                let r = Rect::from_min_size(pos2(x - ph * 0.45, y - ph / 2.0), vec2(iw + ph * 0.9, ph));
                p.rect_filled(r, ph / 2.0, Color32::from_rgba_unmultiplied(10, 12, 18, 190));
                p.rect_stroke(r, ph / 2.0, Stroke::new(1.0, Color32::from_white_alpha(28)), egui::StrokeKind::Inside);
            };
            let edge = pad + ph * 0.45;
            let mut x = edge;
            for id in &left {
                let iw = width(id);
                pill(x, iw);
                item(p, id, d, mode, clock, lk, x, y, false);
                x += iw + ph + gap * 0.5;
            }
            for id in &mid {
                let iw = width(id);
                let x = (w - iw) / 2.0;
                pill(x, iw);
                item(p, id, d, mode, clock, lk, x, y, false);
            }
            let mut x = w - edge;
            for id in right.iter().rev() {
                let iw = width(id);
                x -= iw;
                pill(x, iw);
                item(p, id, d, mode, clock, lk, x, y, false);
                x -= ph + gap * 0.5;
            }
        }
    }
}

fn battery_icon(p: &egui::Painter, at: Pos2, s: f32, pct: u8, charging: bool, col: Color32) {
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

fn pad_icon(p: &egui::Painter, c: Pos2, s: f32, col: Color32) {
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
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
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
        let (w, h) = (s.size.0 as i32, s.size.1 as i32);
        match &s.egl_window {
            Some(win) => win.resize(w, h, 0, 0),
            None => {
                let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), w, h) else { return };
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
        s.configured = true;
        s.dirty = true;
    }
}

impl ProvidesRegistryState for Bar {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Bar {
    fn icon_at(&self, surface: &wl_surface::WlSurface, x: f64) -> Option<(Which, popup::Place)> {
        let s = self.surfs.iter().find(|s| s.layer.wl_surface() == surface)?;
        let (which, r) = s.hits.iter().find(|h| (h.1.left()..h.1.right()).contains(&(x as f32)))?;
        Some((*which, popup::Place { output: s.output.clone(), ui: s.ui, x: r.center().x, bottom: s.bottom }))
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
        _: i32,
        p: (f64, f64),
    ) {
        if let Some((which, at)) = self.icon_at(&surface, p.0) {
            popup::send(popup::Cmd::Dock { which, at, tap: true });
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: i32) {}
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: i32, _: (f64, f64)) {}
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {}
}

impl PointerHandler for Bar {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let on = match e.kind {
                PointerEventKind::Leave { .. } => None,
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => self.icon_at(&e.surface, e.position.0),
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
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

delegate_compositor!(Bar);
delegate_output!(Bar);
delegate_layer!(Bar);
delegate_registry!(Bar);
delegate_seat!(Bar);
delegate_touch!(Bar);
delegate_pointer!(Bar);

#[cfg(test)]
mod tests {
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
        assert_eq!((d[0].kind.as_str(), d[0].name.as_str(), d[0].pct), ("headset", "Technics EAH-AZ100", 70));
    }
}
