//! The radial menu: a ring of actions around a finger, opened by its lower
//! trigger. The finger's stick points at one, letting go of the trigger
//! does it; the stick in the middle does nothing.
//!
//! Only drawn here (egui on its own thread and Wayland connection); what
//! is chosen is worked out in `finger.rs`, done in `main.rs`.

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
use smithay_client_toolkit::{delegate_compositor, delegate_layer, delegate_output, delegate_registry, registry_handlers};
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_client::protocol::{wl_output, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle, Dispatch, delegate_noop};

/// What the menu can hold: id, words.
pub const ACTIONS: &[(&str, &str, &str)] = &[
    ("right_click", "Right click", "Правый клик"),
    ("copy", "Copy", "Копировать"),
    ("paste", "Paste", "Вставить"),
    ("cut", "Cut", "Вырезать"),
    ("undo", "Undo", "Отменить"),
    ("redo", "Redo", "Повторить"),
    ("select_all", "Select all", "Выделить всё"),
    ("enter", "Enter", "Enter"),
    ("escape", "Esc", "Esc"),
    ("keyboard", "Keyboard", "Клавиатура"),
    ("screenshot", "Screenshot", "Скриншот"),
    ("record", "Screen recording", "Запись экрана"),
    ("close", "Close window", "Закрыть окно"),
];

/// The menu's own when nothing is set.
pub const DEFAULT: &[&str] = &["right_click", "copy", "paste", "cut", "undo", "select_all", "keyboard", "screenshot"];

/// The words for an action.
pub fn words(id: &str) -> &'static str {
    ACTIONS.iter().find(|a| a.0 == id).map(|a| a.2).unwrap_or("?")
}

#[derive(Debug, Clone)]
pub enum Cmd {
    /// Around (x, y) on this monitor; `ui`: the shell's zoom there.
    /// `items`: their words.
    Open { output: String, at: (f32, f32), items: Vec<String>, ui: f32 },
    /// The item pointed at, if any.
    Select(Option<usize>),
    Close,
}

