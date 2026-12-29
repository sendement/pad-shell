//! The joints between tiled windows, dragged by touch: a real finger's, or
//! the virtual one's. Hyprland drags a window's border with the mouse
//! (`resize_on_border`), not with a touch; so a thin invisible strip lies
//! on each joint of the PC profile's windows, and a touch on it is the
//! mouse's drag there: the pointer is put on the joint, a button of the
//! shell's own is held while the touch moves, and Hyprland resizes the
//! windows as it does for the mouse (nested splits as well).
//!
//! The mouse itself goes through a strip: on its first motion there the
//! strip stops taking input till the pointer leaves it, so the border under
//! it is the mouse's as before.
//!
//! Runs on its own thread with its own Wayland connection.

use crate::config::Config;
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, RelativeAxisCode};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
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
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_touch, registry_handlers,
};
use std::time::{Duration, Instant, SystemTime};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch};
use wayland_client::{Connection, QueueHandle};

/// How far a strip reaches into each window beside the gap (logical px):
/// enough for a finger, little enough to leave a scroll bar there.
const REACH: f32 = 9.0;
/// Windows this far apart, or nearer, side by side, are neighbours.
const NEAR: f32 = 120.0;
/// A joint shorter than this is not worth a strip.
const SHORTEST: f32 = 24.0;

/// A joint on a monitor (logical px on it).
#[derive(Debug, Clone, PartialEq)]
pub struct Joint {
    pub output: String,
    /// The monitor's place in the layout.
    pub origin: (f32, f32),
    /// Windows side by side (the joint goes up and down).
    pub upright: bool,
    /// The middle of the gap, across the joint.
    pub line: f32,
    /// Along it.
    pub from: f32,
    pub to: f32,
    /// The gap's width.
    pub gap: f32,
}

impl Joint {
    /// The strip over it: x, y, width, height.
    fn rect(&self) -> [f32; 4] {
        let half = self.gap / 2.0 + REACH;
        let (a, b) = (self.line - half, self.from);
        let (w, h) = (half * 2.0, self.to - self.from);
        if self.upright { [a, b, w, h] } else { [b, a, h, w] }
    }
}

/// A monitor as needed here (logical px, its own place in the layout).
#[derive(Debug, Clone)]
pub struct Mon {
    pub name: String,
    pub at: (f32, f32),
    pub workspace: i64,
    /// Its special workspace is open, or a window fills it: no joints.
    pub covered: bool,
    pub pc: bool,
}

#[derive(Debug, Clone)]
pub struct Win {
    pub workspace: i64,
    pub at: (f32, f32),
    pub size: (f32, f32),
    pub floating: bool,
}

/// The joints of the tiled windows shown on the PC profile's monitors;
/// none under a floating window (the strip would be over it).
pub fn joints(mons: &[Mon], wins: &[Win]) -> Vec<Joint> {
    let mut out = Vec::new();
    for m in mons.iter().filter(|m| m.pc && !m.covered) {
        let here: Vec<&Win> = wins.iter().filter(|w| w.workspace == m.workspace).collect();
        let tiled: Vec<&Win> = here.iter().copied().filter(|w| !w.floating).collect();
        let floating: Vec<&Win> = here.iter().copied().filter(|w| w.floating).collect();
        for a in &tiled {
            for b in &tiled {
                for upright in [true, false] {
                    // Across the joint: a's far side, b's near one; along it.
                    let (ax, aw, ay, ah, bx, by, bh) = if upright {
                        (a.at.0, a.size.0, a.at.1, a.size.1, b.at.0, b.at.1, b.size.1)
                    } else {
                        (a.at.1, a.size.1, a.at.0, a.size.0, b.at.1, b.at.0, b.size.0)
                    };
                    let gap = bx - (ax + aw);
                    let (from, to) = (ay.max(by), (ay + ah).min(by + bh));
                    if !(0.0..=NEAR).contains(&gap) || to - from < SHORTEST {
                        continue;
                    }
                    let origin = if upright { m.at.0 } else { m.at.1 };
                    let along = if upright { m.at.1 } else { m.at.0 };
                    let j = Joint {
                        output: m.name.clone(),
                        origin: m.at,
                        upright,
                        line: ax + aw + gap / 2.0 - origin,
                        from: from - along,
                        to: to - along,
                        gap,
                    };
                    let [x, y, w, h] = j.rect();
                    let (x, y) = (x + m.at.0, y + m.at.1);
                    let under = floating
                        .iter()
                        .any(|f| f.at.0 < x + w && f.at.0 + f.size.0 > x && f.at.1 < y + h && f.at.1 + f.size.1 > y);
                    if !under && !out.contains(&j) {
                        out.push(j);
                    }
                }
            }
        }
    }
    out
}

