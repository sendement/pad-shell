//! The shell chooser's screen (`pad-shell select-ui`, in its own Hyprland:
//! see `select.rs`): on the lock's wallpaper and under its clock
//! (`lock/look.rs`) the shells as cards, the power below. A shell that
//! wants a password asks for the gamepad code (the root service's window,
//! `code.rs`) or the password (`auth.rs`, typed with the shell's keyboard).

use crate::auth::{self, Answer, Ask, Kind};
use crate::chord::Btn;
use crate::osk;
use crate::lock::look::{self, Pics};
use crate::select::{self, Prefs, Shell};
use crate::sfx::{self, Sound};
use crate::switcher::{Gl, init_egl};
use anyhow::Result;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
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
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat, delegate_touch,
    registry_handlers,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

const FG: Color32 = Color32::from_rgb(240, 242, 248);
const DIM: Color32 = Color32::from_rgb(200, 205, 216);
/// The wallpaper is waited for so long, then all comes on the lock's plain
/// ground; a slower one comes over that.
const WAIT: Duration = Duration::from_millis(1500);
const ACCENT: Color32 = Color32::from_rgb(70, 120, 220);
const FOCUS: Color32 = Color32::from_rgb(150, 190, 255);
const BAD: Color32 = Color32::from_rgb(255, 120, 110);
const TALL: f32 = 560.0;

/// To the screen.
enum WCmd {
    Input(Btn),
    Say(Option<String>, bool),
    Prefs(Prefs),
    /// A window that asks is up, or gone.
    Asking(bool),
    /// So is the keyboard.
    Keys(bool),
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
    hits: Vec<(Rect, Item)>,
    touch: Option<(i32, Item)>,
    /// The clock and what it is all on, as on the lock.
    look: look::View,
    back: Back,
    /// It has come: at once with the wallpaper, or without.
    begun: bool,
    born: Instant,
    /// Is one set at all?
    wall: bool,
    looks: Vec<Looks>,
    /// How much each thing has the focus, on its way.
    lit: Vec<f32>,
    last: Instant,
    /// A code or a password is asked: the cards make way for it, all but
    /// the chosen one's name; the keyboard is up.
    asking: bool,
    keys: bool,
    battery: (Option<Instant>, Option<(u8, bool)>),
}

/// The wallpaper: waited for from then on, being blurred, there (or not to be).
enum Back {
    Waits(Instant),
    Made(std::sync::mpsc::Receiver<(egui::ColorImage, egui::ColorImage)>),
    /// `late`: over the plain ground.
    There { pic: Option<egui::TextureHandle>, late: bool },
}

impl View {
    fn items(&self) -> Vec<Item> {
        let mut v: Vec<Item> = (0..self.shells.len()).map(Item::Shell).collect();
        v.extend([Item::Off, Item::Reboot]);
        v
    }

