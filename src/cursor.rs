//! The virtual fingers' circles: a small overlay surface per finger that
//! moves over the screen. Drawn by the CPU when its look changes and only
//! moved after that; it takes no input, so the touches made under it reach
//! the windows.
//!
//! A finger's lower trigger turns its circle into a magnifier: it grows and
//! shows the window under it, bigger. The picture comes from that window
//! alone (a picture of the screen would hold the magnifier itself).
//!
//! Runs on its own thread with its own Wayland connection, driven by
//! [`Cmd`]s.

use crate::capture::{Capture, Live};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm, registry_handlers,
};
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};

/// How many fingers there can be (right stick, left stick).
pub const FINGERS: usize = 2;

/// How the circles look.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// "ring" (as it always was), "dot", "target", "cross" or "halo".
    pub style: String,
    /// "white", "blue", "green", "yellow", "pink" or "red".
    pub color: String,
    /// A dark edge, so it shows on light pictures.
    pub outline: bool,
    pub shadow: bool,
    pub glow: bool,
    /// 0..1.
    pub opacity: f32,
}

impl Default for Look {
    fn default() -> Look {
        Look { style: "ring".into(), color: "white".into(), outline: true, shadow: false, glow: false, opacity: 1.0 }
    }
}

/// The magnifier: its width (logical px) and how much bigger it shows things.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lens {
    pub size: u32,
    pub zoom: f32,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    /// Circles of `size` logical pixels on this monitor.
    Show { output: String, size: u32, look: Look, lens: Lens },
    /// Finger `i` is at (x, y) on the monitor, touching or not; `None`:
    /// that finger is not in use.
    Move { i: usize, at: Option<(f32, f32)>, down: bool },
    /// Finger `i`'s magnifier on or off.
    Lens { i: usize, on: bool },
    Hide,
}