/// What Hyprland has now.
fn read() -> Option<(Vec<Mon>, Vec<Win>)> {
    let get = |what: &str| -> Option<serde_json::Value> { serde_json::from_str(&crate::hypr::request_blocking(what).ok()?).ok() };
    let (mons, clients) = (get("j/monitors")?, get("j/clients")?);
    let clients = clients.as_array()?;
    let mut ms = Vec::new();
    for m in mons.as_array()? {
        let f = |k: &str| m[k].as_f64().unwrap_or(0.0) as f32;
        let workspace = crate::hypr::ws_id(&m["activeWorkspace"]).unwrap_or(0);
        let special = crate::hypr::ws_id(&m["specialWorkspace"]).is_some_and(|s| s != 0);
        let full = clients.iter().any(|c| crate::hypr::ws_id(&c["workspace"]) == Some(workspace) && c["fullscreen"].as_i64().unwrap_or(0) > 0);
        ms.push(Mon {
            name: m["name"].as_str().unwrap_or_default().to_owned(),
            at: (f("x"), f("y")),
            workspace,
            covered: special || full || m["disabled"].as_bool() == Some(true),
            pc: crate::profile::of_monitor(m) == "pc",
        });
    }
    let mut ws = Vec::new();
    for c in clients {
        if c["hidden"].as_bool() == Some(true) || c["mapped"].as_bool() == Some(false) {
            continue;
        }
        let n = |k: &str, i: usize| c[k][i].as_f64().unwrap_or(0.0) as f32;
        ws.push(Win {
            workspace: crate::hypr::ws_id(&c["workspace"]).unwrap_or(-99),
            at: (n("at", 0), n("at", 1)),
            size: (n("size", 0), n("size", 1)),
            floating: c["floating"].as_bool() == Some(true),
        });
    }
    Some((ms, ws))
}

