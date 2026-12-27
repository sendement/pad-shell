//! The introduction's window: over the whole of the monitor in focus, with
//! its keyboard.

use super::{Cmd, Hit, IN, OPEN, OUT, Reply, Then, View, draw};
use crate::chord::Btn;
use crate::config::Config;
use crate::dummy::Style;
use crate::switcher::{Gl, init_egl};
use egui::{Pos2, Rect, pos2, vec2};
use khronos_egl as egl;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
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
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_touch, registry_handlers,
};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

const NAME: &str = "pad-shell-intro";
/// How often it looks for a pad plugged in or gone.
const LOOK: Duration = Duration::from_secs(1);

pub fn spawn(to: tokio::sync::mpsc::UnboundedSender<Reply>) -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    let again = tx.clone();
    std::thread::Builder::new().name("intro".into()).spawn(move || {
        if let Err(e) = run(rx, again, to) {
            log::error!("introduction: {e:#}");
            OPEN.store(false, Ordering::SeqCst);
        }
    })?;
    Ok(tx)
}

struct Surf {
    layer: LayerSurface,
    viewport: Option<wp_viewport::WpViewport>,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    win: Option<wayland_egl::WlEglSurface>,
    egl: Option<egl::Surface>,
    size: (u32, u32),
    scale: f64,
    ready: bool,
    pending: bool,
}

struct Shown {
    view: View,
    output: String,
    closing: Option<Instant>,
    hits: Vec<(Rect, Hit)>,
    /// The page's corner on the surface, and how much bigger than SIZE.
    o: Pos2,
    k: f32,
    looked: Instant,
}

struct Win {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    arrow: crate::arrow::Arrow,
    touch: Option<wl_touch::WlTouch>,
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    /// Made when first shown: most never see it.
    painter: Option<egui_glow::Painter>,
    ctx: Option<egui::Context>,
    surf: Option<Surf>,
    shown: Option<Shown>,
    to: tokio::sync::mpsc::UnboundedSender<Reply>,
    mods: Modifiers,
    finger: Option<(i32, (f64, f64))>,
    pressed: Option<Hit>,
    dirty: bool,
}

/// The pad that is here: how it is drawn, what it is called.
fn pad(cfg: &Config) -> (Style, Option<String>) {
    let style = crate::remap::style(&cfg.pad_look);
    let name = || match style {
        Style::Steam => "Steam Controller".into(),
        Style::Ps => "PlayStation".into(),
        Style::Xbox if crate::devices::ally() => {
            let all = std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
            all.split(" RC").next().unwrap_or_default().trim().to_owned()
        }
        Style::Xbox => "Xbox".into(),
    };
    (style, crate::devices::pad().then(name))
}