pub fn spawn() -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("cursor".into()).spawn(move || {
        if let Err(e) = run(rx, &ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()??;
    Ok(tx)
}

/// How long the magnifier takes to open or close.
const GROW: f32 = 0.16;
/// What the magnifier shows is taken again at most this often (it is
/// moved over the last picture in between).
const PICTURE_GAP: Duration = Duration::from_millis(50);
/// How often the window under the magnifier is looked up again.
const WINDOW_AGAIN: Duration = Duration::from_millis(400);

struct Dot {
    layer: LayerSurface,
    configured: bool,
    /// Where the finger is (logical px on the monitor) and whether it touches.
    at: Option<(f32, f32)>,
    down: bool,
    /// What the compositor has now: top-left corner (None: out of the way), look.
    drawn: Option<(Option<(i32, i32)>, bool)>,
    mag: Option<Mag>,
    /// The magnifier's surface, made with the circle and kept shown off
    /// screen: Hyprland fades new surfaces in, so a new one would show
    /// through itself for a while.
    lens: LayerSurface,
    /// Configured; and whether it is off screen now.
    lens_ready: bool,
    lens_away: bool,
    /// A frame asked of the compositor and not given yet, for the circle and
    /// for the magnifier: nothing new is shown till it comes (one a refresh
    /// of the screen). Not waited on past `FRAME_LOST` (a surface off screen
    /// gets none).
    dot_wait: Option<Instant>,
    lens_wait: Option<Instant>,
    /// Frames the magnifier got, counted for the log: since, how many.
    lens_frames: (Option<Instant>, u32),
}

const FRAME_LOST: Duration = Duration::from_millis(100);

fn waiting(w: Option<Instant>) -> bool {
    w.is_some_and(|t| t.elapsed() < FRAME_LOST)
}

/// A magnifier (open, opening or closing).
struct Mag {
    on: bool,
    /// 0 = a plain circle, 1 = fully open.
    t: f32,
    last: Instant,
    win: Option<Win>,
    looked: Option<Instant>,
    /// Its own capture connection, and the window watched there.
    cap: Option<Capture>,
    live: Option<Live>,
    /// What was drawn last: finger position, opening, touching; redrawn
    /// only when it or the picture changes.
    drawn: Option<((f32, f32), f32, bool)>,
    /// The ring for (radius, touching): per pixel, what shows of it
    /// (premultiplied BGRA, already under the picture) and how much of the
    /// picture shows there (0..256).
    edge: Option<((u32, bool), Vec<([u8; 4], u16)>)>,
    /// The shell's own overlays there, laid over the window (see peek),
    /// and which of their pictures.
    covers: Vec<((f32, f32), std::sync::Arc<crate::peek::Shot>)>,
    seen: u64,
}

/// The window under a magnifier, in global logical px.
#[derive(Clone)]
struct Win {
    id: String,
    at: (f32, f32),
    size: (f32, f32),
}

struct Cursor {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: Option<SlotPool>,
    output: Option<String>,
    size: u32,
    look: Look,
    lens: Lens,
    dots: Vec<Dot>,
    capture_failed: bool,
    /// Where the shell's overlays lie on the monitor, by namespace.
    spots: std::collections::HashMap<String, (f32, f32)>,
    spots_at: Option<Instant>,
    /// What each finger hovers over among the shell's surfaces (src/hover.rs),
    /// and the layers over the windows there, as last read.
    hovered: [Option<crate::hover::At>; FINGERS],
    over: Vec<crate::hover::Layer>,
    over_at: Option<Instant>,
}

fn run(rx: channel::Channel<Cmd>, ok: &std::sync::mpsc::Sender<anyhow::Result<()>>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Cursor>(&conn)?;
    let qh = queue.handle();
    let mut c = Cursor {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        shm: Shm::bind(&globals, &qh)?,
        pool: None,
        output: None,
        size: 40,
        look: Look::default(),
        lens: Lens { size: 240, zoom: 2.0 },
        dots: Vec::new(),
        capture_failed: false,
        spots: std::collections::HashMap::new(),
        spots_at: None,
        hovered: Default::default(),
        over: Vec::new(),
        over_at: None,
    };
    let mut event_loop = EventLoop::<Cursor>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, c: &mut Cursor| {
            if let channel::Event::Msg(cmd) = ev {
                c.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        // Magnifiers redraw with every frame of the screen (what is under
        // them changes): woken by the frame itself; the timer only in case
        // none comes.
        let busy = c.dots.iter().any(|d| d.mag.is_some() || d.dot_wait.is_some() || d.lens_wait.is_some());
        let wait = busy.then_some(FRAME_LOST);
        event_loop.dispatch(wait, &mut c)?;
        c.update(&qh);
        let _ = conn.flush();
    }
}

/// Room around the circle for its shadow and glow.
fn pad_for(look: &Look, size: u32) -> u32 {
    if look.shadow || look.glow { (size as f32 * 0.3).ceil() as u32 + 6 } else { 2 }
}

/// Room around the magnifier: its shadow and glow reach a quarter of its
/// radius and 4 px past the ring (`Px::compose`), the shadow moved by
/// (1.5, 3); and a pixel to spare.
fn lens_pad(look: &Look, size: u32) -> u32 {
    if look.shadow || look.glow { (size as f32 / 2.0 * 0.25 + 4.0 + 1.5f32.hypot(3.0) + 1.0).ceil() as u32 } else { 2 }
}

impl Cursor {
    fn new_layer(&self, qh: &QueueHandle<Cursor>, name: String, side: u32) -> LayerSurface {
        let out = self
            .outputs
            .outputs()
            .find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == self.output.as_deref());
        let surface = self.compositor.create_surface(qh);
        // Touches go through to the windows under it.
        if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
            surface.set_input_region(Some(region.wl_region()));
        }
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some(name), out.as_ref());
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_size(side, side);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_margin(-(side as i32) * 2, 0, 0, -(side as i32) * 2);
        layer.commit();
        layer
    }

    fn side(&self) -> u32 {
        self.size + 2 * pad_for(&self.look, self.size)
    }

    fn mag_side(&self) -> u32 {
        self.lens.size + 2 * pad_for(&self.look, self.size).max(lens_pad(&self.look, self.lens.size))
    }

    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Cursor>) {
        match cmd {
            Cmd::Show { output, size, look, lens } => {
                let keep: Vec<(Option<(f32, f32)>, bool)> = self.dots.iter().map(|d| (d.at, d.down)).collect();
                self.hide();
                self.output = Some(output);
                self.size = size.clamp(8, 400);
                self.look = look;
                self.lens = Lens { size: lens.size.clamp(self.size + 20, 900), zoom: lens.zoom.clamp(1.1, 8.0) };
                let (side, mag_side) = (self.side(), self.mag_side());
                for i in 0..FINGERS {
                    let layer = self.new_layer(qh, format!("pad-shell-finger{i}"), side);
                    let lens = self.new_layer(qh, format!("pad-shell-lens{i}"), mag_side);
                    let (at, down) = keep.get(i).copied().unwrap_or((None, false));
                    self.dots.push(Dot {
                        layer,
                        configured: false,
                        at,
                        down,
                        drawn: None,
                        mag: None,
                        lens,
                        lens_ready: false,
                        lens_away: false,
                        dot_wait: None,
                        lens_wait: None,
                        lens_frames: (None, 0),
                    });
                }
            }
            Cmd::Move { i, at, down } => {
                if let Some(d) = self.dots.get_mut(i) {
                    d.at = at;
                    d.down = down;
                    if at.is_none() {
                        d.mag = None;
                    }
                }
                // Down, the surface has the touch itself: the hover stays.
                if !down && i < FINGERS {
                    let now = at.and_then(|(x, y)| self.shell_at(x, y));
                    self.hover(i, now);
                }
            }
            Cmd::Lens { i, on } => {
                if i >= self.dots.len() || self.dots[i].at.is_none() {
                    return;
                }
                if on && self.dots[i].mag.is_none() {
                    self.dots[i].mag = Some(Mag {
                        on: true,
                        t: 0.0,
                        last: Instant::now(),
                        win: None,
                        looked: None,
                        cap: None,
                        live: None,
                        drawn: None,
                        edge: None,
                        covers: Vec::new(),
                        seen: u64::MAX,
                    });
                    crate::peek::want(true);
                } else if let Some(m) = &mut self.dots[i].mag {
                    m.on = on;
                    m.last = Instant::now();
                }
            }
            Cmd::Hide => self.hide(),
        }
    }

    fn hide(&mut self) {
        for i in 0..FINGERS {
            self.hover(i, None);
        }
        // Dropping a LayerSurface destroys it.
        self.dots.clear();
        crate::peek::want(false);
    }

    /// Bring every circle (and magnifier) to where it should be.
    fn update(&mut self, qh: &QueueHandle<Cursor>) {
        let side = self.side() as f32;
        for i in 0..self.dots.len() {
            let d = &mut self.dots[i];
            for w in [&mut d.dot_wait, &mut d.lens_wait] {
                if w.is_some() && !waiting(*w) {
                    *w = None;
                }
            }
            // Magnifier: grow or shrink, gone when shrunk.
            let mut mag_shown = false;
            if let Some(m) = &mut self.dots[i].mag {
                let now = Instant::now();
                let dt = (now - m.last).as_secs_f32();
                m.last = now;
                let step = dt / GROW;
                m.t = if m.on { (m.t + step).min(1.0) } else { (m.t - step).max(0.0) };
                if !m.on && m.t <= 0.0 {
                    self.dots[i].mag = None;
                    if self.dots.iter().all(|d| d.mag.is_none()) {
                        crate::peek::want(false);
                    }
                    self.dots[i].drawn = None;
                    self.lens_away(i);
                } else {
                    mag_shown = true;
                }
            }
            if mag_shown && self.dots[i].lens_wait.is_none() {
                self.draw_mag(i, qh);
                // Nothing new to show: still a frame asked, to look again
                // at the next one.
                let d = &mut self.dots[i];
                if d.lens_wait.is_none() && d.mag.is_some() {
                    let s = d.lens.wl_surface();
                    s.frame(qh, s.clone());
                    s.commit();
                    d.lens_wait = Some(Instant::now());
                }
            }
            let d = &self.dots[i];
            if d.dot_wait.is_some() {
                continue;
            }
            let want = if mag_shown {
                None
            } else {
                d.at.map(|(x, y)| ((x - side / 2.0).round() as i32, (y - side / 2.0).round() as i32))
            };
            if !d.configured || d.drawn == Some((want, d.down)) {
                continue;
            }
            let down = d.down;
            let look_changed = d.drawn.map(|(_, dn)| dn) != Some(down) || d.drawn.is_none();
            let shown_before = d.drawn.and_then(|(a, _)| a).is_some();
            let surface = d.layer.wl_surface().clone();
            match want {
                Some((x, y)) => {
                    self.dots[i].layer.set_margin(y, 0, 0, x);
                    surface.frame(qh, surface.clone());
                    self.dots[i].dot_wait = Some(Instant::now());
                    if look_changed || !shown_before {
                        self.draw_dot(&surface, down, i);
                    } else {
                        surface.commit();
                    }
                }
                None => {
                    // Off screen, out of the way.
                    let s = side as i32;
                    self.dots[i].layer.set_margin(-s * 2, 0, 0, -s * 2);
                    surface.commit();
                }
            }
            self.dots[i].drawn = Some((want, down));
        }
    }

    /// The magnifier's surface out of the way, shown (see Dot::lens).
    fn lens_away(&mut self, i: usize) {
        let side = self.mag_side();
        let Some((buffer, canvas)) = self.buffer(side) else { return };
        canvas.fill(0);
        let d = &mut self.dots[i];
        let s = side as i32;
        d.lens.set_margin(-s * 2, 0, 0, -s * 2);
        let surface = d.lens.wl_surface().clone();
        surface.damage_buffer(0, 0, s, s);
        if buffer.attach_to(&surface).is_ok() {
            surface.commit();
        }
        self.dots[i].lens_away = true;
    }

    fn buffer(&mut self, side: u32) -> Option<(smithay_client_toolkit::shm::slot::Buffer, &mut [u8])> {
        let stride = side as i32 * 4;
        let len = (stride * side as i32) as usize;
        if self.pool.as_ref().is_none_or(|p| p.len() < len * 4) {
            self.pool = SlotPool::new(len * 4, &self.shm).ok();
        }
        let pool = self.pool.as_mut()?;
        pool.create_buffer(side as i32, side as i32, stride, wl_shm::Format::Argb8888).ok()
    }

    fn draw_dot(&mut self, surface: &wl_surface::WlSurface, down: bool, i: usize) {
        let side = self.side();
        let (size, look) = (self.size, self.look.clone());
        let Some((buffer, canvas)) = self.buffer(side) else { return };
        let c = Canvas { side, r: size as f32 / 2.0, look: &look, i };
        c.paint(canvas, |p| p.circle(down));
        surface.damage_buffer(0, 0, side as i32, side as i32);
        if buffer.attach_to(surface).is_ok() {
            surface.commit();
        }
    }

    /// The window under (x, y) on our monitor, looked up in Hyprland.
    fn window_at(&self, x: f32, y: f32) -> Option<Win> {
        let mons: serde_json::Value = serde_json::from_str(&crate::hypr::request_blocking("j/monitors").ok()?).ok()?;
        let mon = mons.as_array()?.iter().find(|m| m["name"].as_str() == self.output.as_deref())?;
        let (gx, gy) = (mon["x"].as_f64()? as f32 + x, mon["y"].as_f64()? as f32 + y);
        let active = mon["activeWorkspace"]["id"].as_i64();
        let special = crate::hypr::ws_id(&mon["specialWorkspace"]);
        let clients: serde_json::Value =
            serde_json::from_str(&crate::hypr::request_blocking("j/clients").ok()?).ok()?;
        let mut best: Option<(i64, &serde_json::Value)> = None;
        for c in clients.as_array()? {
            let ws = crate::hypr::ws_id(&c["workspace"]);
            if !(ws == active || (special.is_some() && ws == special)) || c["hidden"].as_bool() == Some(true) {
                continue;
            }
            let (ax, ay) = (c["at"][0].as_f64()? as f32, c["at"][1].as_f64()? as f32);
            let (w, h) = (c["size"][0].as_f64()? as f32, c["size"][1].as_f64()? as f32);
            if gx < ax || gy < ay || gx >= ax + w || gy >= ay + h {
                continue;
            }
            // What is on top: the special workspace, fullscreen, floating,
            // tiled; among equals the one used last.
            let layer = if special.is_some() && ws == special {
                0
            } else if c["fullscreen"].as_i64().unwrap_or(0) > 0 {
                1
            } else if c["floating"].as_bool() == Some(true) {
                2
            } else {
                3
            };
            let rank = layer * 10_000 + c["focusHistoryID"].as_i64().unwrap_or(9999);
            if best.is_none_or(|(r, _)| rank < r) {
                best = Some((rank, c));
            }
        }
        let (_, c) = best?;
        let id = c["stableId"].as_str().map(str::to_owned).unwrap_or_else(|| c["stableId"].to_string());
        Some(Win {
            id,
            at: (c["at"][0].as_f64()? as f32 - mon["x"].as_f64()? as f32, c["at"][1].as_f64()? as f32 - mon["y"].as_f64()? as f32),
            size: (c["size"][0].as_f64()? as f32, c["size"][1].as_f64()? as f32),
        })
    }

    /// The shell's surface under the finger at (x, y), as the mouse would
    /// find it there.
    fn shell_at(&mut self, x: f32, y: f32) -> Option<crate::hover::At> {
        let name = self.output.clone()?;
        if self.over_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(120)) {
            self.over_at = Some(Instant::now());
            self.over = Self::over_windows(&name).unwrap_or_default();
        }
        crate::hover::pick(&self.over, &name, x, y)
    }

    fn over_windows(name: &str) -> Option<Vec<crate::hover::Layer>> {
        let get = |what: &str| -> Option<serde_json::Value> { serde_json::from_str(&crate::hypr::request_blocking(what).ok()?).ok() };
        let mons = get("j/monitors")?;
        let mon = mons.as_array()?.iter().find(|m| m["name"].as_str() == Some(name))?;
        let origin = (mon["x"].as_f64()? as f32, mon["y"].as_f64()? as f32);
        let ws = crate::hypr::ws_id(&mon["activeWorkspace"]);
        let full = get("j/workspaces")?
            .as_array()?
            .iter()
            .any(|w| crate::hypr::ws_id(w) == ws && w["hasfullscreen"].as_bool() == Some(true));
        Some(crate::hover::over_windows(&get("j/layers")?, name, origin, full))
    }

    /// Tell the modules where a finger hovers now (and the one it left).
    fn hover(&mut self, i: usize, now: Option<crate::hover::At>) {
        use crate::hover::{Hover, send};
        let was = self.hovered[i].take();
        if let Some(w) = was.as_ref().filter(|w| now.as_ref().is_none_or(|n| n.namespace != w.namespace || n.output != w.output)) {
            send(Hover { at: w.clone(), gone: true });
        }
        if let Some(n) = now.as_ref().filter(|n| was.as_ref() != Some(*n)) {
            send(Hover { at: n.clone(), gone: false });
        }
        self.hovered[i] = now;
    }

    /// Where the shell's overlays are on this monitor, logical points.
    fn layer_spots(&self) -> std::collections::HashMap<String, (f32, f32)> {
        let mut out = std::collections::HashMap::new();
        let get = |what: &str| -> Option<serde_json::Value> { serde_json::from_str(&crate::hypr::request_blocking(what).ok()?).ok() };
        let (Some(mons), Some(layers), Some(name)) = (get("j/monitors"), get("j/layers"), self.output.as_deref()) else {
            return out;
        };
        let Some(mon) = mons.as_array().and_then(|a| a.iter().find(|m| m["name"].as_str() == Some(name))) else { return out };
        let (mx, my) = (mon["x"].as_f64().unwrap_or(0.0) as f32, mon["y"].as_f64().unwrap_or(0.0) as f32);
        let Some(levels) = layers[name]["levels"].as_object() else { return out };
        for l in levels.values().filter_map(|v| v.as_array()).flatten() {
            if let (Some(ns), Some(x), Some(y)) = (l["namespace"].as_str(), l["x"].as_f64(), l["y"].as_f64()) {
                out.insert(ns.to_owned(), (x as f32 - mx, y as f32 - my));
            }
        }
        out
    }

    fn draw_mag(&mut self, i: usize, qh: &QueueHandle<Cursor>) {
        let side = self.mag_side();
        let (at, down) = (self.dots[i].at, self.dots[i].down);
        let Some((fx, fy)) = at else { return };
        if !self.dots[i].lens_ready || self.dots[i].mag.is_none() {
            return;
        }
        // The window under it, looked up now and then.
        let m = self.dots[i].mag.as_ref().unwrap();
        if m.looked.is_none_or(|l| l.elapsed() >= WINDOW_AGAIN) {
            let win = self.window_at(fx, fy);
            let m = self.dots[i].mag.as_mut().unwrap();
            if win.as_ref().map(|w| &w.id) != m.win.as_ref().map(|w| &w.id) {
                m.live = None;
            }
            m.win = win;
            m.looked = Some(Instant::now());
        }
        let failed = &mut self.capture_failed;
        let m = self.dots[i].mag.as_mut().unwrap();
        // Watch it; a new picture when it changed.
        let mut fresh = false;
        if let Some(w) = &m.win {
            if m.cap.is_none() && !*failed {
                match Capture::connect() {
                    Ok(c) => m.cap = Some(c),
                    Err(e) => {
                        log::warn!("magnifier: {e:#}");
                        *failed = true;
                    }
                }
            }
            if let Some(cap) = &mut m.cap {
                if m.live.is_none() {
                    m.live = cap.live(&w.id).map_err(|e| log::debug!("magnifier: {e:#}")).ok();
                }
                if let Some(live) = &mut m.live {
                    match cap.poll(live, PICTURE_GAP) {
                        Ok(f) => fresh = f,
                        Err(e) => {
                            log::debug!("magnifier: {e:#}");
                            m.live = None;
                        }
                    }
                }
            }
        }
        // The shell's overlays: a new picture, or now and then where they are.
        let g = crate::peek::generation();
        let stale = self.spots_at.is_none_or(|t| t.elapsed() >= WINDOW_AGAIN);
        if g != self.dots[i].mag.as_ref().unwrap().seen || stale {
            let shots = self.output.as_deref().map(crate::peek::shots).unwrap_or_default();
            if !shots.is_empty() && stale {
                self.spots = self.layer_spots();
                self.spots_at = Some(Instant::now());
            }
            let spots = &self.spots;
            let m = self.dots[i].mag.as_mut().unwrap();
            let covers: Vec<_> = shots.into_iter().filter_map(|s| spots.get(s.ns).map(|&at| (at, s))).collect();
            fresh |= m.seen != g || covers.len() != m.covers.len();
            m.covers = covers;
            m.seen = g;
        }
        let m = self.dots[i].mag.as_mut().unwrap();
        let key = ((fx, fy), m.t, down);
        if !fresh && m.drawn == Some(key) {
            return;
        }
        m.drawn = Some(key);
        let t = m.t;
        // Ease out: quick at first, settling.
        let e = 1.0 - (1.0 - t).powi(3);
        let r0 = self.size as f32 / 2.0;
        let r = r0 + (self.lens.size as f32 / 2.0 - r0) * e;
        let zoom = 1.0 + (self.lens.zoom - 1.0) * e;
        // The ring, painted once for each radius.
        let ekey = ((r * 4.0).round() as u32, down);
        let op = self.look.opacity.clamp(0.1, 1.0);
        if m.edge.as_ref().is_none_or(|(k, _)| *k != ekey) {
            let inner = r - (r * 2.0 / 12.0).max(2.0).min(6.0);
            let mut v = Vec::with_capacity((side * side) as usize);
            let mid = side as f32 / 2.0;
            for y in 0..side {
                for x in 0..side {
                    let dx = x as f32 + 0.5 - mid;
                    let dy = y as f32 + 0.5 - mid;
                    let d = dx.hypot(dy);
                    let p = Px { dx, dy, d, r, look: &self.look, i };
                    let e = p.ring(down);
                    // The picture goes over the ring where it shows.
                    let ia = if d < inner { (inner - d).clamp(0.0, 1.0) } else { 0.0 };
                    let a = e.3 * op * (1.0 - ia);
                    let base = [(e.2 * a).round() as u8, (e.1 * a).round() as u8, (e.0 * a).round() as u8, (a * 255.0).round() as u8];
                    v.push((base, (ia * op * 256.0).round() as u16));
                }
            }
            m.edge = Some((ekey, v));
        }
        let m = self.dots[i].mag.as_ref().unwrap();
        let edge = &m.edge.as_ref().unwrap().1;
        // Window pixels for monitor points: 16.16 fixed point.
        let pic = m.win.as_ref().zip(m.live.as_ref().and_then(|l| l.raw().map(|r| (r, l.k(m.win.as_ref().unwrap().size.0)))));
        let see_through = m.live.as_ref().is_some_and(|l| l.alpha());
        let Some(pool) = ({
            let len = (side * side * 4) as usize;
            if self.pool.as_ref().is_none_or(|p| p.len() < len * 4) {
                self.pool = SlotPool::new(len * 4, &self.shm).ok();
            }
            self.pool.as_mut()
        }) else {
            return;
        };
        let Ok((buffer, canvas)) = pool.create_buffer(side as i32, side as i32, side as i32 * 4, wl_shm::Format::Argb8888) else {
            return;
        };
        let mid = side as f32 / 2.0;
        // Where no window is: the wallpaper (else a plain dark).
        let wall = self.output.as_deref().and_then(crate::wall::backdrop);
        let dark = [32u32, 26, 24]; // BGR
        let side_u = side as usize;
        for y in 0..side_u {
            let row = &edge[y * side_u..][..side_u];
            let out = &mut canvas[y * side_u * 4..][..side_u * 4];
            // Where this row starts in the window, and the step per pixel.
            let dy = y as f32 + 0.5 - mid;
            let fixed = pic.map(|(w, ((_, pw, ph, rgba), k))| {
                let sy = (fy + dy / zoom - w.at.1) * k - 0.5;
                let sx0 = (fx + (0.5 - mid) / zoom - w.at.0) * k - 0.5;
                ((sx0 * 65536.0) as i64, (k / zoom * 65536.0) as i64, (sy * 65536.0) as i64, pw, ph, rgba)
            });
            // The wallpaper at this pixel of the magnifier.
            let under = |x: usize| -> [u32; 3] {
                let (px, py) = (fx + (x as f32 + 0.5 - mid) / zoom, fy + dy / zoom);
                wall.as_ref().map_or(dark, |b| b.at(px, py))
            };
            for x in 0..side_u {
                let (base, w) = row[x];
                let o = x * 4;
                if w == 0 {
                    out[o..o + 4].copy_from_slice(&base);
                    continue;
                }
                let col: [u32; 3] = match (fixed, pic) {
                    (Some((sx0, step, sy, pw, ph, rgba)), Some((_, ((data, ..), _)))) => {
                        let sx = sx0 + step * x as i64;
                        let (x0, y0) = ((sx >> 16) as isize, (sy >> 16) as isize);
                        let (tx, ty) = (((sx >> 8) & 0xff) as u32, ((sy >> 8) & 0xff) as u32);
                        let at = |xx: isize, yy: isize| -> [u32; 3] {
                            if xx < 0 || yy < 0 || xx >= pw as isize || yy >= ph as isize {
                                return under(x);
                            }
                            let i = (yy as usize * pw + xx as usize) * 4;
                            let p = &data[i..i + 4];
                            let c = if rgba { [p[2] as u32, p[1] as u32, p[0] as u32] } else { [p[0] as u32, p[1] as u32, p[2] as u32] };
                            // A see-through window over the wallpaper
                            // (premultiplied: what shows under it is added).
                            if see_through && p[3] < 255 {
                                let (u, keep) = (under(x), 255 - p[3] as u32);
                                return [c[0] + u[0] * keep / 255, c[1] + u[1] * keep / 255, c[2] + u[2] * keep / 255];
                            }
                            c
                        };
                        let (a, b, c, d) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
                        let mut v = [0u32; 3];
                        for k in 0..3 {
                            let top = a[k] * (256 - tx) + b[k] * tx;
                            let bot = c[k] * (256 - tx) + d[k] * tx;
                            v[k] = (top * (256 - ty) + bot * ty) >> 16;
                        }
                        v
                    }
                    _ => under(x),
                };
                // The shell's own overlays over the window.
                let mut col = col;
                if !m.covers.is_empty() {
                    let (px, py) = (fx + (x as f32 + 0.5 - mid) / zoom, fy + dy / zoom);
                    for ((ox, oy), shot) in &m.covers {
                        if let Some(p) = shot.at(px - ox, py - oy)
                            && p[3] > 0
                        {
                            let keep = 255 - p[3] as u32;
                            col = [p[2] as u32 + col[0] * keep / 255, p[1] as u32 + col[1] * keep / 255, p[0] as u32 + col[2] * keep / 255];
                        }
                    }
                }
                let w = w as u32;
                for k in 0..3 {
                    out[o + k] = (base[k] as u32 + (col[k].min(255) * w >> 8)).min(255) as u8;
                }
                out[o + 3] = (base[3] as u32 + (255 * w >> 8)).min(255) as u8;
            }
        }
        let d = &mut self.dots[i];
        d.lens_away = false;
        let surface = d.lens.wl_surface().clone();
        let h = side as f32 / 2.0;
        d.lens.set_margin((fy - h).round() as i32, 0, 0, (fx - h).round() as i32);
        surface.damage_buffer(0, 0, side as i32, side as i32);
        if buffer.attach_to(&surface).is_ok() {
            surface.frame(qh, surface.clone());
            surface.commit();
            d.lens_wait = Some(Instant::now());
        }
    }
}

