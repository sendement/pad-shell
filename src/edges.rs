//! Swipes from the screen's edges, as on phones: thin invisible strips
//! along the bottom and top take the touches that start there (a real
//! touch screen's or a virtual finger's) and the mouse pulled from there
//! with its button held; everything else reaches the windows as before. A
//! click or a pull along the edge is for the dock under the strip.
//!
//! - up from the bottom: the launcher; up and hold: the app switcher;
//! - down from the top: quick settings.
//!
//! Runs on its own thread with its own Wayland connection and tells the
//! daemon what was done; the daemon decides (a game on screen wants the
//! swipe twice).

use crate::config::Config;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::EventLoop;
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
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_seat, delegate_shm,
    delegate_pointer, delegate_touch, registry_handlers,
};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc::UnboundedSender;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch};
use wayland_client::{Connection, QueueHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    /// Up from the bottom and let go.
    Home,
    /// Up from the bottom and held there.
    Switcher,
    /// Down from the top.
    QuickSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Bottom,
    Top,
}

/// Swipe this far in (of the screen height) to count.
const SWIPE: f32 = 0.06;
/// Up this far and still for HOLD: the switcher.
const HOLD_AT: f32 = 0.10;
const HOLD: Duration = Duration::from_millis(220);
/// Moving less than this (logical px) is standing still.
const STILL: f32 = 6.0;
/// The mouse pulled so far (logical px): into the screen it is a swipe, along
/// the edge it is the dock's.
const PULL: f32 = 24.0;
/// The mouse among the touches.
const MOUSE: i32 = i32::MIN;

