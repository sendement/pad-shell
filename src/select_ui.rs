//! The shell chooser's screen (`pad-shell select-ui`, in its own Hyprland:
//! see `select.rs`): the shells as cards, the power below. A shell that
//! wants a password asks for the gamepad code (the root service's window,
//! `code.rs`) or the password (`auth.rs`, typed with the shell's keyboard).

use crate::auth::{self, Answer, Ask, Kind};
use crate::chord::Btn;
use crate::osk;
use crate::select::{self, Prefs, Shell};
use crate::sfx::{self, Sound};
use crate::switcher::{Gl, init_egl};
use anyhow::Result;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use khronos_egl as egl;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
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
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_touch,
    registry_handlers,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(150, 156, 172);
const BG: Color32 = Color32::from_rgb(15, 17, 24);
const CARD: Color32 = Color32::from_rgb(26, 29, 40);
const ACCENT: Color32 = Color32::from_rgb(70, 120, 220);
const FOCUS: Color32 = Color32::from_rgb(150, 190, 255);
const BAD: Color32 = Color32::from_rgb(255, 120, 110);
const TALL: f32 = 560.0;

/// To the screen.
enum WCmd {
    Input(Btn),
    Say(Option<String>, bool),
    Prefs(Prefs),
}

/// From the screen.
enum Ev {
    Choose(String),
    Default(String),
    Power(&'static str),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Shell(usize),
    Off,
    Reboot,
}

struct View {
    shells: Vec<Shell>,
    prefs: Prefs,
    focus: Item,
    say: Option<(String, bool)>,
    since: Instant,
    hits: Vec<(Rect, Item)>,
    touch: Option<(i32, Item)>,
}

impl View {
    fn items(&self) -> Vec<Item> {
        let mut v: Vec<Item> = (0..self.shells.len()).map(Item::Shell).collect();
        v.extend([Item::Off, Item::Reboot]);
        v
    }