/// `under` with `top` laid over it; colours straight, alpha 0..1.
fn over(under: (f32, f32, f32, f32), top: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    let a = top.3 + under.3 * (1.0 - top.3);
    if a <= 0.0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mix = |t: f32, u: f32| (t * top.3 + u * under.3 * (1.0 - top.3)) / a;
    (mix(top.0, under.0), mix(top.1, under.1), mix(top.2, under.2), a)
}

/// One pixel being painted: where it is from the middle.
struct Px<'a> {
    dx: f32,
    dy: f32,
    d: f32,
    r: f32,
    look: &'a Look,
    i: usize,
}

/// Coverage of a shape at signed distance `sdf` (negative inside), soft 1 px edge.
fn cov(sdf: f32) -> f32 {
    (0.5 - sdf).clamp(0.0, 1.0)
}

impl Px<'_> {
    fn ring_w(&self) -> f32 {
        (self.r * 2.0 / 12.0).max(2.0).min(6.0)
    }

    fn colour(&self) -> (f32, f32, f32) {
        let base = match self.look.color.as_str() {
            "blue" => (110.0, 170.0, 255.0),
            "green" => (110.0, 230.0, 140.0),
            "yellow" => (255.0, 215.0, 70.0),
            "pink" => (255.0, 120.0, 200.0),
            "red" => (255.0, 90.0, 80.0),
            _ => (255.0, 255.0, 255.0),
        };
        if self.i == 0 {
            return base;
        }
        // The second finger a little warmer, to tell them apart.
        if self.look.color == "white" {
            return (255.0, 214.0, 150.0);
        }
        let warm = (255.0, 190.0, 120.0);
        (base.0 + (warm.0 - base.0) * 0.35, base.1 + (warm.1 - base.1) * 0.35, base.2 + (warm.2 - base.2) * 0.35)
    }

    /// The circle's shape as layers: (distance field, alpha) each, plus
    /// the whole shape's field (for its outline, shadow and glow).
    fn shapes(&self, down: bool, dx: f32, dy: f32) -> ([(f32, f32); 4], f32) {
        let d = dx.hypot(dy);
        let r = self.r;
        let w = self.ring_w();
        let none = (f32::MAX, 0.0);
        let ring = (((d - (r - 1.0 - w / 2.0)).abs() - w / 2.0), 0.95);
        let s = match self.look.style.as_str() {
            "dot" => {
                let dot = (d - r * if down { 0.5 } else { 0.32 }, 0.95);
                let edge = ((d - (r - 1.5)).abs() - 1.0, if down { 0.6 } else { 0.0 });
                [dot, edge, none, none]
            }
            "target" => {
                let mid = (d - r * if down { 0.34 } else { 0.18 }, 0.95);
                [ring, mid, none, none]
            }
            "cross" => {
                let thin = ((d - (r - 2.0)).abs() - 1.0, 0.9);
                let gap = r * 0.3;
                let h = ((dy.abs() - 1.0).max(dx.abs() - (r - 2.0)).max(gap - dx.abs()), 0.9);
                let v = ((dx.abs() - 1.0).max(dy.abs() - (r - 2.0)).max(gap - dy.abs()), 0.9);
                let mid = (d - r * 0.2, if down { 0.95 } else { 0.0 });
                [thin, h, v, mid]
            }
            "halo" => {
                // A soft blob: alpha falls off towards the edge.
                let soft = ((1.0 - d / (r * 0.8)).clamp(0.0, 1.0)).powf(0.8) * if down { 0.9 } else { 0.6 };
                [(d - r * 0.8, soft), none, none, none]
            }
            _ => {
                let fill = (d - (r - w - 1.0), if down { 0.45 } else { 0.0 });
                [ring, fill, none, none]
            }
        };
        let whole = s.iter().filter(|(_, a)| *a > 0.0).map(|(f, _)| *f).fold(f32::MAX, f32::min);
        (s, whole)
    }

    /// The finger's circle, with its outline, shadow and glow.
    fn circle(&self, down: bool) -> (f32, f32, f32, f32) {
        if self.look.style == "halo" {
            // Soft all through: a dark soft spot under it for its edge,
            // no shadow of its own.
            let l = Look { shadow: false, outline: false, ..self.look.clone() };
            let p = Px { look: &l, ..*self };
            let mut px = (0.0, 0.0, 0.0, 0.0);
            if self.look.outline {
                let a = (1.0 - self.d / self.r).clamp(0.0, 1.0).powf(0.6) * 0.45;
                px = over(px, (0.0, 0.0, 0.0, a));
            }
            return over(px, p.styled(down, false));
        }
        self.styled(down, true)
    }

    /// The magnifier's edge: always a ring.
    fn ring(&self, down: bool) -> (f32, f32, f32, f32) {
        let mut l = self.look.clone();
        l.style = "ring".into();
        let p = Px { look: &l, ..*self };
        let w = p.ring_w();
        let (dx, dy, d, r) = (self.dx, self.dy, self.d, self.r);
        let ring_at = |dx: f32, dy: f32| (dx.hypot(dy) - (r - 1.0 - w / 2.0)).abs() - w / 2.0;
        let ring = (ring_at(dx, dy), if down { 1.0 } else { 0.95 });
        let _ = d;
        p.compose(&[ring], ring.0, true, ring_at(dx - 1.5, dy - 3.0))
    }

    fn styled(&self, down: bool, outline: bool) -> (f32, f32, f32, f32) {
        let (s, whole) = self.shapes(down, self.dx, self.dy);
        let shade = if self.look.shadow { self.shapes(down, self.dx - 1.5, self.dy - 3.0).1 } else { f32::MAX };
        self.compose(&s, whole, outline, shade)
    }

    /// Layers over the outline, the glow and the shadow (`shade`: the
    /// whole shape's field, moved down and right).
    fn compose(&self, layers: &[(f32, f32)], whole: f32, outline: bool, shade: f32) -> (f32, f32, f32, f32) {
        let col = self.colour();
        let mut px = (0.0, 0.0, 0.0, 0.0);
        let reach = self.r * 0.25 + 4.0;
        if self.look.shadow {
            let a = if shade <= 0.0 { 0.4 } else { 0.4 * (1.0 - shade / reach).clamp(0.0, 1.0).powi(2) };
            px = over(px, (0.0, 0.0, 0.0, a));
        }
        if self.look.glow && whole > 0.0 {
            let a = 0.6 * (1.0 - whole / reach).clamp(0.0, 1.0).powi(2);
            px = over(px, (col.0, col.1, col.2, a));
        }
        if outline && self.look.outline {
            px = over(px, (0.0, 0.0, 0.0, cov(whole - 1.0) * 0.55));
        }
        for &(f, a) in layers {
            if a > 0.0 && f < 1.0 {
                px = over(px, (col.0, col.1, col.2, cov(f) * a));
            }
        }
        px
    }
}