    /// Before each frame. Is anything on its way?
    fn turn(&mut self, ctx: &egui::Context, output: &str) -> bool {
        self.back = match std::mem::replace(&mut self.back, Back::There { pic: None, late: false }) {
            // None is set, or it cannot be read.
            Back::Waits(t) if t.elapsed() > Duration::from_secs(20) => Back::There { pic: None, late: false },
            Back::Waits(t) => match crate::wall::backdrop(output) {
                Some(b) => {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let sigma = crate::lock::sigma(crate::config::Config::load().lock_blur, true);
                    std::thread::spawn(move || tx.send(crate::lock::pictures(&b, sigma)));
                    Back::Made(rx)
                }
                None => Back::Waits(t),
            },
            Back::Made(rx) => match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => Back::Made(rx),
                r => {
                    let pic = r.ok().map(|(_, soft)| ctx.load_texture("select-back", soft, egui::TextureOptions::LINEAR));
                    Back::There { pic, late: self.begun }
                }
            },
            b => b,
        };
        let there = matches!(self.back, Back::There { .. });
        if !self.begun && (there || !self.wall || self.born.elapsed() > WAIT) {
            self.begun = true;
            self.look.begin();
        }
        if self.battery.0.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            self.battery = (Some(Instant::now()), crate::bar::battery());
        }
        let late = matches!(self.back, Back::There { late: true, .. });
        self.look.step(ctx, self.asking, self.asking && self.keys, late);
        let k = 1.0 - (-self.last.elapsed().as_secs_f32().min(0.05) * 14.0).exp();
        self.last = Instant::now();
        let mut moves = (self.wall && !there) || self.look.moving();
        let mut go = |v: &mut f32, to: f32| {
            *v += (to - *v) * k;
            if (*v - to).abs() < 0.004 {
                *v = to;
            } else {
                moves = true;
            }
        };
        let items = self.items();
        self.lit.resize(items.len(), 0.0);
        for (v, it) in self.lit.iter_mut().zip(items) {
            go(v, (it == self.focus) as u8 as f32);
        }
        moves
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
        hits: Vec::new(),
        touch: None,
        look: look::View::quiet(),
        back: Back::Waits(Instant::now()),
        begun: false,
        born: Instant::now(),
        wall: crate::config::Config::load().wallpaper.is_some_and(|p| p.is_file()),
        looks: Vec::new(),
        lit: Vec::new(),
        last: Instant::now(),
        asking: false,
        keys: false,
        battery: (None, None),
    };
    // Draws the wallpaper, and has it for us.
    if let Err(e) = crate::wall::spawn() {
        log::warn!("select: the wallpaper: {e:#}");
    }
    let win = spawn(view, ev_tx.clone())?;
    let (rtx, mut replies) = mpsc::unbounded_channel();
    auth::on_choice();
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
    // The reader waits meanwhile; let go of, fprintd sees it end.
    let mut finger: Option<tokio::task::JoinHandle<()>> = None;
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
                crate::pad::used();
                if keys_open {
                    let _ = keys.send(osk::Cmd::Input(b, down));
                } else if auth_open {
                    let _ = auth.send(auth::Cmd::Input(b, down));
                } else if down && !checking {
                    let _ = win.send(WCmd::Input(b));
                }
            }
            Some(r) = replies.recv() => match r {
                auth::Reply::Opened { .. } => {
                    auth_open = true;
                    let _ = win.send(WCmd::Asking(true));
                }
                auth::Reply::Keyboard(on) => {
                    keys_open = on;
                    let _ = win.send(WCmd::Keys(on));
                    let _ = auth.send(auth::Cmd::Keys(on));
                    let _ = keys.send(if on {
                        osk::Cmd::Open(osk::Place { output: place.0.clone(), screen: place.2, auto: false, own: true })
                    } else {
                        osk::Cmd::Close
                    });
                }
                auth::Reply::Closed => {
                    auth_open = false;
                    let _ = win.send(WCmd::Asking(false));
                    if keys_open {
                        keys_open = false;
                        let _ = win.send(WCmd::Keys(false));
                        let _ = keys.send(osk::Cmd::Close);
                    }
                }
                auth::Reply::Locked | auth::Reply::LockGone | auth::Reply::Unlock => {}
            },
            Some(t) = typed.recv() => match t {
                osk::Reply::Typed(t) => { let _ = auth.send(auth::Cmd::Typed(t)); }
                osk::Reply::Closed => {
                    keys_open = false;
                    let _ = win.send(WCmd::Keys(false));
                    let _ = auth.send(auth::Cmd::Keys(false));
                }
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
                    let (a, d, id) = (auth.clone(), done_tx.clone(), s.id.clone());
                    finger = Some(tokio::spawn(async move {
                        crate::prints::finger(&a).await;
                        let _ = d.send((id, true, None));
                    }));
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
                if let Some(f) = finger.take() {
                    f.abort();
                    let _ = auth.send(auth::Cmd::Print(false));
                }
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
    let ui = crate::screen::ui(&m, &cfg, "");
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
        end();
    }
    let _ = crate::hypr::request_blocking("dispatch hl.dsp.exit()");
    std::thread::sleep(Duration::from_millis(300));
    end();
}

/// At once: the threads that draw would fall over what an orderly end takes
/// from under them.
fn end() -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    // SAFETY: only ends the process.
    unsafe { libc::_exit(0) }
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
    arrow: crate::arrow::Arrow,
    keyboard: Option<wl_keyboard::WlKeyboard>,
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
    output: String,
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
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        keyboard: None,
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
        output: where_().0,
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
    w.view.looks = w.view.shells.iter().map(|s| Looks::of(&w.ctx, s)).collect();
    let mut moving = true;
    loop {
        // At rest the clock still goes.
        event_loop.dispatch(Some(Duration::from_millis(if moving { 8 } else { 1000 })), &mut w)?;
        moving = w.view.turn(&w.ctx, &w.output);
        w.dirty = true;
        w.render(&qh);
        let _ = conn.flush();
    }
}