pub fn spawn(tx: UnboundedSender<Gesture>) -> anyhow::Result<()> {
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("edges".into()).spawn(move || {
        if let Err(e) = run(tx, &ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()?
}

struct Strip {
    edge: Edge,
    output: wl_output::WlOutput,
    layer: LayerSurface,
    /// Its height and the screen's (logical px).
    height: f32,
    screen_h: f32,
    _buffer: Option<Buffer>,
}

/// A touch that started on a strip.
struct Track {
    edge: Edge,
    height: f32,
    screen_h: f32,
    /// How far in from the edge: at the start, now, and when it last moved.
    d0: f32,
    d: f32,
    still_d: f32,
    still_since: Instant,
    /// The hold already opened the switcher.
    fired: bool,
    /// Where it came down: a mere tap is the apps dock's, under the strip.
    x: f32,
    since: Instant,
    output: wl_output::WlOutput,
    /// The mouse's: what it turned out to be.
    pull: Option<Pull>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Pull {
    Swipe,
    Along,
}

/// What a pull by so much along the edge and into the screen is.
fn pull(along: f32, into: f32) -> Option<Pull> {
    if into >= PULL && into > along.abs() {
        Some(Pull::Swipe)
    } else {
        (along.abs() >= PULL).then_some(Pull::Along)
    }
}

struct Edges {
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
    tracks: HashMap<i32, Track>,
    tx: UnboundedSender<Gesture>,
    on: bool,
    /// By the mouse too.
    mouse: bool,
    /// config.toml when last read.
    seen: Option<SystemTime>,
}

fn run(tx: UnboundedSender<Gesture>, ok: &std::sync::mpsc::Sender<anyhow::Result<()>>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Edges>(&conn)?;
    let qh = queue.handle();
    let mut e = Edges {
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
        tracks: HashMap::new(),
        tx,
        on: false,
        mouse: false,
        seen: None,
    };
    let mut event_loop = EventLoop::<Edges>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    let mut checked = Instant::now() - Duration::from_secs(10);
    loop {
        let wait = if e.tracks.is_empty() { Duration::from_secs(2) } else { Duration::from_millis(20) };
        event_loop.dispatch(Some(wait), &mut e)?;
        e.holds();
        if checked.elapsed() >= Duration::from_secs(2) {
            checked = Instant::now();
            e.settings(&qh);
        }
        let _ = conn.flush();
    }
}

impl Edges {
    /// Gestures on or off, as config.toml says (lenta may change it).
    fn settings(&mut self, qh: &QueueHandle<Edges>) {
        let mtime = std::fs::metadata(crate::config::path()).and_then(|m| m.modified()).ok();
        if self.seen.is_some() && mtime == self.seen {
            return;
        }
        self.seen = mtime.or(Some(SystemTime::UNIX_EPOCH));
        let cfg = Config::load();
        self.mouse = cfg.gestures_mouse;
        let size = cfg.gesture_edge.clamp(2.0, 60.0);
        let changed = self.strips.first().is_some_and(|s| (s.height - self.edge_px(&s.output, size)).abs() > 0.5);
        if cfg.gestures != self.on || changed {
            self.on = cfg.gestures;
            self.strips.clear();
            self.tracks.clear();
            if self.on {
                let outs: Vec<_> = self.outputs.outputs().collect();
                for o in outs {
                    self.add(qh, o, size);
                }
            }
        }
    }

    /// The strip's height: thin, so it hides nothing an app shows at its
    /// edge (tabs, buttons); a swipe starts at the very edge anyway (a
    /// finger sliding in from the frame, a virtual one stopped by it).
    fn edge_px(&self, _o: &wl_output::WlOutput, size: f32) -> f32 {
        size.round()
    }

    fn add(&mut self, qh: &QueueHandle<Edges>, output: wl_output::WlOutput, size: f32) {
        let Some(info) = self.outputs.info(&output) else { return };
        let screen_h = info.logical_size.map(|s| s.1 as f32).unwrap_or(1080.0);
        let height = self.edge_px(&output, size);
        for edge in [Edge::Bottom, Edge::Top] {
            let surface = self.compositor.create_surface(qh);
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                Layer::Overlay,
                Some("pad-shell-edge"),
                Some(&output),
            );
            let side = if edge == Edge::Bottom { Anchor::BOTTOM } else { Anchor::TOP };
            layer.set_anchor(side | Anchor::LEFT | Anchor::RIGHT);
            layer.set_size(0, height as u32);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.commit();
            self.strips.push(Strip { edge, output: output.clone(), layer, height, screen_h, _buffer: None });
        }
    }

    /// Up from the bottom and held still: the switcher, finger still down.
    fn holds(&mut self) {
        for t in self.tracks.values_mut() {
            if t.edge == Edge::Bottom
                && !t.fired
                && t.pull != Some(Pull::Along)
                && t.d - t.d0 >= t.screen_h * HOLD_AT
                && t.still_since.elapsed() >= HOLD
            {
                t.fired = true;
                let _ = self.tx.send(Gesture::Switcher);
            }
        }
    }

    /// How far in from its edge a point on a strip is.
    fn depth(edge: Edge, height: f32, y: f64) -> f32 {
        match edge {
            Edge::Bottom => height - y as f32,
            Edge::Top => y as f32,
        }
    }
}

impl TouchHandler for Edges {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        surface: wl_surface::WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        self.began(id, &surface, position);
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        let Some(t) = self.tracks.remove(&id) else { return };
        if !t.fired && (t.d - t.d0).abs() < STILL * 2.0 && t.since.elapsed() < Duration::from_millis(400) {
            self.dock(&t.output, t.edge, crate::dash::Touch::Tap(t.x));
            return;
        }
        self.ended(&t);
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, position: (f64, f64)) {
        self.went(id, position);
    }

    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.tracks.retain(|id, _| *id == MOUSE);
    }
}

impl Edges {
    fn began(&mut self, id: i32, surface: &wl_surface::WlSurface, position: (f64, f64)) {
        let Some(s) = self.strips.iter().find(|s| s.layer.wl_surface() == surface) else { return };
        let d = Self::depth(s.edge, s.height, position.1);
        self.tracks.insert(
            id,
            Track {
                edge: s.edge,
                height: s.height,
                screen_h: s.screen_h,
                d0: d,
                d,
                still_d: d,
                still_since: Instant::now(),
                fired: false,
                x: position.0 as f32,
                since: Instant::now(),
                output: s.output.clone(),
                pull: None,
            },
        );
    }

    /// Let go of: far enough, it is done.
    fn ended(&self, t: &Track) {
        if t.fired || t.d - t.d0 < t.screen_h * SWIPE {
            return;
        }
        let g = match t.edge {
            Edge::Bottom => Gesture::Home,
            Edge::Top => Gesture::QuickSettings,
        };
        let _ = self.tx.send(g);
    }

    fn went(&mut self, id: i32, position: (f64, f64)) {
        let Some(t) = self.tracks.get_mut(&id) else { return };
        t.d = Self::depth(t.edge, t.height, position.1);
        if (t.d - t.still_d).abs() > STILL {
            t.still_d = t.d;
            t.still_since = Instant::now();
        }
    }

    /// Tell the docks what goes on over their outermost pixels.
    fn dock(&self, output: &wl_output::WlOutput, edge: Edge, t: crate::dash::Touch) {
        if let Some(name) = self.outputs.info(output).and_then(|i| i.name) {
            crate::dash::at_edge(&name, edge == Edge::Bottom, t);
            crate::bar::at_edge(&name, edge == Edge::Bottom, t);
        }
    }
}

impl PointerHandler for Edges {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        use crate::dash::Touch;
        const LEFT: u32 = 0x110;
        for e in events {
            let Some(s) = self.strips.iter().find(|s| *s.layer.wl_surface() == e.surface) else { continue };
            let (output, edge) = (s.output.clone(), s.edge);
            match e.kind {
                PointerEventKind::Press { button: LEFT, .. } if self.mouse => self.began(MOUSE, &e.surface, e.position),
                PointerEventKind::Motion { .. } if self.tracks.contains_key(&MOUSE) => {
                    self.went(MOUSE, e.position);
                    let Some(t) = self.tracks.get_mut(&MOUSE) else { continue };
                    if t.pull.is_none() {
                        t.pull = pull(e.position.0 as f32 - t.x, t.d - t.d0);
                        if t.pull == Some(Pull::Swipe) {
                            // Not a click on what it began over.
                            self.dock(&output, edge, Touch::Cancel);
                            continue;
                        }
                    }
                    if t.pull == Some(Pull::Swipe) {
                        continue;
                    }
                }
                PointerEventKind::Release { button: LEFT, .. } => {
                    if let Some(t) = self.tracks.remove(&MOUSE).filter(|t| t.pull == Some(Pull::Swipe)) {
                        self.ended(&t);
                        self.dock(&output, edge, Touch::Left);
                        continue;
                    }
                }
                _ => {}
            }
            let t = match e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => Touch::At(e.position.0 as f32),
                PointerEventKind::Leave { .. } => Touch::Left,
                PointerEventKind::Press { button: LEFT, .. } => Touch::Press,
                PointerEventKind::Release { button: LEFT, .. } => Touch::Release,
                _ => continue,
            };
            self.dock(&output, edge, t);
        }
    }
}