fn run(rx: channel::Channel<Cmd>, me: channel::Sender<Cmd>, to: tokio::sync::mpsc::UnboundedSender<Reply>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Win>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let mut s = Win {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        keyboard: None,
        pointer: None,
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        touch: None,
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        gl,
        painter: None,
        ctx: None,
        surf: None,
        shown: None,
        to,
        mods: Modifiers::default(),
        finger: None,
        pressed: None,
        dirty: false,
    };
    crate::peek::register(move || {
        let _ = me.send(Cmd::Redraw);
    });
    let mut event_loop = EventLoop::<Win>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, s: &mut Win| {
            if let channel::Event::Msg(cmd) = ev {
                s.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    loop {
        event_loop.dispatch(s.wait(), &mut s)?;
        s.step();
        s.render(&qh);
        let _ = conn.flush();
    }
}

impl Win {
    fn moving(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.closing.is_some() || s.view.since.elapsed().as_secs_f32() < IN || s.view.wait().is_some())
    }

    fn wait(&self) -> Option<Duration> {
        self.shown.as_ref().map(|_| if self.moving() { Duration::from_millis(4) } else { LOOK })
    }

    fn step(&mut self) {
        self.dirty |= self.moving();
        let Some(s) = &mut self.shown else { return };
        self.dirty |= s.view.tick();
        if s.closing.is_some_and(|t| t.elapsed().as_secs_f32() >= OUT) {
            return self.gone();
        }
        if s.closing.is_none() && s.looked.elapsed() >= LOOK {
            s.looked = Instant::now();
            let cfg = Config::load();
            let (style, pad) = pad(&cfg);
            // The page tried now is not begun anew for the same pad.
            if s.view.pad != pad || s.view.style != style {
                (s.view.style, s.view.pad) = (style, pad);
                s.view.keys = s.view.pad.is_none();
                s.view.told(&cfg);
                self.dirty = true;
            }
        }
    }

    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Win>) {
        self.dirty = true;
        let then = match (cmd, self.shown.as_mut().filter(|s| s.closing.is_none())) {
            (Cmd::Show { .. }, Some(_)) | (Cmd::Redraw, _) => return,
            (Cmd::Show { output }, None) => return self.open(output, qh),
            (_, None) => return,
            (Cmd::Input(b), Some(s)) => {
                s.view.by(false, Config::load);
                s.view.button(b)
            }
            (Cmd::Act(a), Some(s)) => s.view.act(a),
            (Cmd::Finger(on), Some(s)) => {
                s.view.finger = on;
                return;
            }
        };
        self.then(then);
    }

    fn then(&mut self, t: Then) {
        self.dirty = true;
        match t {
            Then::Nothing => {}
            Then::Finger(on) => {
                let _ = self.to.send(Reply::Finger(on));
            }
            Then::Close => self.close(),
        }
    }

    fn open(&mut self, output: String, qh: &QueueHandle<Win>) {
        self.drop_surf();
        let cfg = Config::load();
        let (style, pad) = pad(&cfg);
        log::info!("introduction: shown on {output}, pad: {pad:?}");
        let out = self.outputs.outputs().find(|w| self.outputs.info(w).and_then(|i| i.name.clone()).as_deref() == Some(output.as_str()));
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, surface.clone(), Layer::Overlay, Some(NAME), out.as_ref());
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        let viewport = if frac.is_some() { self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ())) } else { None };
        layer.commit();
        self.surf = Some(Surf { layer, viewport, frac, win: None, egl: None, size: (0, 0), scale: 1.0, ready: false, pending: false });
        self.shown = Some(Shown { view: View::new(&cfg, style, pad), output, closing: None, hits: Vec::new(), o: Pos2::ZERO, k: 1.0, looked: Instant::now() });
        (self.finger, self.pressed) = (None, None);
        OPEN.store(true, Ordering::SeqCst);
        crate::sfx::play(crate::sfx::Sound::MenuIn);
        crate::popup::send(crate::popup::Cmd::Hide);
    }

    /// Seen or skipped: it does not come by itself any more. The pad is let
    /// go of at once.
    fn close(&mut self) {
        let Some(s) = self.shown.as_mut().filter(|s| s.closing.is_none()) else { return };
        log::info!("introduction: closed at {:?}", s.view.page);
        s.closing = Some(Instant::now());
        super::put("done");
        crate::sfx::play(crate::sfx::Sound::MenuOut);
        self.let_go();
        if let Some(f) = &self.surf {
            f.layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            f.layer.commit();
        }
    }

    fn let_go(&mut self) {
        if OPEN.swap(false, Ordering::SeqCst) {
            let _ = self.to.send(Reply::Closed);
        }
    }

    /// Off the screen; also when the monitor went.
    fn gone(&mut self) {
        self.shown = None;
        self.drop_surf();
        self.let_go();
    }

    fn drop_surf(&mut self) {
        crate::peek::gone(NAME);
        let Some(mut s) = self.surf.take() else { return };
        if let Some(e) = s.egl.take() {
            let _ = self.gl.egl.destroy_surface(self.gl.display, e);
        }
        s.win = None;
        if let Some(v) = s.viewport.take() {
            v.destroy();
        }
        if let Some(f) = s.frac.take() {
            f.destroy();
        }
    }

    fn key(&mut self, k: Keysym) {
        // Chords are the shell's (they come as `Cmd::Act`).
        if self.mods.ctrl || self.mods.alt || self.mods.logo {
            return;
        }
        let b = match k {
            Keysym::Return | Keysym::KP_Enter | Keysym::space => Btn::A,
            Keysym::Escape | Keysym::BackSpace => Btn::B,
            Keysym::Delete => Btn::Select,
            Keysym::Up => Btn::Up,
            Keysym::Down => Btn::Down,
            Keysym::Left => Btn::Left,
            Keysym::Right => Btn::Right,
            _ => return,
        };
        let Some(s) = self.shown.as_mut().filter(|s| s.closing.is_none()) else { return };
        s.view.by(true, Config::load);
        let t = s.view.button(b);
        self.then(t);
    }

    /// Of the page, in SIZE's units; and of the surface.
    fn at(&self, p: (f64, f64)) -> (Pos2, Pos2) {
        let p = pos2(p.0 as f32, p.1 as f32);
        let page = self.shown.as_ref().map_or(p, |s| ((p - s.o) / s.k).to_pos2());
        (page, p)
    }

    fn hit(&self, at: Pos2) -> Option<Hit> {
        self.shown.as_ref()?.hits.iter().rev().find(|h| h.0.contains(at)).map(|h| h.1)
    }

    fn press(&mut self, p: (f64, f64)) {
        let (page, at) = self.at(p);
        self.pressed = self.hit(at);
        if let Some(s) = self.shown.as_mut().filter(|s| s.closing.is_none()) {
            s.view.down(page);
            s.view.hover = self.pressed;
        }
        self.dirty = true;
    }

    fn moved(&mut self, p: (f64, f64)) {
        let (page, at) = self.at(p);
        let on = self.hit(at);
        if let Some(s) = &mut self.shown {
            s.view.drag(page);
            s.view.hover = on;
        }
        self.dirty = true;
    }

    fn release(&mut self, p: (f64, f64)) {
        let (_, at) = self.at(p);
        let on = self.hit(at).filter(|h| self.pressed.take() == Some(*h));
        let mut t = Then::Nothing;
        if let Some(s) = self.shown.as_mut().filter(|s| s.closing.is_none()) {
            s.view.up();
            s.view.hover = None;
            if let Some(h) = on {
                t = s.view.hit(h);
            }
        }
        self.then(t);
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        const LEFT: u32 = 0x110;
        for e in events {
            match e.kind {
                PointerEventKind::Motion { .. } | PointerEventKind::Enter { .. } => self.moved(e.position),
                PointerEventKind::Leave { .. } => {
                    if let Some(s) = &mut self.shown {
                        s.view.hover = None;
                        self.dirty = true;
                    }
                }
                PointerEventKind::Press { button: LEFT, .. } => self.press(e.position),
                PointerEventKind::Release { button: LEFT, .. } => {
                    self.release(e.position);
                    self.moved(e.position);
                }
                _ => {}
            }
        }
    }

    fn render(&mut self, qh: &QueueHandle<Win>) {
        if !self.dirty {
            return;
        }
        let (Some(f), Some(s)) = (&mut self.surf, &mut self.shown) else { return };
        if !f.ready || f.pending {
            return;
        }
        let Some(surf) = f.egl else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        self.dirty = false;
        if self.painter.is_none() {
            self.painter = egui_glow::Painter::new(self.gl.gl.clone(), "", None, false).ok();
        }
        let ctx = self.ctx.get_or_insert_with(crate::osk::fonted);
        let (w, h) = f.size;
        let ppp = f.scale as f32;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let left = s.closing.map_or(1.0, |t| 1.0 - (t.elapsed().as_secs_f32() / OUT).min(1.0));
        let mut out = ctx.run_ui(raw, |u| {
            let p = u.painter().clone();
            (s.hits, s.o, s.k) = draw(&p, &s.view, u.max_rect(), left);
        });
        let prims = ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        let px = [(w as f64 * f.scale).round() as u32, (h as f64 * f.scale).round() as u32];
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0; 4]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
        crate::peek::publish(NAME, &s.output, &self.gl.gl, px, ppp);
        let wl = f.layer.wl_surface().clone();
        wl.frame(qh, wl.clone());
        f.pending = true;
        self.gl.swap(surf, None);
    }

    fn resize(&mut self) {
        let Some(s) = &self.surf else { return };
        let (w, h) = s.size;
        // Not configured yet: no size to give.
        if w == 0 || h == 0 || !s.ready {
            return;
        }
        if let Some(win) = &s.win {
            win.resize((w as f64 * s.scale).round() as i32, (h as f64 * s.scale).round() as i32, 0, 0);
        }
        if let Some(vp) = &s.viewport {
            vp.set_destination(w as i32, h as i32);
        }
        self.dirty = true;
    }
}