pub fn spawn() -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("radial".into()).spawn(move || {
        if let Err(e) = run(rx, &ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()??;
    Ok(tx)
}

/// How long it takes to open.
const OPEN: f32 = 0.12;

struct Shown {
    items: Vec<String>,
    ui: f32,
    sel: Option<usize>,
    since: Instant,
}

impl Shown {
    /// Outer radius, logical px.
    fn radius(&self) -> f32 {
        140.0 * self.ui
    }
}

struct Radial {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    layer: Option<LayerSurface>,
    /// The monitor's scale: so many pixels to a logical one, or the
    /// compositor would stretch it.
    scale: f64,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    viewport: Option<wp_viewport::WpViewport>,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: u32,
    configured: bool,
    frame_pending: bool,
    dirty: bool,
    shown: Option<Shown>,
}

fn run(rx: channel::Channel<Cmd>, ok: &std::sync::mpsc::Sender<anyhow::Result<()>>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Radial>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let painter = egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok();
    let mut r = Radial {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        gl,
        painter,
        ctx: crate::osk::fonted(),
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        layer: None,
        scale: 1.0,
        frac: None,
        viewport: None,
        egl_window: None,
        egl_surface: None,
        size: 0,
        configured: false,
        frame_pending: false,
        dirty: false,
        shown: None,
    };
    let mut event_loop = EventLoop::<Radial>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, r: &mut Radial| {
            if let channel::Event::Msg(cmd) = ev {
                r.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        let opening = r.shown.as_ref().is_some_and(|s| s.since.elapsed().as_secs_f32() < OPEN + 0.05);
        if opening {
            r.dirty = true;
        }
        event_loop.dispatch(opening.then_some(Duration::from_millis(10)), &mut r)?;
        r.render(&qh);
        let _ = conn.flush();
    }
}

impl Radial {
    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Radial>) {
        match cmd {
            Cmd::Open { output, at, items, ui } => {
                self.close();
                if items.is_empty() {
                    return;
                }
                let s = Shown { items, ui, sel: None, since: Instant::now() };
                let side = (s.radius() * 2.0 + 24.0).ceil() as u32;
                let out = self
                    .outputs
                    .outputs()
                    .find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(output.as_str()));
                let surface = self.compositor.create_surface(qh);
                // Touches go through: it is only a picture.
                if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
                    surface.set_input_region(Some(region.wl_region()));
                }
                self.scale = 1.0;
                self.frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
                let vp = self.viewporter.as_ref().filter(|_| self.frac.is_some());
                self.viewport = vp.map(|v| v.get_viewport(&surface, qh, ()));
                let layer = self.layer_shell.create_layer_surface(
                    qh,
                    surface,
                    Layer::Overlay,
                    Some("pad-shell-radial0".to_owned()),
                    out.as_ref(),
                );
                layer.set_anchor(Anchor::TOP | Anchor::LEFT);
                layer.set_size(side, side);
                layer.set_exclusive_zone(-1);
                layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                let h = side as f32 / 2.0;
                layer.set_margin((at.1 - h).round() as i32, 0, 0, (at.0 - h).round() as i32);
                layer.commit();
                self.layer = Some(layer);
                self.size = side;
                self.shown = Some(s);
                crate::sfx::play(crate::sfx::Sound::MenuIn);
                self.dirty = true;
            }
            Cmd::Select(sel) => {
                if let Some(s) = &mut self.shown
                    && s.sel != sel
                {
                    s.sel = sel;
                    if sel.is_some() {
                        crate::sfx::play(crate::sfx::Sound::Navigate);
                    }
                    self.dirty = true;
                }
            }
            Cmd::Close => self.close(),
        }
    }

    fn close(&mut self) {
        if let Some(surf) = self.egl_surface.take() {
            let _ = self.gl.egl.destroy_surface(self.gl.display, surf);
        }
        self.egl_window = None;
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.frac.take() {
            f.destroy();
        }
        self.layer = None;
        self.shown = None;
        self.configured = false;
        self.frame_pending = false;
    }

    /// Its side in real pixels.
    fn px(&self) -> u32 {
        ((self.size as f64 * self.scale).round() as u32).max(1)
    }

    fn fit(&mut self) {
        let px = self.px() as i32;
        if let Some(win) = &self.egl_window {
            win.resize(px, px, 0, 0);
        }
        if let Some(vp) = &self.viewport
            && self.size > 0
        {
            vp.set_destination(self.size as i32, self.size as i32);
        }
        self.dirty = true;
    }

    fn render(&mut self, qh: &QueueHandle<Radial>) {
        if !self.dirty || !self.configured || self.frame_pending {
            return;
        }
        let (Some(surf), Some(s), Some(layer)) = (self.egl_surface, &self.shown, &self.layer) else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        self.dirty = false;
        let (side, ppp, px) = (self.size as f32, self.scale as f32, [self.px(); 2]);
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(side, side))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut out = self.ctx.run_ui(raw, |ui| draw(ui, s, side));
        crate::theme::reshape(&mut out.shapes);
        crate::emoji::dress(&self.ctx, &mut out);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0, 0.0, 0.0, 0.0]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
        let wl = layer.wl_surface().clone();
        wl.frame(qh, wl.clone());
        self.frame_pending = true;
        let _ = self.gl.egl.swap_buffers(self.gl.display, surf);
    }
}

/// The direction (radians, 0 = right, clockwise as y goes down) of item
/// `i` of `n`; the first is at the top.
pub fn angle_of(i: usize, n: usize) -> f32 {
    -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / n as f32
}

/// The item a stick tilted (x, y) (down positive) points at.
pub fn item_at(x: f32, y: f32, n: usize) -> usize {
    let step = std::f32::consts::TAU / n as f32;
    let a = y.atan2(x) + std::f32::consts::FRAC_PI_2;
    (((a / step).round() as i64).rem_euclid(n as i64)) as usize
}