pub fn spawn() -> anyhow::Result<()> {
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("joints".into()).spawn(move || {
        if let Err(e) = run(&ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()?
}

struct Strip {
    joint: Joint,
    layer: LayerSurface,
    _buffer: Option<Buffer>,
    /// The mouse is over it: it lets it through for now.
    open: bool,
}

/// A touch dragging a joint: where it came down and where the joint was
/// (the monitor's place in the layout).
struct Drag {
    id: i32,
    upright: bool,
    touch0: f32,
    line0: f32,
    along: f32,
    origin: (f32, f32),
    strip: wl_surface::WlSurface,
}

struct Joints {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: Option<SlotPool>,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    arrow: crate::arrow::Arrow,
    strips: Vec<Strip>,
    drag: Option<Drag>,
    /// The pointer as last told here, and till when it is ours (put on
    /// the joint by a drag), not the mouse's.
    pointer_at: Option<(f64, f64)>,
    ours_till: Instant,
    button: Option<VirtualDevice>,
    on: bool,
    seen: Option<SystemTime>,
    /// Read Hyprland again then (soon after something changed).
    due: Option<Instant>,
    read_at: Instant,
}

fn run(ok: &std::sync::mpsc::Sender<anyhow::Result<()>>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Joints>(&conn)?;
    let qh = queue.handle();
    let mut j = Joints {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        shm: Shm::bind(&globals, &qh)?,
        pool: None,
        touch: None,
        pointer: None,
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        strips: Vec::new(),
        drag: None,
        pointer_at: None,
        ours_till: Instant::now(),
        button: None,
        on: false,
        seen: None,
        due: Some(Instant::now()),
        read_at: Instant::now(),
    };
    let mut event_loop = EventLoop::<Joints>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let (wake_tx, wake_rx) = channel::channel::<()>();
    event_loop
        .handle()
        .insert_source(wake_rx, |_, _, j: &mut Joints| j.soon(Duration::from_millis(60)))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    listen(wake_tx);
    let _ = ok.send(Ok(()));
    let mut checked = Instant::now() - Duration::from_secs(10);
    loop {
        let wait = if j.strips.iter().any(|s| s.open) || j.drag.is_some() { 50 } else { 250 };
        event_loop.dispatch(Some(Duration::from_millis(wait)), &mut j)?;
        if checked.elapsed() >= Duration::from_secs(2) {
            checked = Instant::now();
            j.settings();
        }
        j.close_open();
        // Sizes change with no event (the keyboard's, the mouse's resizing).
        if j.on && j.read_at.elapsed() >= Duration::from_secs(1) {
            j.soon(Duration::ZERO);
        }
        if j.due.is_some_and(|d| Instant::now() >= d) && j.drag.is_none() {
            j.due = None;
            j.refresh(&qh);
        }
        let _ = conn.flush();
    }
}

/// Hyprland's events that move windows about.
fn listen(wake: channel::Sender<()>) {
    let _ = std::thread::Builder::new().name("joints-events".into()).spawn(move || {
        use std::io::BufRead;
        loop {
            if let Ok(path) = crate::hypr::event_socket()
                && let Ok(s) = std::os::unix::net::UnixStream::connect(path)
            {
                for line in std::io::BufReader::new(s).lines() {
                    let Ok(line) = line else { break };
                    let what = line.split_once(">>").map_or(line.as_str(), |w| w.0);
                    if matches!(
                        what,
                        "openwindow" | "closewindow" | "movewindowv2" | "workspacev2" | "focusedmonv2" | "activespecialv2"
                            | "changefloatingmode" | "fullscreen" | "monitoraddedv2" | "monitorremovedv2" | "configreloaded"
                    ) && wake.send(()).is_err()
                    {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

impl Joints {
    fn soon(&mut self, after: Duration) {
        let at = Instant::now() + after;
        if self.due.is_none_or(|d| d > at) {
            self.due = Some(at);
        }
    }

    /// On or off, as config.toml says.
    fn settings(&mut self) {
        let mtime = std::fs::metadata(crate::config::path()).and_then(|m| m.modified()).ok();
        if self.seen.is_some() && mtime == self.seen {
            return;
        }
        self.seen = mtime.or(Some(SystemTime::UNIX_EPOCH));
        // (The canvas sizes its tiles by the keys only.)
        let cfg = Config::load();
        let on = cfg.pc_resize && !cfg.pc_canvas;
        if on != self.on {
            self.on = on;
            self.soon(Duration::ZERO);
        }
    }

    /// The strips where the joints are now.
    fn refresh(&mut self, qh: &QueueHandle<Joints>) {
        self.read_at = Instant::now();
        let want = if self.on { read().map(|(m, w)| joints(&m, &w)).unwrap_or_default() } else { Vec::new() };
        let have: Vec<&Joint> = self.strips.iter().map(|s| &s.joint).collect();
        if have.len() == want.len() && want.iter().all(|j| have.contains(&j)) {
            return;
        }
        // Those that stay keep their surface (and the mouse let through).
        self.strips.retain(|s| want.contains(&s.joint));
        for j in want {
            if !self.strips.iter().any(|s| s.joint == j) {
                self.add(qh, j);
            }
        }
        if !self.strips.is_empty() && self.button.is_none() {
            self.button = button().map_err(|e| log::warn!("joints: no button to drag with: {e:#}")).ok();
        }
    }

    fn add(&mut self, qh: &QueueHandle<Joints>, joint: Joint) {
        let out = self.outputs.outputs().find(|o| self.outputs.info(o).and_then(|i| i.name).as_deref() == Some(&joint.output));
        let Some(out) = out else { return };
        let [x, y, w, h] = joint.rect();
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Top, Some("pad-shell-joint"), Some(&out));
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_margin(y.round() as i32, 0, 0, x.round() as i32);
        layer.set_size(w.round().max(1.0) as u32, h.round().max(1.0) as u32);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.strips.push(Strip { joint, layer, _buffer: None, open: false });
    }

    /// Let the mouse through a strip, or take input on it again.
    fn open(&mut self, i: usize, open: bool) {
        let Some(s) = self.strips.get_mut(i) else { return };
        if s.open == open {
            return;
        }
        s.open = open;
        let wl = s.layer.wl_surface();
        if open {
            if let Ok(none) = Region::new(&self.compositor) {
                wl.set_input_region(Some(none.wl_region()));
            }
        } else {
            wl.set_input_region(None);
        }
        wl.commit();
    }

    /// The pointer left the strips it was let through.
    fn close_open(&mut self) {
        if self.drag.is_some() || !self.strips.iter().any(|s| s.open) {
            return;
        }
        let Some((px, py)) = cursor() else { return };
        for i in 0..self.strips.len() {
            let s = &self.strips[i];
            if !s.open {
                continue;
            }
            let [x, y, w, h] = s.joint.rect();
            let (x, y) = (x + s.joint.origin.0, y + s.joint.origin.1);
            if px < x - 2.0 || py < y - 2.0 || px > x + w + 2.0 || py > y + h + 2.0 {
                self.open(i, false);
            }
        }
    }

    fn press(&mut self, down: bool) {
        if let Some(b) = &mut self.button {
            let _ = b.emit(&[InputEvent::new(EventType::KEY.0, KeyCode::BTN_LEFT.0, down as i32)]);
        }
    }

    fn put(&self, d: &Drag, line: f32) {
        let (x, y) = if d.upright { (line, d.along) } else { (d.along, line) };
        let lua = format!("hl.dsp.cursor.move({{ x = {}, y = {} }})", (x + d.origin.0).round(), (y + d.origin.1).round());
        let _ = crate::hypr::request_blocking(&format!("dispatch hl.dispatch({lua})"));
    }
}

/// The pointer, where Hyprland has it.
fn cursor() -> Option<(f32, f32)> {
    let j: serde_json::Value = serde_json::from_str(&crate::hypr::request_blocking("j/cursorpos").ok()?).ok()?;
    Some((j["x"].as_f64()? as f32, j["y"].as_f64()? as f32))
}

/// A mouse button of the shell's own, to hold while a touch drags.
fn button() -> anyhow::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    keys.insert(KeyCode::BTN_LEFT);
    keys.insert(KeyCode::BTN_RIGHT);
    let mut rel = AttributeSet::<RelativeAxisCode>::new();
    rel.insert(RelativeAxisCode::REL_X);
    rel.insert(RelativeAxisCode::REL_Y);
    Ok(VirtualDevice::builder()?
        .name("pad-shell joints")
        .input_id(InputId::new(BusType::BUS_VIRTUAL, 0x1209, 0x5048, 1))
        .with_keys(&keys)?
        .with_relative_axes(&rel)?
        .build()?)
}

impl TouchHandler for Joints {
    fn down(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        surface: wl_surface::WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        if self.drag.is_some() || self.button.is_none() {
            return;
        }
        let Some(i) = self.strips.iter().position(|s| *s.layer.wl_surface() == surface) else { return };
        let j = self.strips[i].joint.clone();
        let [x, y, ..] = j.rect();
        let (tx, ty) = (x + position.0 as f32, y + position.1 as f32);
        let d = Drag {
            id,
            upright: j.upright,
            touch0: if j.upright { tx } else { ty },
            line0: j.line,
            along: if j.upright { ty } else { tx },
            origin: j.origin,
            strip: surface,
        };
        // The pointer on the border, not on the strip: the touch stays the
        // strip's all the same.
        self.open(i, true);
        // Hyprland has to have it before the pointer comes (another socket).
        let _ = conn.flush();
        std::thread::sleep(Duration::from_millis(20));
        self.put(&d, d.line0);
        self.press(true);
        self.drag = Some(d);
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if self.drag.as_ref().is_some_and(|d| d.id == id) {
            self.press(false);
            self.drag = None;
            self.ours_till = Instant::now() + Duration::from_millis(500);
            self.soon(Duration::from_millis(80));
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, position: (f64, f64)) {
        let Some(d) = self.drag.as_ref().filter(|d| d.id == id) else { return };
        let Some(s) = self.strips.iter().find(|s| *s.layer.wl_surface() == d.strip) else { return };
        let [x, y, ..] = s.joint.rect();
        let now = if d.upright { x + position.0 as f32 } else { y + position.1 as f32 };
        self.put(d, d.line0 + now - d.touch0);
    }

    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        if self.drag.take().is_some() {
            self.press(false);
            self.ours_till = Instant::now() + Duration::from_millis(500);
            self.soon(Duration::from_millis(80));
        }
    }
}

impl PointerHandler for Joints {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        for e in events {
            // Only the mouse moving here lets it through: not the pointer a
            // drag left on the joint (else the strip stays open under it and
            // the next touch goes to the windows), nor a strip made under it.
            let moved = matches!(e.kind, PointerEventKind::Motion { .. })
                && self.drag.is_none()
                && Instant::now() >= self.ours_till
                && self.pointer_at.is_some_and(|p| p != e.position);
            self.pointer_at = Some(e.position);
            if moved && let Some(i) = self.strips.iter().position(|s| *s.layer.wl_surface() == e.surface) {
                self.open(i, true);
            }
        }
    }
}

impl SeatHandler for Joints {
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
            if self.drag.take().is_some() {
                self.press(false);
            }
        }
        if cap == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl CompositorHandler for Joints {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Joints {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.soon(Duration::from_millis(300));
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.soon(Duration::from_millis(300));
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.soon(Duration::from_millis(300));
    }
}

impl LayerShellHandler for Joints {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.strips.retain(|s| s.layer.wl_surface() != layer.wl_surface());
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(i) = self.strips.iter().position(|s| s.layer.wl_surface() == layer.wl_surface()) else { return };
        let (w, h) = (cfg.new_size.0.max(1) as i32, cfg.new_size.1.max(1) as i32);
        let (stride, len) = (w * 4, (w * 4 * h) as usize);
        if self.pool.as_ref().is_none_or(|p| p.len() < len) {
            self.pool = SlotPool::new(len * 2, &self.shm).ok();
        }
        let Some(pool) = self.pool.as_mut() else { return };
        // Fully see-through: it is only there for the touches.
        let Ok((buffer, canvas)) = pool.create_buffer(w, h, stride, wl_shm::Format::Argb8888) else { return };
        canvas.fill(0);
        let surface = layer.wl_surface();
        surface.damage_buffer(0, 0, w, h);
        if buffer.attach_to(surface).is_ok() {
            surface.commit();
        }
        self.strips[i]._buffer = Some(buffer);
    }
}

impl ShmHandler for Joints {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Joints {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Joints);
delegate_output!(Joints);
delegate_seat!(Joints);
delegate_touch!(Joints);
delegate_pointer!(Joints);
delegate_layer!(Joints);
delegate_shm!(Joints);
delegate_registry!(Joints);

#[cfg(test)]
mod tests {
    use super::*;

    fn mon() -> Mon {
        Mon { name: "X-1".into(), at: (1000.0, 0.0), workspace: 3, covered: false, pc: true }
    }

    fn win(x: f32, y: f32, w: f32, h: f32) -> Win {
        Win { workspace: 3, at: (1000.0 + x, y), size: (w, h), floating: false }
    }

    #[test]
    fn side_by_side_and_one_over_another() {
        // A | B over C, gaps of 10.
        let wins = [win(10.0, 40.0, 620.0, 670.0), win(640.0, 40.0, 630.0, 330.0), win(640.0, 380.0, 630.0, 330.0)];
        let js = joints(&[mon()], &wins);
        assert_eq!(js.len(), 3, "{js:?}");
        // The joint of A and B, and of A and C: upright, in the gap's middle.
        let up: Vec<_> = js.iter().filter(|j| j.upright).collect();
        assert_eq!(up.len(), 2);
        assert!(up.iter().all(|j| j.line == 635.0 && j.gap == 10.0));
        assert_eq!((up[0].from, up[0].to), (40.0, 370.0));
        // B over C.
        let flat = js.iter().find(|j| !j.upright).unwrap();
        assert_eq!((flat.line, flat.from, flat.to), (375.0, 640.0, 1270.0));
        assert_eq!(flat.rect(), [640.0, 375.0 - 5.0 - REACH, 630.0, 10.0 + 2.0 * REACH]);
    }

    #[test]
    fn not_in_the_game_profile_nor_under_floating_windows() {
        let wins = vec![win(10.0, 40.0, 620.0, 670.0), win(640.0, 40.0, 630.0, 670.0)];
        assert_eq!(joints(&[Mon { pc: false, ..mon() }], &wins).len(), 0);
        assert_eq!(joints(&[Mon { covered: true, ..mon() }], &wins).len(), 0);
        let mut more = wins.clone();
        more.push(Win { floating: true, ..win(500.0, 300.0, 300.0, 200.0) });
        assert_eq!(joints(&[mon()], &more).len(), 0);
        // Another workspace's windows are not there.
        let other: Vec<_> = wins.iter().map(|w| Win { workspace: 4, ..w.clone() }).collect();
        assert_eq!(joints(&[mon()], &other).len(), 0);
        // Far apart, or one alone: nothing to drag.
        assert_eq!(joints(&[mon()], &[win(10.0, 40.0, 300.0, 670.0), win(900.0, 40.0, 300.0, 670.0)]).len(), 0);
        assert_eq!(joints(&[mon()], &wins[..1]).len(), 0);
    }
}