struct Canvas<'a> {
    side: u32,
    r: f32,
    look: &'a Look,
    i: usize,
}

impl Canvas<'_> {
    /// Every pixel from `f` (straight colour, alpha 0..1) into premultiplied ARGB.
    fn paint(&self, canvas: &mut [u8], f: impl Fn(&Px) -> (f32, f32, f32, f32)) {
        let mid = self.side as f32 / 2.0;
        let op = self.look.opacity.clamp(0.1, 1.0);
        for y in 0..self.side {
            for x in 0..self.side {
                let dx = x as f32 + 0.5 - mid;
                let dy = y as f32 + 0.5 - mid;
                let p = Px { dx, dy, d: dx.hypot(dy), r: self.r, look: self.look, i: self.i };
                let (r, g, b, a) = f(&p);
                let a = (a * op).clamp(0.0, 1.0);
                let o = ((y * self.side + x) * 4) as usize;
                canvas[o] = (b * a).round() as u8;
                canvas[o + 1] = (g * a).round() as u8;
                canvas[o + 2] = (r * a).round() as u8;
                canvas[o + 3] = (a * 255.0).round() as u8;
            }
        }
    }
}

/// Every look side by side on a checkered background, hovering and
/// touching (for checking them; `pad-shell finger-looks out.png`).
pub fn sheet(path: &std::path::Path) -> anyhow::Result<()> {
    let size = 40u32;
    let styles = ["ring", "dot", "target", "cross", "halo"];
    let variants: Vec<(&str, Look)> = vec![
        ("plain", Look::default()),
        ("shadow", Look { shadow: true, ..Look::default() }),
        ("glow blue", Look { glow: true, color: "blue".into(), ..Look::default() }),
        ("no edge 60%", Look { outline: false, opacity: 0.6, ..Look::default() }),
    ];
    let cell = 2 * (size + 2 * pad_for(&Look { shadow: true, ..Look::default() }, size));
    let (cols, rows) = (styles.len() as u32 * 2, variants.len() as u32);
    let (w, h) = (cols * cell, rows * cell);
    let mut img = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            // Light on the left half of each cell, dark on the right.
            let light = (x % cell) < cell / 2;
            let check = ((x / 8 + y / 8) % 2) as u8 * 20;
            let v = if light { 215 + check } else { 30 + check };
            let o = ((y * w + x) * 4) as usize;
            img[o..o + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    for (row, (_, base)) in variants.iter().enumerate() {
        for (k, style) in styles.iter().enumerate() {
            for (j, down) in [false, true].into_iter().enumerate() {
                let look = Look { style: style.to_string(), ..base.clone() };
                let side = size + 2 * pad_for(&look, size);
                let mut buf = vec![0u8; (side * side * 4) as usize];
                Canvas { side, r: size as f32 / 2.0, look: &look, i: 0 }.paint(&mut buf, |p| p.circle(down));
                let cx = (k as u32 * 2 + j as u32) * cell;
                let cy = row as u32 * cell;
                // Twice: over light and over dark.
                for (ox, oy) in [(cell / 4, cell / 2), (cell * 3 / 4, cell / 2)] {
                    for y in 0..side {
                        for x in 0..side {
                            let (tx, ty) = (cx + ox + x - side / 2, cy + oy + y - side / 2);
                            let s = ((y * side + x) * 4) as usize;
                            let a = buf[s + 3] as f32 / 255.0;
                            let o = ((ty * w + tx) * 4) as usize;
                            for (c, sc) in [(0, 2), (1, 1), (2, 0)] {
                                img[o + c] = (buf[s + sc] as f32 + img[o + c] as f32 * (1.0 - a)).round() as u8;
                            }
                        }
                    }
                }
            }
        }
    }
    crate::capture::save_png(&crate::capture::Rgba { w, h, data: img }, path)
}

impl CompositorHandler for Cursor {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        // The loop draws what is new right after (see run).
        for d in &mut self.dots {
            if d.layer.wl_surface() == surface {
                d.dot_wait = None;
            }
            if d.lens.wl_surface() == surface {
                d.lens_wait = None;
                if d.mag.is_some() {
                    let (since, n) = &mut d.lens_frames;
                    *n += 1;
                    let t = *since.get_or_insert_with(Instant::now);
                    if t.elapsed() >= Duration::from_secs(2) {
                        log::debug!("lens: {:.0} frames/s", *n as f32 / t.elapsed().as_secs_f32());
                        d.lens_frames = (Some(Instant::now()), 0);
                    }
                } else {
                    d.lens_frames = (None, 0);
                }
            }
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Cursor {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Cursor {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.dots
            .retain(|d| d.layer.wl_surface() != layer.wl_surface() && d.lens.wl_surface() != layer.wl_surface());
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        for i in 0..self.dots.len() {
            let d = &mut self.dots[i];
            if d.layer.wl_surface() == layer.wl_surface() {
                d.configured = true;
                d.drawn = None;
            }
            if d.lens.wl_surface() == layer.wl_surface() && !d.lens_ready {
                d.lens_ready = true;
                // Shown at once (off screen), so it has faded in before use.
                self.lens_away(i);
            }
        }
    }
}

impl ShmHandler for Cursor {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Cursor {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Cursor);
delegate_output!(Cursor);
delegate_layer!(Cursor);
delegate_shm!(Cursor);
delegate_registry!(Cursor);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lens_shadow_fits() {
        let look = Look { shadow: true, ..Look::default() };
        let (size, r) = (336u32, 168.0f32);
        let pad = lens_pad(&look, size) as f32;
        // The farthest the shadow goes from the middle.
        let far = r + 1.5f32.hypot(3.0) + r * 0.25 + 4.0;
        assert!(r + pad >= far, "{pad}");
        assert!(pad_for(&look, 40) < pad as u32);
    }
}