impl CompositorHandler for Win {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        if let Some(s) = self.surf.as_mut().filter(|s| s.layer.wl_surface() == surface && s.viewport.is_none()) {
            s.scale = factor as f64;
            surface.set_buffer_scale(factor);
            self.resize();
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        if let Some(s) = &mut self.surf {
            s.pending = false;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Win {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Win {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.gone();
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(s) = self.surf.as_mut().filter(|s| s.layer == *layer) else { return };
        s.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if s.win.is_none() {
            let pw = (s.size.0 as f64 * s.scale).round() as i32;
            let ph = (s.size.1 as f64 * s.scale).round() as i32;
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), pw, ph) else { return };
            let surf =
                unsafe { self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None) };
            let Ok(surf) = surf else { return };
            s.win = Some(win);
            s.egl = Some(surf);
            crate::pad::raise_fingers();
            let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
            let _ = self.gl.egl.swap_interval(self.gl.display, 0);
            if let Some(sh) = &mut self.shown {
                sh.view.since = Instant::now();
            }
        }
        s.ready = true;
        self.resize();
    }
}

impl KeyboardHandler for Win {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(e.keysym);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        // Held Enter does not run through the pages.
        if matches!(e.keysym, Keysym::Up | Keysym::Down | Keysym::Left | Keysym::Right) {
            self.key(e.keysym);
        }
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        m: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.mods = m;
    }
}