    fn step(&mut self, b: Btn) {
        let n = self.shells.len();
        self.focus = match (self.focus, b) {
            (Item::Shell(i), Btn::Left) if i > 0 => Item::Shell(i - 1),
            (Item::Shell(i), Btn::Right) if i + 1 < n => Item::Shell(i + 1),
            (Item::Shell(_), Btn::Down) => Item::Off,
            (Item::Off, Btn::Right) => Item::Reboot,
            (Item::Reboot, Btn::Left) => Item::Off,
            (Item::Off | Item::Reboot, Btn::Up) if n > 0 => {
                let d = self.shells.iter().position(|s| s.id == self.prefs.default).unwrap_or(0);
                Item::Shell(d)
            }
            (f, _) => f,
        };
    }
}

pub async fn run(ask: Option<String>) -> Result<()> {
    let mut prefs = Prefs::load();
    let shells = select::shown(&prefs);
    let (ev_tx, mut ev) = mpsc::unbounded_channel::<Ev>();
    let start = ask.as_deref().and_then(|a| shells.iter().position(|s| s.id == a)).or_else(|| shells.iter().position(|s| s.id == prefs.default));
    let view = View {
        shells: shells.clone(),
        prefs: prefs.clone(),
        focus: Item::Shell(start.unwrap_or(0)),
        say: None,
        since: Instant::now(),
        hits: Vec::new(),
        touch: None,
    };
    let win = spawn(view, ev_tx.clone())?;
    let (rtx, mut replies) = mpsc::unbounded_channel();
    let auth = auth::spawn(rtx)?;
    let (ktx, mut typed) = mpsc::unbounded_channel();
    let keys = osk::spawn(ktx)?;
    let lent = Arc::new(AtomicBool::new(false));
    let l = lent.clone();
    tokio::spawn(crate::code::serve(auth.clone(), move |away| l.store(away, Ordering::Relaxed), crate::code::SOCKET.into(), 0));
    let (ptx, mut pad) = mpsc::unbounded_channel();
    select::read_pads(ptx);
    let place = where_();
    // A check going on: its answers, and how it ended.
    let (done_tx, mut done) = mpsc::unbounded_channel::<(String, bool, Option<String>)>();
    let mut checking = false;
    let (mut auth_open, mut keys_open) = (false, false);
    let mut asked = ask;
    loop {
        if let Some(id) = asked.take() {
            let _ = ev_tx.send(Ev::Choose(id));
        }
        tokio::select! {
            Some((b, down)) = pad.recv() => {
                if lent.load(Ordering::Relaxed) {
                    continue;
                }
                if keys_open {
                    let _ = keys.send(osk::Cmd::Input(b, down));
                } else if auth_open {
                    let _ = auth.send(auth::Cmd::Input(b, down));
                } else if down && !checking {
                    let _ = win.send(WCmd::Input(b));
                }
            }
            Some(r) = replies.recv() => match r {
                auth::Reply::Opened { .. } => auth_open = true,
                auth::Reply::Keyboard(on) => {
                    keys_open = on;
                    let _ = keys.send(if on {
                        osk::Cmd::Open(osk::Place { output: place.0.clone(), screen: place.2, auto: false, own: true })
                    } else {
                        osk::Cmd::Close
                    });
                }
                auth::Reply::Closed => {
                    auth_open = false;
                    if keys_open {
                        keys_open = false;
                        let _ = keys.send(osk::Cmd::Close);
                    }
                }
                auth::Reply::Locked | auth::Reply::LockGone | auth::Reply::Unlock => {}
            },
            Some(t) = typed.recv() => match t {
                osk::Reply::Typed(t) => { let _ = auth.send(auth::Cmd::Typed(t)); }
                osk::Reply::Closed => keys_open = false,
                osk::Reply::Field => {}
            },
            Some(e) = ev.recv() => match e {
                Ev::Choose(id) if checking => log::debug!("select: {id} while checking"),
                Ev::Choose(id) => {
                    let Some(s) = shells.iter().find(|s| s.id == id).cloned() else { continue };
                    if prefs.free(&s.id) {
                        return finish(&s.id);
                    }
                    checking = true;
                    let _ = win.send(WCmd::Say(None, false));
                    tokio::spawn(check(s, auth.clone(), place.clone(), done_tx.clone()));
                }
                Ev::Default(id) => {
                    prefs.default = id;
                    if let Err(e) = prefs.save() {
                        log::warn!("select: {e:#}");
                    }
                    let _ = win.send(WCmd::Prefs(prefs.clone()));
                }
                Ev::Power(what) => {
                    let (ok, e) = crate::lenta_net::act("systemctl", &[what], 10);
                    if !ok {
                        let _ = win.send(WCmd::Say(Some(e), true));
                    }
                }
            },
            Some((id, right, why)) = done.recv() => {
                checking = false;
                if right {
                    return finish(&id);
                }
                let _ = win.send(WCmd::Say(why.clone(), why.is_some()));
            }
        }
    }
}

/// The monitor: its name, the shell's zoom there, its logical size.
fn where_() -> (String, f32, (f32, f32)) {
    let cfg = crate::config::Config::load();
    let v: Option<serde_json::Value> = crate::hypr::request_blocking("j/monitors").ok().and_then(|t| serde_json::from_str(&t).ok());
    let m = v.as_ref().and_then(|v| v.get(0)).cloned().unwrap_or_default();
    let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
    let scale = f("scale").max(0.1);
    let ui = cfg.ui_scale((f("width"), f("height")), scale, (f("physicalWidth"), f("physicalHeight")));
    let screen = ((f("width") / scale) as f32, (f("height") / scale) as f32);
    (m["name"].as_str().unwrap_or_default().to_owned(), ui, screen)
}

/// The code, else the password, for a shell; what came of it.
async fn check(
    s: Shell,
    auth: channel::Sender<auth::Cmd>,
    place: (String, f32, (f32, f32)),
    done: mpsc::UnboundedSender<(String, bool, Option<String>)>,
) {
    let message = format!("Запуск оболочки {}", s.name);
    let m = message.clone();
    let v = tokio::task::spawn_blocking(move || crate::code::verify(&m)).await.unwrap_or(crate::code::Verdict::Password);
    let end = |right: bool, why: Option<&str>| {
        let _ = done.send((s.id.clone(), right, why.map(str::to_owned)));
    };
    match v {
        crate::code::Verdict::Right => return end(true, None),
        crate::code::Verdict::Wrong => return end(false, Some("Неверный код")),
        crate::code::Verdict::Cancelled => return end(false, None),
        crate::code::Verdict::Password => {}
    }
    let (tx, mut answers) = mpsc::unbounded_channel();
    let _ = auth.send(auth::Cmd::Ask(Ask {
        id: format!("select-{}", s.id),
        kind: Kind::Password,
        output: place.0,
        ui: place.1,
        message,
        who: None,
        command: None,
        user: std::env::var("USER").unwrap_or_default(),
        answer: tx,
    }));
    for left in (0..3).rev() {
        let Some(Answer::Password(p)) = answers.recv().await else { return end(false, None) };
        let right = tokio::task::spawn_blocking(move || select::password_right(&p)).await.unwrap_or(false);
        if right {
            let _ = auth.send(auth::Cmd::Done);
            return end(true, None);
        }
        if left > 0 {
            let _ = auth.send(auth::Cmd::Wrong(format!("Неверный пароль, осталось попыток: {left}")));
        }
    }
    let _ = auth.send(auth::Cmd::Done);
    end(false, Some("Неверный пароль"))
}

/// Chosen: told to `pad-shell select`, and this Hyprland ends.
fn finish(id: &str) -> Result<()> {
    sfx::play(Sound::Activate);
    std::fs::write(result_path(), id)?;
    // Tried in a running shell: that one stays.
    if std::env::var_os("PAD_SHELL_SELECT_TEST").is_some() {
        println!("chosen {id}");
        std::process::exit(0);
    }
    let _ = crate::hypr::request_blocking("dispatch hl.dsp.exit()");
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
}

fn result_path() -> std::path::PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    run.join("pad-shell-select")
}