fn draw(ui: &mut egui::Ui, s: &Shown, side: f32) {
    let p = ui.painter();
    let c = pos2(side / 2.0, side / 2.0);
    let t = (s.since.elapsed().as_secs_f32() / OPEN).min(1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    let k = 0.6 + 0.4 * e;
    let alpha = e;
    let r_out = s.radius() * k;
    let r_in = r_out * 0.34;
    let n = s.items.len();
    let step = std::f32::consts::TAU / n as f32;
    let gap = (3.0 * s.ui / ((r_in + r_out) / 2.0)).min(step * 0.2);
    let fade = |c: Color32| c.gamma_multiply(alpha);
    // The ring's ground.
    p.circle_filled(c, r_out + 3.0, fade(Color32::from_rgba_unmultiplied(0, 0, 0, 70)));
    for (i, id) in s.items.iter().enumerate() {
        let mid = angle_of(i, n);
        let (a0, a1) = (mid - step / 2.0 + gap / 2.0, mid + step / 2.0 - gap / 2.0);
        let chosen = s.sel == Some(i);
        let fill = if chosen { Color32::from_rgb(70, 120, 220) } else { Color32::from_rgba_unmultiplied(28, 31, 40, 235) };
        sector(p, c, r_in, r_out, a0, a1, fade(fill));
        // Narrow sectors have more room further out.
        let rm = r_in + (r_out - r_in) * if n > 6 { 0.62 } else { 0.5 } + if chosen { 4.0 * s.ui } else { 0.0 };
        let at = c + vec2(mid.cos(), mid.sin()) * rm;
        let size = (15.0 * s.ui * k).max(8.0);
        let col = if chosen { Color32::WHITE } else { Color32::from_gray(215) };
        let room = room(at - c, (r_in, r_out), mid, step, size);
        fitted(p, at, id, size, room - 10.0 * s.ui * k, fade(col));
    }
    // The middle: what letting go will do.
    p.circle_filled(c, r_in - 3.0 * s.ui, fade(Color32::from_rgba_unmultiplied(18, 20, 26, 235)));
    p.circle_stroke(c, r_in - 3.0 * s.ui, Stroke::new(1.5, fade(Color32::from_gray(90))));
    let (words_mid, col) = match s.sel {
        Some(i) => (s.items[i].clone(), Color32::WHITE),
        None => ("Отмена".to_owned(), Color32::from_gray(150)),
    };
    fitted(p, c, &words_mid, (12.0 * s.ui * k).max(7.0), r_in * 1.55, fade(col));
}

/// How wide a line about `at` (from the middle) may be, so high, to stay in
/// its sector.
fn room(at: egui::Vec2, (r_in, r_out): (f32, f32), mid: f32, step: f32, high: f32) -> f32 {
    let inside = |x: f32, y: f32| {
        let (r, off) = (x.hypot(y), (y.atan2(x) - mid).rem_euclid(std::f32::consts::TAU));
        r > r_in && r < r_out && off.min(std::f32::consts::TAU - off) < step / 2.0
    };
    let wide = |w: f32| [-1.0, 1.0].iter().all(|x| [-0.5, 0.5].iter().all(|y| inside(at.x + x * w, at.y + y * high)));
    (1..).map(|w| w as f32).take_while(|w| *w < r_out && wide(*w)).last().unwrap_or(1.0) * 2.0
}

/// Words in so much room: over several lines, smaller if one is too long.
fn fitted(p: &egui::Painter, at: Pos2, words: &str, size: f32, room: f32, col: Color32) {
    let width = |w: &str| p.layout_no_wrap(w.to_owned(), FontId::proportional(size), col).size().x;
    let longest = words.split_whitespace().map(width).fold(0.0, f32::max);
    let size = size * (room / longest.max(1.0)).clamp(0.5, 1.0);
    // Between words only: one too long even so sticks out a little.
    let room = room.max(words.split_whitespace().map(|w| p.layout_no_wrap(w.to_owned(), FontId::proportional(size), col).size().x).fold(0.0, f32::max));
    let mut job = egui::text::LayoutJob::simple(words.to_owned(), FontId::proportional(size), col, room + 1.0);
    job.halign = egui::Align::Center;
    let g = p.layout_job(job);
    p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, col);
}