impl TouchHandler for Win {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: wl_surface::WlSurface,
        id: i32,
        p: (f64, f64),
    ) {
        // A second finger: the first goes on alone.
        if self.finger.is_none() {
            self.finger = Some((id, p));
            self.press(p);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if let Some((_, p)) = self.finger.take_if(|f| f.0 == id) {
            self.release(p);
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        if let Some(f) = self.finger.as_mut().filter(|f| f.0 == id) {
            f.1 = p;
            self.moved(p);
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        (self.finger, self.pressed) = (None, None);
        if let Some(s) = &mut self.shown {
            (s.view.held, s.view.touched) = (None, false);
        }
    }
}

impl PointerHandler for Win {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        self.pointed(events);
    }
}

impl SeatHandler for Win {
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

impl ProvidesRegistryState for Win {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Win {
    fn event(
        s: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev
            && let Some(f) = &mut s.surf
        {
            f.scale = scale as f64 / 120.0;
            s.resize();
        }
    }
}

delegate_noop!(Win: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Win: ignore wp_viewporter::WpViewporter);
delegate_noop!(Win: ignore wp_viewport::WpViewport);
delegate_seat!(Win);
delegate_keyboard!(Win);
delegate_touch!(Win);
delegate_pointer!(Win);
delegate_compositor!(Win);
delegate_output!(Win);
delegate_layer!(Win);
delegate_registry!(Win);
