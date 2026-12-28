//! The hotkeys at a glance (Super + `): all that is in force now, ours and the
//! user's own, over whatever is on screen. Esc, a click or the chord again
//! puts it away; too long for the screen, it scrolls.

use crate::chord::Btn;
use crate::hotkeys::Section;
use crate::switcher::{Gl, init_egl};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};


const NAME: &str = "pad-shell-help";
const IN: f32 = 0.16;
const OUT: f32 = 0.12;

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);
const KEY: Color32 = Color32::from_rgb(52, 58, 76);
/// Of a column and what lies between, points; a row, a heading.
const COL: f32 = 400.0;
const GAP: f32 = 40.0;
const ROW: f32 = 34.0;
const HEAD: f32 = 44.0;
/// Under a section; round it all.
const UNDER: f32 = 22.0;
const PAD: f32 = 36.0;
/// The title over the columns and the hint under them.
const TITLE: f32 = 58.0;
const FOOT: f32 = 40.0;

/// It is up: the pad stays the shell's (`Input::pass`).
static OPEN: AtomicBool = AtomicBool::new(false);

pub fn open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

#[derive(Debug)]
pub enum Cmd {
    /// On this monitor, at this zoom.
    Show { output: String, ui: f32 },
    Input(Btn),
    Close,
    /// Its picture is wanted by what looks at the screen.
    Redraw,
}

/// It has closed.
#[derive(Debug)]
pub struct Closed;

pub fn spawn(to: tokio::sync::mpsc::UnboundedSender<Closed>) -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    let again = tx.clone();
    std::thread::Builder::new().name("help".into()).spawn(move || {
        if let Err(e) = run(rx, again, to) {
            log::error!("hotkeys' screen: {e:#}");
            OPEN.store(false, Ordering::SeqCst);
        }
    })?;
    Ok(tx)
}

// ----------------------------------------------------------------- the drawing

fn tall(s: &Section) -> f32 {
    HEAD + s.rows.len() as f32 * ROW + UNDER
}

/// Which sections stand in which of `n` columns, in their order, so that the
/// tallest is as low as can be; and how tall that is.
fn columns(all: &[f32], n: usize) -> (Vec<Vec<usize>>, f32) {
    let fill = |most: f32| {
        let (mut cols, mut h) = (vec![Vec::new()], 0.0);
        for (i, t) in all.iter().enumerate() {
            if h + t > most && h > 0.0 {
                cols.push(Vec::new());
                h = 0.0;
            }
            h += t;
            cols.last_mut().expect("one at least").push(i);
        }
        cols
    };
    let (mut low, mut high) = (all.iter().copied().fold(0.0, f32::max), all.iter().sum::<f32>());
    while high - low > 1.0 {
        let mid = (low + high) / 2.0;
        if fill(mid).len() <= n { high = mid } else { low = mid }
    }
    (fill(high), high)
}