// ------------------------------------------------------------- window

struct Window {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    _compositor: CompositorState,
    _fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    _viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    layer: LayerSurface,
    viewport: Option<wp_viewport::WpViewport>,
    _frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    scale: f64,
    ui: f32,
    zoom: f32,
    configured: bool,
    frame_pending: bool,
    dirty: bool,
    view: View,
    out: mpsc::UnboundedSender<Ev>,
}

fn spawn(view: View, out: mpsc::UnboundedSender<Ev>) -> Result<channel::Sender<WCmd>> {
    let (tx, rx) = channel::channel::<WCmd>();
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    let zoom = where_().1;
    std::thread::Builder::new().name("select".into()).spawn(move || {
        if let Err(e) = window(rx, view, out, zoom, &ok_tx) {
            log::error!("select: {e:#}");
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()??;
    Ok(tx)
}

fn window(
    rx: channel::Channel<WCmd>,
    view: View,
    out: mpsc::UnboundedSender<Ev>,
    zoom: f32,
    ok: &std::sync::mpsc::Sender<Result<()>>,
) -> Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Window>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let painter = egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok();
    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let surface = compositor.create_surface(&qh);
    let layer = layer_shell.create_layer_surface(&qh, surface.clone(), Layer::Top, Some("pad-shell-select"), None);
    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    let frac = fractional.as_ref().map(|f| f.get_fractional_scale(&surface, &qh, ()));
    let viewport = if frac.is_some() { viewporter.as_ref().map(|v| v.get_viewport(&surface, &qh, ())) } else { None };
    layer.commit();
    let mut w = Window {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        touch: None,
        pointer: None,
        _compositor: compositor,
        _fractional: fractional,
        _viewporter: viewporter,
        gl,
        painter,
        ctx: crate::osk::fonted(),
        layer,
        viewport,
        _frac: frac,
        egl_window: None,
        egl_surface: None,
        size: (0, 0),
        scale: 1.0,
        ui: zoom,
        zoom,
        configured: false,
        frame_pending: false,
        dirty: true,
        view,
        out,
    };
    let mut event_loop = EventLoop::<Window>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    event_loop
        .handle()
        .insert_source(rx, |ev, _, w: &mut Window| {
            if let channel::Event::Msg(c) = ev {
                w.command(c);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        let moving = w.view.since.elapsed() < Duration::from_millis(400);
        event_loop.dispatch(if moving { Some(Duration::from_millis(8)) } else { None }, &mut w)?;
        w.dirty |= moving;
        w.render(&qh);
        let _ = conn.flush();
    }
}

impl Window {
    fn command(&mut self, c: WCmd) {
        match c {
            WCmd::Input(b) => self.input(b),
            WCmd::Say(t, bad) => self.view.say = t.map(|t| (t, bad)),
            WCmd::Prefs(p) => self.view.prefs = p,
        }
        self.dirty = true;
    }

    fn input(&mut self, b: Btn) {
        let was = self.view.focus;
        match b {
            Btn::A => self.press(self.view.focus),
            Btn::Y => {
                if let Item::Shell(i) = self.view.focus {
                    sfx::play(Sound::ToggleOn);
                    let _ = self.out.send(Ev::Default(self.view.shells[i].id.clone()));
                }
            }
            _ => self.view.step(b),
        }
        if self.view.focus != was {
            sfx::play(Sound::Navigate);
            self.view.say = None;
        }
    }

    fn press(&mut self, it: Item) {
        self.view.focus = it;
        let _ = self.out.send(match it {
            Item::Shell(i) => Ev::Choose(self.view.shells[i].id.clone()),
            Item::Off => Ev::Power("poweroff"),
            Item::Reboot => Ev::Power("reboot"),
        });
        self.dirty = true;
    }

    fn hit(&self, x: f32, y: f32) -> Option<Item> {
        let at = pos2(x / self.ui, y / self.ui);
        self.view.hits.iter().rev().find(|h| h.0.contains(at)).map(|h| h.1)
    }

    fn render(&mut self, qh: &QueueHandle<Window>) {
        if !self.dirty || !self.configured || self.frame_pending {
            return;
        }
        let Some(surf) = self.egl_surface else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        self.dirty = false;
        let (w, h) = self.size;
        let ppp = self.scale as f32 * self.ui;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32 / self.ui, h as f32 / self.ui))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let view = &mut self.view;
        let mut out = self.ctx.run_ui(raw, |ui| draw(ui, view));
        crate::theme::reshape(&mut out.shapes);
        crate::emoji::dress(&self.ctx, &mut out);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        let px = [(w as f64 * self.scale).round() as u32, (h as f64 * self.scale).round() as u32];
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0, 0.0, 0.0, 1.0]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
        let wl = self.layer.wl_surface().clone();
        wl.frame(qh, wl.clone());
        self.frame_pending = true;
        let _ = self.gl.egl.swap_buffers(self.gl.display, surf);
    }

    fn resize(&mut self) {
        let (w, h) = self.size;
        if w == 0 || h == 0 {
            return;
        }
        if let Some(win) = &self.egl_window {
            win.resize((w as f64 * self.scale).round() as i32, (h as f64 * self.scale).round() as i32, 0, 0);
        }
        if let Some(vp) = &self.viewport {
            vp.set_destination(w as i32, h as i32);
        }
        self.dirty = true;
    }
}

fn line(p: &Painter, at: Pos2, align: Align2, text: &str, size: f32, c: Color32, width: f32) -> Rect {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(FontId::proportional(size), c));
    job.wrap = egui::text::TextWrapping { max_width: width.max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let g = p.layout_job(job);
    let r = align.anchor_size(at, g.size());
    p.galley(r.min, g, c);
    r
}

fn draw(ui: &mut egui::Ui, v: &mut View) {
    let p = ui.painter().clone();
    let screen = ui.ctx().content_rect();
    let k = (v.since.elapsed().as_secs_f32() / 0.35).min(1.0);
    let here = 1.0 - (1.0 - k).powi(3);
    let fade = |c: Color32| c.gamma_multiply(here);
    p.rect_filled(screen, 0.0, BG);
    v.hits.clear();

    let n = v.shells.len().max(1) as f32;
    let gap = 24.0;
    let cw = ((screen.width() - 80.0 - gap * (n - 1.0)) / n).min(260.0);
    let ch = cw * 0.8;
    let total = cw * n + gap * (n - 1.0);
    let top = screen.center().y - ch / 2.0 - 30.0 + (1.0 - here) * 20.0;
    line(&p, pos2(screen.center().x, top - 58.0), Align2::CENTER_CENTER, "Какую оболочку запустить?", 28.0, fade(FG), screen.width() - 40.0);
    let mut x = screen.center().x - total / 2.0;
    for (i, s) in v.shells.iter().enumerate() {
        let r = Rect::from_min_size(pos2(x, top), vec2(cw, ch));
        let on = v.focus == Item::Shell(i);
        let pressed = v.touch.is_some_and(|t| t.1 == Item::Shell(i));
        p.rect_filled(r, 20.0, fade(if on { Color32::from_rgb(36, 44, 66) } else { CARD }));
        if on || pressed {
            p.rect_stroke(r.expand(3.0), 23.0, Stroke::new(3.0, fade(FOCUS)), StrokeKind::Outside);
        }
        line(&p, r.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, &s.name, 26.0, fade(FG), cw - 24.0);
        let mut notes = Vec::new();
        if v.prefs.default == s.id {
            notes.push("по умолчанию");
        }
        if !v.prefs.free(&s.id) {
            notes.push("с паролем");
        }
        line(&p, r.center() + vec2(0.0, 26.0), Align2::CENTER_CENTER, &notes.join(" · "), 15.0, fade(DIM), cw - 24.0);
        v.hits.push((r, Item::Shell(i)));
        x += cw + gap;
    }
    if let Some((t, bad)) = &v.say {
        line(&p, pos2(screen.center().x, top + ch + 34.0), Align2::CENTER_CENTER, t, 17.0, fade(if *bad { BAD } else { DIM }), screen.width() - 40.0);
    }
    // The power, smaller.
    let by = top + ch + 80.0;
    let bw = 190.0;
    for (j, (it, label)) in [(Item::Off, "Выключить"), (Item::Reboot, "Перезагрузить")].into_iter().enumerate() {
        let r = Rect::from_min_size(pos2(screen.center().x - bw - 8.0 + j as f32 * (bw + 16.0), by), vec2(bw, 48.0));
        let on = v.focus == it;
        p.rect_filled(r, 24.0, fade(if on { ACCENT } else { CARD }));
        line(&p, r.center(), Align2::CENTER_CENTER, label, 17.0, fade(FG), bw - 20.0);
        v.hits.push((r, it));
    }
    let hint = match v.focus {
        Item::Shell(_) => "A запустить    Y по умолчанию    ◀ ▶ выбор",
        _ => "A выбрать    вверх: к оболочкам",
    };
    line(&p, pos2(screen.center().x, screen.bottom() - 28.0), Align2::CENTER_CENTER, hint, 15.0, fade(DIM), screen.width() - 40.0);
    let _ = v.items();
}

impl CompositorHandler for Window {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        if self.viewport.is_none() {
            self.scale = factor as f64;
            surface.set_buffer_scale(factor);
            self.resize();
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Window {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Window {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {}

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        self.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        self.ui = self.zoom.min(self.size.1 as f32 / TALL).max(0.1);
        if self.egl_window.is_none() {
            let pw = (self.size.0 as f64 * self.scale).round() as i32;
            let ph = (self.size.1 as f64 * self.scale).round() as i32;
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), pw, ph) else { return };
            let surf =
                unsafe { self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None) };
            let Ok(surf) = surf else { return };
            self.egl_window = Some(win);
            self.egl_surface = Some(surf);
            let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
            let _ = self.gl.egl.swap_interval(self.gl.display, 0);
            if let Some(vp) = &self.viewport {
                vp.set_destination(self.size.0 as i32, self.size.1 as i32);
            } else {
                layer.wl_surface().set_buffer_scale(self.scale.round() as i32);
            }
            self.view.since = Instant::now();
        } else {
            self.resize();
        }
        self.configured = true;
        self.dirty = true;
    }
}