/// An annulus piece from angle a0 to a1, as a fan of quads.
fn sector(p: &egui::Painter, c: Pos2, r0: f32, r1: f32, a0: f32, a1: f32, fill: Color32) {
    let steps = (((a1 - a0) * r1 / 6.0).ceil() as usize).clamp(4, 64);
    let mut mesh = egui::Mesh::default();
    for j in 0..=steps {
        let a = a0 + (a1 - a0) * j as f32 / steps as f32;
        let d = vec2(a.cos(), a.sin());
        mesh.colored_vertex(c + d * r0, fill);
        mesh.colored_vertex(c + d * r1, fill);
    }
    for j in 0..steps as u32 {
        let b = j * 2;
        mesh.add_triangle(b, b + 1, b + 2);
        mesh.add_triangle(b + 1, b + 3, b + 2);
    }
    p.add(egui::Shape::mesh(mesh));
}

impl CompositorHandler for Radial {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Radial {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Radial {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.close();
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        if self.egl_window.is_none() {
            let px = self.px() as i32;
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), px, px) else { return };
            let surf = unsafe {
                self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
            };
            let Ok(surf) = surf else { return };
            self.egl_window = Some(win);
            self.egl_surface = Some(surf);
            let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
            let _ = self.gl.egl.swap_interval(self.gl.display, 0);
        }
        self.configured = true;
        self.fit();
    }
}

impl ProvidesRegistryState for Radial {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Radial {
    fn event(
        me: &mut Self,
        of: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            if me.frac.as_ref() == Some(of) {
                me.scale = scale as f64 / 120.0;
                me.fit();
            }
        }
    }
}

delegate_noop!(Radial: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Radial: ignore wp_viewporter::WpViewporter);
delegate_noop!(Radial: ignore wp_viewport::WpViewport);
delegate_compositor!(Radial);
delegate_output!(Radial);
delegate_layer!(Radial);
delegate_registry!(Radial);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_stay_in_their_sector() {
        let of = |i: usize, n: usize| {
            let mid = angle_of(i, n);
            room(vec2(mid.cos(), mid.sin()) * 134.0, (68.0, 200.0), mid, std::f32::consts::TAU / n as f32, 20.0)
        };
        // Beside the middle: no wider than the ring; over it, than the sector.
        assert!((115.0..132.0).contains(&of(1, 4)), "{}", of(1, 4));
        assert!((65.0..85.0).contains(&of(0, 10)), "{}", of(0, 10));
        // Aslant there is less than either.
        assert!(of(1, 10) < of(3, 10) + 30.0 && of(1, 10) < 100.0, "{}", of(1, 10));
    }

    #[test]
    fn stick_points_at_items() {
        // Eight items, the first at the top, going clockwise.
        assert_eq!(item_at(0.0, -1.0, 8), 0);
        assert_eq!(item_at(1.0, -1.0, 8), 1);
        assert_eq!(item_at(1.0, 0.0, 8), 2);
        assert_eq!(item_at(0.0, 1.0, 8), 4);
        assert_eq!(item_at(-1.0, 0.0, 8), 6);
        assert_eq!(item_at(-0.9, -1.0, 8), 7);
        // Three items: top, lower right, lower left.
        assert_eq!(item_at(0.0, -1.0, 3), 0);
        assert_eq!(item_at(0.8, 0.6, 3), 1);
        assert_eq!(item_at(-0.8, 0.6, 3), 2);
    }
}