/// Draws it; how far it can be scrolled.
fn draw(p: &Painter, all: &[Section], screen: Rect, z: f32, scroll: f32, way: f32) -> f32 {
    let [accent, ..] = crate::theme::get().colors;
    p.rect_filled(screen, 0.0, Color32::from_black_alpha((130.0 * way) as u8));
    let (sw, sh) = (screen.width() / z, screen.height() / z);
    let most = (((sw - 48.0 - PAD * 2.0 + GAP) / (COL + GAP)) as usize).clamp(1, 4);
    let sizes: Vec<f32> = all.iter().map(tall).collect();
    let room = sh - 48.0 - PAD * 2.0 - TITLE - FOOT;
    // As few columns as it fits into, else as many as there is place for.
    let (cols, high) = (1..=most).map(|n| columns(&sizes, n)).find(|c| c.1 <= room).unwrap_or_else(|| columns(&sizes, most));
    let (w, inner) = (cols.len() as f32 * (COL + GAP) - GAP, high.min(room));
    let size = vec2(w + PAD * 2.0, inner + PAD * 2.0 + TITLE + FOOT) * z;
    let card = Rect::from_center_size(screen.center() + vec2(0.0, (1.0 - way) * 14.0 * z), size);
    let mut p = p.clone();
    p.multiply_opacity(way);
    p.rect(card, 22.0 * z, Color32::from_rgba_unmultiplied(17, 19, 28, 246), Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
    let o = card.min + vec2(PAD, PAD) * z;
    p.text(o, Align2::LEFT_TOP, "Горячие клавиши", FontId::proportional(24.0 * z), FG);
    let foot = if high > inner + 1.0 { "↑↓ или колесо: листать    Esc или щелчок: закрыть" } else { "Esc или щелчок: закрыть    Изменить: Настройки → Горячие клавиши" };
    p.text(pos2(card.center().x, card.bottom() - 26.0 * z), Align2::CENTER_CENTER, foot, FontId::proportional(13.0 * z), DIM);
    let body = Rect::from_min_size(o + vec2(-4.0, TITLE) * z, vec2(w + 8.0, inner) * z);
    let q = p.with_clip_rect(body.intersect(p.clip_rect()));
    for (n, col) in cols.iter().enumerate() {
        let x = o.x + n as f32 * (COL + GAP) * z;
        let mut y = body.top() - scroll * z;
        for i in col {
            section(&q, &all[*i], pos2(x, y), z, accent);
            y += sizes[*i] * z;
        }
    }
    (high - inner).max(0.0)
}

fn section(p: &Painter, s: &Section, at: Pos2, z: f32, accent: Color32) {
    p.text(at + vec2(0.0, 12.0) * z, Align2::LEFT_CENTER, &s.title, FontId::proportional(15.0 * z), accent);
    for (i, (caps, what)) in s.rows.iter().enumerate() {
        let y = at.y + (HEAD + i as f32 * ROW - 6.0) * z;
        // The keys at the right, one under another; the words have the rest.
        let mut x = at.x + COL * z;
        for (n, cap) in caps.iter().enumerate().rev() {
            let g = p.layout_no_wrap(cap.clone(), FontId::proportional(13.0 * z), FG);
            let w = (g.size().x + 14.0 * z).max(25.0 * z);
            let r = Rect::from_min_size(pos2(x - w, y - 12.5 * z), vec2(w, 25.0 * z));
            p.rect(r, 7.0 * z, KEY, Stroke::new(1.0, Color32::from_white_alpha(36)), StrokeKind::Inside);
            p.galley(r.center() - g.size() / 2.0, g, FG);
            x = r.left() - if n > 0 { 5.0 * z } else { 14.0 * z };
        }
        // One more chord of the same.
        if i > 0 && s.rows[i - 1].1 == *what {
            continue;
        }
        let mut job = egui::text::LayoutJob::simple_singleline(what.clone(), FontId::proportional(14.5 * z), FG);
        job.wrap = egui::text::TextWrapping::truncate_at_width((x - at.x).max(40.0 * z));
        let g = p.layout_job(job);
        p.galley(pos2(at.x, y - g.size().y / 2.0), g, FG);
    }
}

// ------------------------------------------------------------------ the window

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
    all: Vec<Section>,
    output: String,
    ui: f32,
    since: Instant,
    closing: Option<Instant>,
    /// Scrolled, and as far as it goes; points.
    at: f32,
    most: f32,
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
    /// Made when first shown.
    painter: Option<egui_glow::Painter>,
    ctx: Option<egui::Context>,
    surf: Option<Surf>,
    shown: Option<Shown>,
    to: tokio::sync::mpsc::UnboundedSender<Closed>,
    mods: Modifiers,
    /// Which, where, whether it was pulled.
    finger: Option<(i32, (f64, f64), bool)>,
    dirty: bool,
}