impl Window {
    fn command(&mut self, c: WCmd) {
        match c {
            WCmd::Input(b) => {
                // The hints are for the pad now.
                self.view.look.look();
                self.input(b)
            }
            WCmd::Say(t, bad) => self.view.say = t.map(|t| (t, bad)),
            WCmd::Prefs(p) => self.view.prefs = p,
            WCmd::Asking(on) => self.view.asking = on,
            WCmd::Keys(on) => self.view.keys = on,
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
        // The window over it has the word.
        if self.view.asking {
            return;
        }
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
        self.gl.swap(surf, None);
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

/// What a shell is known by: words in its session's name, its mark
/// (`shells/`, white), its colours from the upper left to the lower right.
type Brand = (&'static [&'static str], Option<&'static str>, [u32; 2]);
#[rustfmt::skip]
const BRANDS: &[Brand] = &[
    (&["plasma", "kde"], Some(include_str!("shells/kdeplasma.svg")), [0x2f_a8_ee, 0x15_4a_9c]),
    // Its own picture comes with it.
    (&["steam", "gamescope"], None, [0x2a_6f_a8, 0x10_1a_30]),
    (&["unity"], Some(include_str!("shells/unity.svg")), [0xe9_54_20, 0x5e_27_50]),
    (&["pop", "cosmic"], Some(include_str!("shells/popos.svg")), [0x48_b9_c7, 0x1d_56_6e]),
    (&["gnome"], Some(include_str!("shells/gnome.svg")), [0x5b_8f_dc, 0x3b_2f_7a]),
    (&["cinnamon"], Some(include_str!("shells/cinnamon.svg")), [0xe8_7a_3a, 0x8c_2c_1c]),
    (&["mate"], Some(include_str!("shells/mate.svg")), [0x9a_da_5a, 0x3c_78_2c]),
    (&["xfce"], Some(include_str!("shells/xfce.svg")), [0x1f_b4_e8, 0x0a_5a_80]),
    (&["lxqt"], None, [0x2c_90_d8, 0x10_3a_66]),
    (&["budgie"], None, [0x6b_ca_81, 0x2a_5f_8c]),
    (&["deepin"], Some(include_str!("shells/deepin.svg")), [0x2c_a7_f8, 0x3a_3a_c0]),
    (&["pantheon"], Some(include_str!("shells/elementary.svg")), [0x64_ba_ff, 0x2a_4c_7c]),
    (&["niri"], Some(include_str!("shells/niri.svg")), [0xe0_5a_78, 0x6a_2a_70]),
    (&["sway"], Some(include_str!("shells/sway.svg")), [0x68_b0_7a, 0x24_4c_4a]),
    (&["i3"], Some(include_str!("shells/i3.svg")), [0x52_c0_ff, 0x1e_4e_78]),
    (&["hyprland"], Some(include_str!("shells/hyprland.svg")), [0x40_d8_e0, 0x12_62_86]),
];

/// One not known: its own colours all the same, the same each time.
const OTHERS: &[[u32; 2]] = &[[0x8a_74_e0, 0x3a_2c_70], [0xd0_70_a8, 0x5e_2a_58], [0x4a_b0_a0, 0x1c_4c_54], [0xc8_98_48, 0x5e_3c_24]];

fn brand(id: &str) -> (Option<&'static str>, [u32; 2]) {
    let id = id.to_lowercase();
    match BRANDS.iter().find(|b| b.0.iter().any(|w| id.split(['-', '_', '.']).any(|p| p.starts_with(w)))) {
        Some(b) => (b.1, b.2),
        None => (None, OTHERS[id.bytes().map(usize::from).sum::<usize>() % OTHERS.len()]),
    }
}

/// A shell's looks as textures.
struct Looks {
    /// Its mark; none: ours, or its first letter.
    mark: Option<egui::TextureHandle>,
    /// Its colours; ours lies on the theme's accent.
    ground: egui::TextureHandle,
}

impl Looks {
    fn of(ctx: &egui::Context, s: &Shell) -> Looks {
        let (mark, [a, b]) = brand(&s.id);
        let img = match mark {
            _ if s.ours() => None,
            Some(svg) => crate::icons::svg(svg.replacen("<svg", "<svg fill=\"#fff\"", 1).as_bytes(), 160),
            None if a == BRANDS[1].2[0] => crate::icons::by_name("steam", 160, None),
            None => crate::icons::by_name(&s.id, 160, None),
        };
        let load = |i: egui::ColorImage| ctx.load_texture("shell", i, egui::TextureOptions::LINEAR);
        let ground = if s.ours() {
            slope(|k| Color32::from_black_alpha((k * 150.0) as u8))
        } else {
            let of = |c: u32, by: u32| (c >> by & 255) as f32;
            let at = |by: u32, k: f32| (of(a, by) + (of(b, by) - of(a, by)) * k).round() as u8;
            slope(|k| Color32::from_rgb(at(16, k), at(8, k), at(0, k)))
        };
        Looks { mark: img.map(load), ground: load(ground) }
    }

    /// The ground in `r`, its corners round.
    fn ground(&self, p: &Painter, r: Rect, round: f32, ours: bool, a: f32) {
        if ours {
            p.rect_filled(r, round, ACCENT.gamma_multiply(a));
        }
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        p.add(egui::epaint::RectShape::filled(r, round, Color32::WHITE.gamma_multiply(a)).with_texture(self.ground.id(), uv));
    }
}

/// A picture that goes from 0 in the upper left to 1 in the lower right.
fn slope(c: impl Fn(f32) -> Color32) -> egui::ColorImage {
    const N: usize = 64;
    let px = (0..N * N).map(|i| c((i % N + i / N) as f32 / (2 * N - 2) as f32)).collect();
    egui::ColorImage::new([N, N], px)
}

/// The cards: how wide, how high, on a screen so big (points) for so many.
fn cards(screen: Vec2, n: usize) -> Vec2 {
    let n = n.max(1) as f32;
    let w = ((screen.x - 60.0 - GAP * (n - 1.0)) / n).min(200.0).min(screen.y * 0.36);
    vec2(w, w * 0.84)
}
const GAP: f32 = 18.0;

fn draw(ui: &mut egui::Ui, v: &mut View) {
    let screen = ui.ctx().content_rect();
    v.hits.clear();
    if !v.begun {
        ui.painter().rect_filled(screen, 0.0, Color32::BLACK);
        return;
    }
    let mut pics = Pics::default();
    if let Back::There { pic: Some(t), late } = &v.back {
        *(if *late { &mut pics.live } else { &mut pics.soft }) = Some((t.id(), t.size_vec2()));
    }
    // The cards go before the field comes.
    let here = (1.0 - v.look.ask * 1.6).max(0.0);
    let under = look::choice(ui, &v.look, &pics);
    let come = |n: f32| v.look.come(n);
    let p = ui.painter().clone();
    let soft = |k: f32| {
        let mut q = p.clone();
        q.multiply_opacity(k * here);
        q
    };

    // What the password is for.
    let k = v.look.ask * (1.0 - v.look.keys * 1.6).max(0.0);
    if let Item::Shell(i) = v.focus
        && let Some(s) = v.shells.get(i)
        && k > 0.0
    {
        let mut q = p.clone();
        q.multiply_opacity(k);
        let g = q.layout_no_wrap(s.name.clone(), FontId::proportional(20.0), FG);
        let y = (under + look::field(screen.height(), 0.0) - 28.0) / 2.0;
        let x = screen.center().x - (g.size().x + 42.0) / 2.0;
        let c = pos2(x + 15.0, y);
        if let Some(l) = v.looks.get(i) {
            l.ground(&q, Rect::from_center_size(c, Vec2::splat(34.0)), 10.0, s.ours(), 1.0);
        }
        emblem(&q, s, v.looks.get(i), c, 20.0);
        look::shaded(&q, pos2(x + 42.0, y), Align2::LEFT_CENTER, &s.name, 20.0, FG);
    }

    // In the middle of what the date leaves, a little higher.
    let size = cards(screen.size(), v.shells.len());
    let total = size.x * v.shells.len() as f32 + GAP * v.shells.len().saturating_sub(1) as f32;
    let room = Rect::from_min_max(pos2(screen.left(), under + 16.0), pos2(screen.right(), screen.bottom() - 150.0));
    let top = (room.center().y - size.y / 2.0).max(room.top());
    let mut x = screen.center().x - total / 2.0;
    for (i, s) in v.shells.iter().enumerate() {
        let k = come(1.5 + i as f32 * 0.6);
        let q = soft(k);
        let lit = v.lit.get(i).copied().unwrap_or(0.0);
        let pressed = v.touch.is_some_and(|t| t.1 == Item::Shell(i));
        let r = Rect::from_min_size(pos2(x, top + (1.0 - k) * 26.0), size);
        v.hits.push((r, Item::Shell(i)));
        x += size.x + GAP;
        let r = r.expand(lit * 4.0 - if pressed { 5.0 } else { 0.0 });
        // A little of the wallpaper shows through, but for the chosen one.
        if let Some(l) = v.looks.get(i) {
            l.ground(&q, r, 22.0, s.ours(), 0.72 + 0.28 * lit);
        }
        q.rect_stroke(r, 22.0, Stroke::new(1.0, Color32::from_white_alpha(46)), StrokeKind::Inside);
        if lit > 0.0 {
            q.rect_stroke(r.expand(2.0), 24.0, Stroke::new(2.5, FOCUS.gamma_multiply(lit)), StrokeKind::Outside);
        }
        let first = v.prefs.default == s.id;
        let px = size.y * 0.36;
        let down = if first { 0.0 } else { size.y * 0.06 };
        let c = pos2(r.center().x, r.top() + down + size.y * 0.34);
        emblem(&q, s, v.looks.get(i), c, px);
        line(&q, pos2(r.center().x, r.top() + down + size.y * 0.67), Align2::CENTER_CENTER, &s.name, (size.x * 0.1).clamp(13.0, 20.0), FG, r.width() - 20.0);
        if first {
            line(&q, pos2(r.center().x, r.top() + size.y * 0.84), Align2::CENTER_CENTER, "по умолчанию", 12.5, DIM, r.width() - 20.0);
        }
        // It asks for the code or the password.
        if !v.prefs.free(&s.id) {
            crate::panel::part_icon(&q, r.right_top() + vec2(-20.0, 20.0), 15.0, DIM, "code");
        }
    }
    let say = top + size.y + 26.0;
    if let Some((t, bad)) = &v.say {
        look::shaded(&soft(1.0), pos2(screen.center().x, say), Align2::CENTER_CENTER, t, 15.0, if *bad { BAD } else { FG });
    }

    // The power, smaller.
    let k = come(3.0);
    let q = soft(k);
    let (bw, bh) = (170.0f32.min(screen.width() / 2.0 - 24.0), 42.0);
    let by = (say + 22.0).max(screen.bottom() - 122.0) + (1.0 - k) * 20.0;
    for (j, (it, label)) in [(Item::Off, "Выключить"), (Item::Reboot, "Перезагрузить")].into_iter().enumerate() {
        let r = Rect::from_min_size(pos2(screen.center().x - bw - 7.0 + j as f32 * (bw + 14.0), by), vec2(bw, bh));
        let lit = v.lit.get(v.shells.len() + j).copied().unwrap_or(0.0);
        look::glass(&q, r, bh / 2.0);
        q.rect_filled(r, bh / 2.0, ACCENT.gamma_multiply(lit));
        let g = q.layout_no_wrap(label.to_owned(), FontId::proportional(15.0), FG);
        let left = r.center().x - (g.size().x + 26.0) / 2.0;
        let c = pos2(left + 8.0, r.center().y);
        if it == Item::Off { crate::panel::part_icon(&q, c, 16.0, FG, "off") } else { again_icon(&q, c, 16.0) }
        q.galley(pos2(left + 26.0, r.center().y - g.size().y / 2.0), g, FG);
        v.hits.push((r, it));
    }

    let typing = v.look.typing;
    let key = |pad: &'static str, real: &'static str| if typing { real } else { pad };
    let row: &[(&str, &str)] = match v.focus {
        Item::Shell(_) => &[(key("A", "Enter"), "запустить"), (key("Y", "Пробел"), "по умолчанию")],
        _ => &[(key("A", "Enter"), "выбрать")],
    };
    look::hints(&soft(come(4.0)), pos2(screen.center().x, screen.bottom() - 36.0), row);

    if let (_, Some((pct, charging))) = v.battery {
        let q = soft(come(2.0));
        let r = look::shaded(&q, screen.right_top() + vec2(-22.0, 26.0), Align2::RIGHT_CENTER, &format!("{pct}%"), 14.0, FG);
        crate::bar::battery_icon(&q, pos2(r.left() - 31.0, 26.0 + screen.top()), 17.0, pct, charging, FG);
    }
}

/// A shell's mark, ours drawn; without one its first letter.
fn emblem(p: &Painter, s: &Shell, looks: Option<&Looks>, c: Pos2, px: f32) {
    match looks.and_then(|l| l.mark.as_ref()) {
        Some(t) => {
            p.image(t.id(), Rect::from_center_size(c, Vec2::splat(px)), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }
        None if s.ours() => crate::bar::pad_icon(p, c, px, FG),
        None => {
            p.circle_filled(c, px / 2.0, Color32::from_white_alpha(26));
            let first = s.name.chars().next().unwrap_or('?').to_uppercase().to_string();
            p.text(c, Align2::CENTER_CENTER, first, FontId::proportional(px * 0.55), FG);
        }
    }
}

/// Round again: most of a ring and its arrow.
fn again_icon(p: &Painter, c: Pos2, s: f32) {
    let pen = Stroke::new((s * 0.11).max(1.5), FG);
    let (r, from, to) = (s * 0.4, -0.35f32, 4.9f32);
    let at = |a: f32| c + Vec2::angled(a) * r;
    p.add(egui::Shape::line((0..=24).map(|i| at(from + (to - from) * i as f32 / 24.0)).collect(), pen));
    let tip = at(from);
    p.add(egui::Shape::line(vec![tip + vec2(-s * 0.3, 0.0), tip, tip + vec2(s * 0.02, -s * 0.3)], pen));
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

impl KeyboardHandler for Window {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        let b = match e.keysym {
            Keysym::Left => Btn::Left,
            Keysym::Right => Btn::Right,
            Keysym::Up => Btn::Up,
            Keysym::Down => Btn::Down,
            Keysym::Return | Keysym::KP_Enter => Btn::A,
            Keysym::space => Btn::Y,
            _ => return,
        };
        if !self.view.asking {
            self.input(b);
            self.dirty = true;
        }
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    #[allow(clippy::too_many_arguments)]
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: Modifiers, _: RawModifiers, _: u32) {}
}

impl PointerHandler for Window {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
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
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seats.get_keyboard(qh, &seat, None).ok();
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
delegate_keyboard!(Window);
delegate_compositor!(Window);
delegate_output!(Window);
delegate_layer!(Window);
delegate_registry!(Window);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_by_their_marks() {
        for id in ["plasma", "gnome-wayland", "cinnamon-wayland", "mate-wayland", "xfce-wayland", "sway", "niri", "cosmic", "pantheon-wayland", "deepin"] {
            let svg = brand(id).0.unwrap_or_else(|| panic!("{id}: no mark"));
            let img = crate::icons::svg(svg.replacen("<svg", "<svg fill=\"#fff\"", 1).as_bytes(), 64).expect(id);
            let on = img.pixels.iter().filter(|c| c.a() > 128 && c.r() > 200).count();
            assert!(on > 200, "{id}: {on} white of 4096");
        }
        assert_eq!(brand("gamescope-session-steam"), brand("gamescope-session"));
        assert_eq!(brand("something"), brand("something"));
    }

    #[test]
    fn the_cards_fit() {
        for (w, h) in [(860.0, 560.0), (1280.0, 720.0), (1920.0, 1080.0), (600.0, 900.0f32)] {
            for n in 1..=6 {
                let c = cards(vec2(w, h), n);
                assert!(c.x * n as f32 + GAP * (n - 1) as f32 <= w - 59.0 && c.x > 60.0, "{n} on {w}: {c:?}");
                // Under the date (a third down), over the power.
                assert!(h * 0.31 + c.y + 48.0 <= h - 122.0 + 30.0, "{n} on {h}: {c:?}");
            }
        }
    }
}