impl TouchHandler for Window {
    #[allow(clippy::too_many_arguments)]
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: wl_surface::WlSurface, id: i32, p: (f64, f64)) {
        if self.view.touch.is_none() {
            self.view.touch = self.hit(p.0 as f32, p.1 as f32).map(|i| (id, i));
            self.dirty = true;
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if let Some((_, it)) = self.view.touch.take_if(|t| t.0 == id) {
            self.press(it);
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        let on = self.hit(p.0 as f32, p.1 as f32);
        if self.view.touch.is_some_and(|t| t.0 == id && Some(t.1) != on) {
            self.view.touch = None;
            self.dirty = true;
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.view.touch = None;
    }
}

impl PointerHandler for Window {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        const BTN_LEFT: u32 = 0x110;
        for e in events {
            if let PointerEventKind::Release { button: BTN_LEFT, .. } = e.kind
                && let Some(it) = self.hit(e.position.0 as f32, e.position.1 as f32)
            {
                self.press(it);
            }
        }
    }
}

impl SeatHandler for Window {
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
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, _: Capability) {}
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl ProvidesRegistryState for Window {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Window {
    fn event(
        w: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            w.scale = scale as f64 / 120.0;
            w.resize();
        }
    }
}

delegate_noop!(Window: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Window: ignore wp_viewporter::WpViewporter);
delegate_noop!(Window: ignore wp_viewport::WpViewport);
delegate_seat!(Window);
delegate_touch!(Window);
delegate_pointer!(Window);
delegate_compositor!(Window);
delegate_output!(Window);
delegate_layer!(Window);
delegate_registry!(Window);