impl SeatHandler for Edges {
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
            self.tracks.clear();
        }
        if cap == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
            self.tracks.remove(&MOUSE);
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl CompositorHandler for Edges {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Edges {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.on {
            let size = Config::load().gesture_edge.clamp(2.0, 60.0);
            self.add(qh, output, size);
        }
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let h = self.outputs.info(&output).and_then(|i| i.logical_size).map(|s| s.1 as f32);
        for s in self.strips.iter_mut().filter(|s| s.output == output) {
            if let Some(h) = h {
                s.screen_h = h;
            }
        }
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.strips.retain(|s| s.output != output);
    }
}

impl LayerShellHandler for Edges {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.strips.retain(|s| s.layer.wl_surface() != layer.wl_surface());
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(i) = self.strips.iter().position(|s| s.layer.wl_surface() == layer.wl_surface()) else { return };
        let (w, h) = (cfg.new_size.0.max(1) as i32, cfg.new_size.1.max(1) as i32);
        let stride = w * 4;
        let len = (stride * h) as usize;
        if self.pool.as_ref().is_none_or(|p| p.len() < len) {
            self.pool = SlotPool::new(len * 2, &self.shm).ok();
        }
        let Some(pool) = self.pool.as_mut() else { return };
        // Fully see-through: the strip is only there for the touches.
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

impl ShmHandler for Edges {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Edges {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Edges);
delegate_output!(Edges);
delegate_seat!(Edges);
delegate_touch!(Edges);
delegate_pointer!(Edges);
delegate_layer!(Edges);
delegate_shm!(Edges);
delegate_registry!(Edges);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn into_the_screen_or_along_the_edge() {
        assert_eq!(pull(3.0, 5.0), None);
        assert_eq!(pull(10.0, 30.0), Some(Pull::Swipe));
        assert_eq!((pull(30.0, 10.0), pull(-40.0, 30.0)), (Some(Pull::Along), Some(Pull::Along)));
    }
}