fn run(rx: channel::Channel<Cmd>, me: channel::Sender<Cmd>, to: tokio::sync::mpsc::UnboundedSender<Closed>) -> anyhow::Result<()> {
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
        self.shown.as_ref().is_some_and(|s| s.closing.is_some() || s.since.elapsed().as_secs_f32() < IN)
    }

    fn wait(&self) -> Option<Duration> {
        self.moving().then_some(Duration::from_millis(4))
    }

    fn step(&mut self) {
        self.dirty |= self.moving();
        if self.shown.as_ref().and_then(|s| s.closing).is_some_and(|t| t.elapsed().as_secs_f32() >= OUT) {
            self.gone();
        }
    }

    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Win>) {
        match cmd {
            Cmd::Show { output, ui } => self.open(output, ui, qh),
            Cmd::Input(b) => match b {
                Btn::Up => self.scroll(-ROW * 3.0),
                Btn::Down => self.scroll(ROW * 3.0),
                _ => self.close(),
            },
            Cmd::Close => self.close(),
            Cmd::Redraw => self.dirty = true,
        }
    }

    fn open(&mut self, output: String, ui: f32, qh: &QueueHandle<Win>) {
        self.drop_surf();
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
        self.shown = Some(Shown { all: crate::hotkeys::sheet(), output, ui, since: Instant::now(), closing: None, at: 0.0, most: 0.0 });
        (self.finger, self.dirty) = (None, true);
        OPEN.store(true, Ordering::SeqCst);
        crate::sfx::play(crate::sfx::Sound::MenuIn);
        crate::popup::send(crate::popup::Cmd::Hide);
    }

    fn close(&mut self) {
        let Some(s) = self.shown.as_mut().filter(|s| s.closing.is_none()) else { return };
        s.closing = Some(Instant::now());
        self.dirty = true;
        crate::sfx::play(crate::sfx::Sound::MenuOut);
        // The keys are a window's again at once.
        if let Some(f) = &self.surf {
            f.layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            f.layer.commit();
        }
        self.let_go();
    }

    fn let_go(&mut self) {
        if OPEN.swap(false, Ordering::SeqCst) {
            let _ = self.to.send(Closed);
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
        // Chords are the shell's.
        if self.mods.ctrl || self.mods.alt || self.mods.logo {
            return;
        }
        match k {
            Keysym::Up => self.scroll(-ROW * 2.0),
            Keysym::Down => self.scroll(ROW * 2.0),
            Keysym::Page_Up => self.scroll(-ROW * 10.0),
            Keysym::Page_Down | Keysym::space => self.scroll(ROW * 10.0),
            Keysym::Home => self.scroll(-1e6),
            Keysym::End => self.scroll(1e6),
            Keysym::Escape | Keysym::grave | Keysym::Return | Keysym::BackSpace => self.close(),
            _ => {}
        }
    }

    /// By so many logical px.
    fn scroll(&mut self, by: f32) {
        if let Some(s) = &mut self.shown {
            s.at = (s.at + by / s.ui).clamp(0.0, s.most);
            self.dirty = true;
        }
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        for e in events {
            match e.kind {
                PointerEventKind::Press { .. } => self.close(),
                PointerEventKind::Axis { vertical, .. } => self.scroll(vertical.absolute as f32 * 3.0),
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
        let t = (s.since.elapsed().as_secs_f32() / IN).min(1.0);
        let left = s.closing.map_or(1.0, |t| 1.0 - (t.elapsed().as_secs_f32() / OUT).min(1.0));
        let way = (1.0 - (1.0 - t).powi(3)) * left;
        let mut out = ctx.run_ui(raw, |u| {
            s.most = draw(u.painter(), &s.all, u.max_rect(), s.ui, s.at, way);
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
                sh.since = Instant::now();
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
        if !matches!(e.keysym, Keysym::grave | Keysym::Escape) {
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
            self.finger = Some((id, p, false));
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if self.finger.take_if(|f| f.0 == id).is_some_and(|f| !f.2) {
            self.close();
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        let Some(f) = self.finger.as_mut().filter(|f| f.0 == id) else { return };
        // Pulled, it scrolls; a tap puts it all away.
        let by = p.1 - f.1.1;
        if f.2 || by.abs() > 10.0 {
            (f.1, f.2) = (p, true);
            self.scroll(-by as f32);
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.finger = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_columns_in_order() {
        let all = [300.0, 100.0, 100.0, 200.0, 100.0];
        let (c, h) = columns(&all, 2);
        assert_eq!(c, [vec![0, 1], vec![2, 3, 4]]);
        assert!((h - 400.0).abs() < 2.0);
        assert_eq!(columns(&all, 1).0, [vec![0, 1, 2, 3, 4]]);
        assert_eq!(columns(&all, 9).0.concat(), [0, 1, 2, 3, 4]);
    }
}
