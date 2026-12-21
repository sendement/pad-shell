//! The window that asks for a password, or for the gamepad code
//! (`code.rs`), over everything. Who asks and what
//! for is told by `polkit.rs`; what is typed shows as shapes
//! (`shapes.rs`) and is handed back, never kept.
//!
//! Typed with the shell's keyboard (the daemon brings it up) or a real
//! one, if there is one: the window holds the keyboard focus meanwhile.
//!
//! Drawn with egui on its own thread and Wayland connection, as the panel.

use crate::sfx::{self, Sound};
use crate::chord::Btn;
use crate::osk::Typed;
use crate::osk::vk::Special;
use crate::settings::{Did, Edit};
use crate::shapes::Shapes;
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
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface, SessionLockSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_session_lock, delegate_touch, registry_handlers,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use zeroize::{Zeroize, Zeroizing};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Password,
    /// Pressed on the pad, read by the root service; `new`: to be set.
    Code { new: bool },
    /// Bluetooth pairing: a PIN typed here (old devices).
    BtPin,
    /// The number (`command`) is the same as on the device?
    BtConfirm,
    /// The number (`command`) to type on the device (a keyboard).
    BtShow,
}

impl Kind {
    /// Typed in the window (the keyboard comes).
    pub fn types(self) -> bool {
        matches!(self, Kind::Password | Kind::BtPin)
    }

    fn bt(self) -> bool {
        matches!(self, Kind::BtPin | Kind::BtConfirm | Kind::BtShow)
    }

    fn code(self) -> bool {
        matches!(self, Kind::Code { .. })
    }
}

#[derive(Debug, Clone)]
pub struct Ask {
    /// For `Cmd::Drop`.
    pub id: String,
    pub kind: Kind,
    pub output: String,
    /// The shell's zoom there.
    pub ui: f32,
    /// What it is for, in polkit's words.
    pub message: String,
    /// The program, and the command it wants run.
    pub who: Option<String>,
    pub command: Option<String>,
    /// Whose password.
    pub user: String,
    pub answer: UnboundedSender<Answer>,
}

pub enum Answer {
    Password(Zeroizing<String>),
    No,
    /// Agreed (a number is the same).
    Yes,
    /// On the screen now (a code's window only).
    Shown,
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Answer::No => "No",
            Answer::Yes => "Yes",
            Answer::Shown => "Shown",
            Answer::Password(_) => "Password",
        })
    }
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Ask(Ask),
    /// It was not right: why, and again.
    Wrong(String),
    /// So many buttons of the code.
    Count(usize),
    /// The code is being checked.
    Checking,
    /// One more thing is wanted (a code); `shown`: no secret. An empty
    /// label: the window's first one.
    More { label: String, shown: bool },
    /// Over, whatever came of it.
    Done,
    /// Over, if it is this one that is asked.
    Drop(String),
    /// The user says no.
    Refuse,
    Input(Btn, bool),
    Typed(Typed),
    Peek,
    /// Lock the screen: the screen as it was (blurred), the shell's zoom;
    /// `cover`: black over it till [`Cmd::Reveal`] (going to sleep: on
    /// waking it may open again unseen).
    Lock { bg: Option<egui::ColorImage>, ui: f32, cover: bool },
    /// The lock shows (out of the black).
    Reveal,
    /// Open it again; `quiet`: unseen (a short sleep), no sound.
    Unlock { quiet: bool },
    /// Said on the lock (why it did not open), or nothing.
    LockSay(Option<String>),
}

#[derive(Debug)]
pub enum Reply {
    /// Shown: the pad is ours; does it want the keyboard?
    Opened { types: bool },
    /// The keyboard is wanted, or no more (a real one is used).
    Keyboard(bool),
    Closed,
    /// The screen is locked now.
    Locked,
    /// The lock was refused, or ended by the compositor.
    LockGone,
    /// Asked to open the lock (A, a tap, a key).
    Unlock,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum W {
    Field,
    Peek,
    No,
    Yes,
}

/// Points.
const WIDE: f32 = 580.0;
/// The least the screen is taken to be high.
const TALL: f32 = 560.0;
const ROUND: f32 = 22.0;
fn pad() -> f32 {
    crate::theme::get().room(22.0)
}
const OPEN: f32 = 0.22;
/// Longer than this PAM would cut it.
const LONGEST: usize = 500;

/// Touch id the mouse plays.
const MOUSE: i32 = i32::MIN;

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);
const CARD: Color32 = Color32::from_rgb(22, 24, 32);
const BOX: Color32 = Color32::from_rgb(38, 42, 54);
const ACCENT: Color32 = Color32::from_rgb(70, 120, 220);
const FOCUS: Color32 = Color32::from_rgb(150, 190, 255);
const BAD: Color32 = Color32::from_rgb(255, 120, 110);

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

struct Shown {
    ask: Ask,
    zoom: f32,
    ui: f32,
    since: Instant,
    closing: Option<Instant>,
    edit: Edit,
    shapes: Shapes,
    /// Handed over, being checked.
    busy: bool,
    say: Option<String>,
    hits: Vec<(Rect, W)>,
    touch: Option<(i32, W)>,
    hover: Option<Pos2>,
    /// On the lock with no keyboard of ours: a real one types.
    by_keys: bool,
}

impl Shown {
    /// Anything in the field.
    fn typed(&self) -> bool {
        self.edit.at > 0 || !self.edit.text.is_empty()
    }

    /// 0 to 1 as it comes, back as it goes.
    fn here(&self) -> f32 {
        match self.closing {
            Some(t) => 1.0 - ease(t.elapsed().as_secs_f32() / (OPEN * 0.7)),
            None => ease(self.since.elapsed().as_secs_f32() / OPEN),
        }
    }

    fn moving(&self) -> bool {
        self.closing.is_some() || self.since.elapsed().as_secs_f32() < OPEN + 0.05 || self.shapes.moving()
    }

    fn clear(&mut self, label: String, secret: bool) {
        self.edit.text.zeroize();
        self.edit = field(label, secret);
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.edit.text.zeroize();
    }
}

/// A Bluetooth number shows in the strip.
fn number(mut e: Edit, ask: &Ask) -> Edit {
    if matches!(ask.kind, Kind::BtConfirm | Kind::BtShow) {
        e.text.push_str(ask.command.as_deref().unwrap_or_default());
    }
    e
}

fn field(label: String, secret: bool) -> Edit {
    // Room for all of it: growing would leave copies behind.
    Edit::new(String::new(), "password", &label, String::with_capacity(LONGEST * 4 + 8), secret)
}

fn label(a: &Ask) -> String {
    match a.kind {
        Kind::Password => format!("Пароль {}", a.user),
        Kind::Code { new: false } => "Код с геймпада".into(),
        Kind::Code { new: true } => "Новый код".into(),
        Kind::BtPin => "PIN-код устройства (часто 0000 или 1234)".into(),
        Kind::BtConfirm => "Число на этом экране".into(),
        Kind::BtShow => "Число для устройства".into(),
    }
}

struct Window {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    mods: Modifiers,
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    reply: UnboundedSender<Reply>,
    layer: Option<LayerSurface>,
    viewport: Option<wp_viewport::WpViewport>,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    scale: f64,
    configured: bool,
    frame_pending: bool,
    dirty: bool,
    shown: Option<Shown>,
    /// Asked while the last one was still on its way out.
    next: Option<Ask>,
    lock: Locking,
    shade: Option<Shade>,
}

/// The session lock (see `lock.rs`), when the screen is locked.
#[derive(Default)]
struct Locking {
    state: Option<SessionLockState>,
    lock: Option<SessionLock>,
    /// The compositor said so.
    locked: bool,
    surfaces: Vec<LockSurf>,
    bg: Option<egui::ColorImage>,
    tex: Option<egui::TextureHandle>,
    ui: f32,
    say: Option<String>,
    /// The keyboard for the password.
    keys: Option<crate::osk::Embedded>,
    touch: Option<(i32, Option<(usize, usize)>)>,
    /// The keyboard's fonts (its symbols, CJK) are in.
    fonts: bool,
    /// Black over the lock (1), coming off since.
    cover: bool,
    revealed: Option<Instant>,
}

/// Black over all, for opening the lock unseen: drawn, then the lock goes,
/// then it fades.
struct Shade {
    layer: LayerSurface,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    /// Drawn black once: the lock may go.
    shown: bool,
    fading: Option<Instant>,
    frame_pending: bool,
    asked: Instant,
}

/// How long the black takes to come off.
const FADE: f32 = 0.5;

struct LockSurf {
    surface: SessionLockSurface,
    viewport: Option<wp_viewport::WpViewport>,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    scale: f64,
    configured: bool,
    frame_pending: bool,
}

pub fn spawn(reply: UnboundedSender<Reply>) -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("auth".into()).spawn(move || {
        if let Err(e) = run(rx, reply, &ok_tx) {
            log::error!("password window: {e:#}");
            let _ = ok_tx.send(Err(e));
        }
        crate::lock::lost();
    })?;
    ok_rx.recv()??;
    Ok(tx)
}

fn run(
    rx: channel::Channel<Cmd>,
    reply: UnboundedSender<Reply>,
    ok: &std::sync::mpsc::Sender<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Window>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let painter = egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok();
    let mut p = Window {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        touch: None,
        pointer: None,
        keyboard: None,
        mods: Modifiers::default(),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        gl,
        painter,
        ctx: crate::osk::fonted(),
        reply,
        layer: None,
        viewport: None,
        frac: None,
        egl_window: None,
        egl_surface: None,
        size: (0, 0),
        scale: 1.0,
        configured: false,
        frame_pending: false,
        dirty: false,
        shown: None,
        next: None,
        lock: Locking { state: Some(SessionLockState::new(&globals, &qh)), ui: 1.0, ..Default::default() },
        shade: None,
    };
    let mut event_loop = EventLoop::<Window>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, p: &mut Window| {
            if let channel::Event::Msg(cmd) = ev {
                p.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        let wait = match &p.shown {
            Some(s) if s.moving() => Some(Duration::from_millis(4)),
            // The caret blinks.
            Some(_) => Some(Duration::from_millis(250)),
            _ if p.shade.is_some() || p.lock.revealed.is_some_and(|t| t.elapsed().as_secs_f32() < FADE + 0.05) => {
                Some(Duration::from_millis(8))
            }
            // The clock goes on.
            None if p.lock.lock.is_some() => Some(Duration::from_millis(1000)),
            None => None,
        };
        event_loop.dispatch(wait, &mut p)?;
        p.dirty |= p.shown.is_some() || p.lock.lock.is_some();
        if p.shown.as_ref().is_some_and(|s| s.closing.is_some() && s.here() <= 0.0) {
            p.gone();
            if let Some(a) = p.next.take() {
                p.open(a, &qh);
            }
        }
        if p.lock.lock.is_some() {
            p.render_lock(&qh);
        } else {
            p.render(&qh);
        }
        p.render_shade(&qh);
        let _ = conn.flush();
    }
}

impl Window {
    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Window>) {
        match cmd {
            Cmd::Lock { bg, ui, cover } => {
                // Locked again before the black came off: the lock stays
                // (if it was still up), the black goes.
                self.shade_down();
                self.lock_now(bg, ui, qh);
                self.lock.cover = cover;
                self.lock.revealed = None;
            }
            Cmd::Reveal => self.reveal(),
            // Black over it: opened under black, which then fades.
            Cmd::Unlock { quiet: true } if self.lock.cover && self.lock.revealed.is_none() && self.lock.lock.is_some() => {
                self.shade_up(qh);
            }
            Cmd::Unlock { quiet } => self.unlock(quiet),
            // Still black (the wake was not told): a button shows it.
            Cmd::Input(_, true) if self.lock.lock.is_some() && self.lock.cover && self.lock.revealed.is_none() => self.reveal(),
            Cmd::LockSay(say) => self.lock.say = say,
            // On the lock: its keyboard, and A asks to open it.
            Cmd::Input(b, true) if self.lock.lock.is_some() && self.shown.is_none() => {
                if matches!(b, Btn::A | Btn::Start | Btn::R2) {
                    self.lock.say = None;
                    let _ = self.reply.send(Reply::Unlock);
                }
            }
            Cmd::Input(b, true)
                if self.lock.keys.is_some()
                    && self.shown.as_ref().is_some_and(|s| s.ask.kind.types())
                    && !matches!(b, Btn::B | Btn::R3) =>
            {
                let typed = self.lock.keys.as_mut().map(|k| k.input(b)).unwrap_or_default();
                for t in typed {
                    self.typed(t);
                }
            }
            // The pad in the hands after all: its keyboard.
            Cmd::Input(b, true)
                if self.lock.lock.is_some() && self.shown.as_ref().is_some_and(|s| s.by_keys) && !matches!(b, Btn::B | Btn::R3 | Btn::R2 | Btn::Start) =>
            {
                self.lock_keys();
            }
            Cmd::Input(b, false) if self.lock.keys.is_some() => {
                if let Some(k) = &mut self.lock.keys {
                    k.release(b);
                }
            }
            // A code does not wait: the password is there instead of it.
            Cmd::Ask(a) if a.kind.code() && (self.next.is_some() || self.shown.as_ref().is_some_and(|s| s.closing.is_none())) => {
                let _ = a.answer.send(Answer::No);
            }
            Cmd::Ask(a) if self.shown.is_some() => self.next = Some(a),
            Cmd::Ask(a) => self.open(a, qh),
            Cmd::Wrong(text) => {
                sfx::play(Sound::Bad);
                if let Some(s) = &mut self.shown {
                    s.busy = false;
                    s.shapes.wrong();
                    s.say = Some(text);
                    let l = label(&s.ask);
                    s.clear(l, true);
                }
            }
            Cmd::Count(n) => {
                sfx::play(Sound::Key);
                if let Some(s) = &mut self.shown {
                    s.busy = false;
                    s.shapes.waits = false;
                    s.say = None;
                    s.shapes.follow(n, n);
                    s.edit.at = n;
                }
            }
            Cmd::Checking => {
                if let Some(s) = &mut self.shown {
                    s.busy = true;
                    s.shapes.waits = true;
                }
            }
            Cmd::More { label: l, shown } => {
                if let Some(s) = &mut self.shown {
                    s.busy = false;
                    s.say = None;
                    let label = if l.is_empty() { label(&s.ask) } else { l };
                    s.shapes = Shapes::default();
                    s.clear(label, !shown);
                }
            }
            Cmd::Done => self.close(),
            Cmd::Drop(id) => {
                if self.next.as_ref().is_some_and(|a| a.id == id) {
                    self.next = None;
                }
                if self.shown.as_ref().is_some_and(|s| s.ask.id == id) {
                    self.close();
                }
            }
            Cmd::Refuse => self.press(W::No),
            // Read by the service, all of them.
            Cmd::Input(..) if self.shown.as_ref().is_some_and(|s| s.ask.kind.code()) => {}
            // A number to agree with, or only to see.
            Cmd::Input(b, true) if self.shown.as_ref().is_some_and(|s| !s.ask.kind.types()) => match b {
                Btn::A | Btn::R2 | Btn::Start => self.press(W::Yes),
                Btn::B => self.press(W::No),
                _ => {}
            },
            Cmd::Input(b, true) => match b {
                Btn::A => self.press(W::Field),
                // Something typed: B takes the last of it away, as on a
                // keyboard; only an empty field is refused by it.
                Btn::B if self.shown.as_ref().is_some_and(Shown::typed) => self.typed(Typed::Key(Special::BackSpace, 0)),
                Btn::B => self.press(W::No),
                Btn::R2 | Btn::Start => self.press(W::Yes),
                Btn::X => self.typed(Typed::Key(Special::BackSpace, 0)),
                _ => {}
            },
            Cmd::Input(_, false) => {}
            Cmd::Typed(t) => self.typed(t),
            Cmd::Peek => self.press(W::Peek),
        }
        self.dirty = true;
    }

    fn open(&mut self, ask: Ask, qh: &QueueHandle<Window>) {
        if self.lock.lock.is_some() {
            return self.open_on_lock(ask);
        }
        let output = self
            .outputs
            .outputs()
            .find(|w| self.outputs.info(w).and_then(|i| i.name.clone()).as_deref() == Some(ask.output.as_str()));
        let surface = self.compositor.create_surface(qh);
        let layer = self
            .layer_shell
            .create_layer_surface(qh, surface.clone(), Layer::Overlay, Some("pad-shell-password"), output.as_ref());
        // All of the screen, bar too: nothing else is to be pressed now.
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        // A real keyboard types here, not into the window under it.
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        self.frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        self.viewport = if self.frac.is_some() {
            self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ()))
        } else {
            None
        };
        layer.commit();
        self.layer = Some(layer);
        self.configured = false;
        self.frame_pending = false;
        sfx::play(Sound::Show);
        self.shown = Some(Shown {
            zoom: ask.ui,
            ui: ask.ui.max(0.1),
            since: Instant::now(),
            closing: None,
            edit: number(field(label(&ask), ask.kind == Kind::Password), &ask),
            shapes: Shapes::default(),
            // Till the service has the pad.
            busy: ask.kind.code(),
            say: None,
            hits: Vec::new(),
            touch: None,
            hover: None,
            by_keys: false,
            ask,
        });
        let types = self.shown.as_ref().is_some_and(|s| s.ask.kind.types());
        let _ = self.reply.send(Reply::Opened { types });
        if let Some(s) = self.shown.as_ref().filter(|s| s.ask.kind.code()) {
            let _ = s.ask.answer.send(Answer::Shown);
        }
    }

    /// The keyboard drawn on the lock, for the password.
    fn lock_keys(&mut self) {
        self.lock.keys = Some(crate::osk::Embedded::new((1.0, 1.0)));
        if !self.lock.fonts {
            crate::osk::fonts(&self.ctx);
            self.lock.fonts = true;
        }
        if let Some(s) = &mut self.shown {
            s.by_keys = false;
        }
        self.dirty = true;
    }

    /// On the lock: drawn on it, the lock's keyboard for a password.
    fn open_on_lock(&mut self, ask: Ask) {
        // Not paired from behind the lock.
        if ask.kind.bt() {
            let _ = ask.answer.send(Answer::No);
            return;
        }
        sfx::play(Sound::Show);
        let ui = self.lock.ui;
        let password = ask.kind == Kind::Password;
        // Not at a real keyboard: a tap on the field or the pad brings it.
        let by_keys = password && crate::devices::at_keys();
        self.lock.keys = None;
        if password && !by_keys {
            self.lock_keys();
        }
        let busy = !password;
        self.shown = Some(Shown {
            zoom: ui,
            ui,
            since: Instant::now(),
            closing: None,
            edit: field(label(&ask), true),
            shapes: Shapes::default(),
            busy,
            say: None,
            hits: Vec::new(),
            touch: None,
            hover: None,
            by_keys,
            ask,
        });
        // The shell's keyboard does not show over the lock: never asked for.
        let _ = self.reply.send(Reply::Opened { types: false });
        if let Some(s) = self.shown.as_ref().filter(|_| !password) {
            let _ = s.ask.answer.send(Answer::Shown);
        }
        self.dirty = true;
    }

    fn lock_now(&mut self, bg: Option<egui::ColorImage>, ui: f32, qh: &QueueHandle<Window>) {
        if self.lock.lock.is_some() {
            let _ = self.reply.send(Reply::Locked);
            return;
        }
        // Whatever was asked is not answered behind the lock.
        if let Some(s) = &self.shown {
            let _ = s.ask.answer.send(Answer::No);
            self.close();
        }
        if let Some(a) = self.next.take() {
            let _ = a.answer.send(Answer::No);
        }
        let Some(lock) = self.lock.state.as_ref().and_then(|st| st.lock(qh).ok()) else {
            log::warn!("lock: no session lock here");
            let _ = self.reply.send(Reply::LockGone);
            return;
        };
        for output in self.outputs.outputs() {
            let surface = self.compositor.create_surface(qh);
            let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
            let viewport = if frac.is_some() { self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ())) } else { None };
            let surface = lock.create_lock_surface(surface, &output, qh);
            self.lock.surfaces.push(LockSurf {
                surface,
                viewport,
                frac,
                egl_window: None,
                egl_surface: None,
                size: (0, 0),
                scale: 1.0,
                configured: false,
                frame_pending: false,
            });
        }
        self.lock.lock = Some(lock);
        self.lock.locked = false;
        self.lock.bg = bg;
        self.lock.tex = None;
        self.lock.ui = ui.max(0.1);
        self.lock.say = None;
        self.dirty = true;
    }

    fn reveal(&mut self) {
        if self.lock.cover && self.lock.revealed.is_none() {
            self.lock.revealed = Some(Instant::now());
            self.dirty = true;
        }
    }

    /// How black the lock is now.
    fn covered(&self) -> f32 {
        if !self.lock.cover {
            return 0.0;
        }
        match self.lock.revealed {
            None => 1.0,
            Some(t) => 1.0 - ease(t.elapsed().as_secs_f32() / FADE),
        }
    }

    fn shade_down(&mut self) {
        if let Some(mut sh) = self.shade.take()
            && let Some(s) = sh.egl_surface.take()
        {
            let _ = self.gl.egl.destroy_surface(self.gl.display, s);
        }
    }

    fn shade_up(&mut self, qh: &QueueHandle<Window>) {
        // One left from before: a new one.
        self.shade_down();
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some("pad-shell-shade"), None);
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // Touches go through it.
        if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
            layer.wl_surface().set_input_region(Some(region.wl_region()));
        }
        layer.commit();
        self.shade = Some(Shade { layer, egl_window: None, egl_surface: None, size: (0, 0), shown: false, fading: None, frame_pending: false, asked: Instant::now() });
    }

    /// The black layer: drawn; once it is, the lock goes; then it fades.
    fn render_shade(&mut self, qh: &QueueHandle<Window>) {
        let Some(sh) = &mut self.shade else { return };
        let Some(surf) = sh.egl_surface else {
            // Never made ready: open anyway, a lock is not to stay for it.
            if sh.asked.elapsed() > Duration::from_millis(600) {
                self.shade = None;
                self.unlock(true);
            }
            return;
        };
        // Never left up: frames may not come (the screen off), so it goes
        // by the clock, not by them.
        if sh.asked.elapsed() > Duration::from_secs(3) {
            self.shade_down();
            if self.lock.lock.is_some() && self.lock.cover {
                self.unlock(true);
            }
            return;
        }
        let a = match sh.fading {
            None => 1.0,
            Some(t) => 1.0 - ease(t.elapsed().as_secs_f32() / FADE),
        };
        if a <= 0.0 {
            if let Some(s) = sh.egl_surface.take() {
                let _ = self.gl.egl.destroy_surface(self.gl.display, s);
            }
            self.shade = None;
            return;
        }
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        let wl = sh.layer.wl_surface().clone();
        egui_glow::painter::clear(&self.gl.gl, [sh.size.0.max(1), sh.size.1.max(1)], [0.0, 0.0, 0.0, a]);
        wl.frame(qh, wl.clone());
        sh.frame_pending = true;
        let _ = self.gl.egl.swap_buffers(self.gl.display, surf);
        if !sh.shown {
            // The black is committed: the lock goes, it shows instead, and
            // fades. (No frames come for it while the lock is up.)
            sh.shown = true;
            sh.frame_pending = false;
            sh.fading = Some(Instant::now());
            self.unlock(true);
        }
    }

    fn unlock(&mut self, quiet: bool) {
        let Some(lock) = self.lock.lock.take() else { return };
        if let Some(s) = self.shown.take() {
            let _ = s.ask.answer.send(Answer::No);
            let _ = self.reply.send(Reply::Closed);
        }
        lock.unlock();
        crate::lock::set_locked(false);
        self.drop_lock_surfaces();
        self.lock.locked = false;
        self.lock.keys = None;
        self.lock.tex = None;
        self.lock.bg = None;
        self.lock.cover = false;
        self.lock.revealed = None;
        if !quiet {
            sfx::play(Sound::Activate);
        }
    }

    fn drop_lock_surfaces(&mut self) {
        for l in self.lock.surfaces.drain(..) {
            if let Some(surf) = l.egl_surface {
                let _ = self.gl.egl.destroy_surface(self.gl.display, surf);
            }
            if let Some(v) = l.viewport {
                v.destroy();
            }
            if let Some(f) = l.frac {
                f.destroy();
            }
        }
    }

    fn render_lock(&mut self, qh: &QueueHandle<Window>) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if self.lock.tex.is_none()
            && let Some(img) = self.lock.bg.take()
        {
            self.lock.tex = Some(self.ctx.load_texture("lock-bg", img, egui::TextureOptions::LINEAR));
        }
        for i in 0..self.lock.surfaces.len() {
            let l = &self.lock.surfaces[i];
            if !l.configured || l.frame_pending {
                self.dirty = true;
                continue;
            }
            let Some(surf) = l.egl_surface else { continue };
            if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
                continue;
            }
            let (w, h) = l.size;
            let scale = l.scale;
            let wl = l.surface.wl_surface().clone();
            // The first screen asks; the others only show the lock.
            let main = i == 0;
            let ui = self.shown.as_ref().filter(|_| main).map_or(self.lock.ui, |s| s.ui);
            let ppp = scale as f32 * ui;
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32 / ui, h as f32 / ui))),
                max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
                ..Default::default()
            };
            raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
            let covered = self.covered();
            let lock = &mut self.lock;
            let shown = &mut self.shown;
            let mut out = self.ctx.run_ui(raw, |eui| {
                let asking = main && shown.is_some();
                crate::lock::draw(eui, lock.tex.as_ref(), lock.ui, asking, lock.say.as_deref());
                if let Some(s) = shown.as_mut().filter(|_| main) {
                    draw(eui, s);
                    if let Some(k) = &mut lock.keys {
                        let screen = eui.ctx().content_rect();
                        k.draw(eui, (screen.width(), screen.height()));
                    }
                }
                if covered > 0.0 {
                    let screen = eui.ctx().content_rect();
                    eui.painter().rect_filled(screen, 0.0, Color32::BLACK.gamma_multiply(covered));
                }
            });
            crate::theme::reshape(&mut out.shapes);
            let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
            crate::theme::recolor(&mut prims);
            let px = [(w as f64 * scale).round() as u32, (h as f64 * scale).round() as u32];
            if let Some(p) = &mut self.painter {
                egui_glow::painter::clear(&self.gl.gl, px, [0.0, 0.0, 0.0, 1.0]);
                p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
            }
            wl.frame(qh, wl.clone());
            self.lock.surfaces[i].frame_pending = true;
            let _ = self.gl.egl.swap_buffers(self.gl.display, surf);
        }
    }

    fn lock_resize(&mut self, i: usize) {
        let Some(l) = self.lock.surfaces.get(i) else { return };
        let (w, h) = l.size;
        if w == 0 || h == 0 {
            return;
        }
        if let Some(win) = &l.egl_window {
            win.resize((w as f64 * l.scale).round() as i32, (h as f64 * l.scale).round() as i32, 0, 0);
        }
        if let Some(vp) = &l.viewport {
            vp.set_destination(w as i32, h as i32);
        }
        self.dirty = true;
    }

    /// Which lock surface this is.
    fn lock_surf(&self, s: &wl_surface::WlSurface) -> Option<usize> {
        self.lock.surfaces.iter().position(|l| l.surface.wl_surface() == s)
    }

    fn close(&mut self) {
        if let Some(s) = &mut self.shown
            && s.closing.is_none()
        {
            s.edit.text.zeroize();
            s.edit.at = 0;
            s.closing = Some(Instant::now());
            sfx::play(Sound::Hide);
            // The pad and the keyboard are free at once.
            let _ = self.reply.send(Reply::Closed);
        }
    }

    fn gone(&mut self) {
        let told = self.shown.take().is_some_and(|s| s.closing.is_some());
        self.lock.keys = None;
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
        self.configured = false;
        self.size = (0, 0);
        if !told {
            let _ = self.reply.send(Reply::Closed);
        }
    }

    fn press(&mut self, w: W) {
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() {
            return;
        }
        match w {
            W::No => {
                let _ = s.ask.answer.send(Answer::No);
                self.close();
            }
            W::Yes if s.ask.kind == Kind::BtConfirm => {
                let _ = s.ask.answer.send(Answer::Yes);
                self.close();
            }
            // Being checked, or pressed on the pad.
            _ if s.busy || !s.ask.kind.types() => {}
            W::Field if self.lock.lock.is_some() => {
                if s.by_keys {
                    self.lock_keys();
                }
            }
            W::Field => {
                let _ = self.reply.send(Reply::Keyboard(true));
            }
            W::Peek => s.edit.peek = s.edit.secret && !s.edit.peek,
            W::Yes if s.edit.text.is_empty() && s.ask.kind == Kind::BtPin => s.say = Some("Сначала введите код".into()),
            W::Yes if s.edit.text.is_empty() => s.say = Some("Сначала введите пароль".into()),
            W::Yes => {
                s.busy = true;
                s.say = None;
                s.edit.peek = false;
                s.shapes.waits = true;
                // The shapes stay while it is checked.
                let text = Zeroizing::new(std::mem::take(&mut s.edit.text));
                let _ = s.ask.answer.send(Answer::Password(text));
            }
        }
        self.dirty = true;
    }

    fn typed(&mut self, t: Typed) {
        let Some(s) = &mut self.shown else { return };
        if s.busy || s.closing.is_some() || !s.ask.kind.types() {
            return;
        }
        if matches!(&t, Typed::Text(t, 0) if s.edit.text.len() + t.len() > LONGEST) {
            return;
        }
        s.say = None;
        match s.edit.typed(t) {
            Did::Typed => s.shapes.follow(s.edit.text.chars().count(), s.edit.at),
            // A password from the clipboard is not for other programs to
            // have put there.
            Did::Paste => {}
            Did::Enter => self.press(W::Yes),
        }
        self.dirty = true;
    }

    fn hit(&self, x: f32, y: f32) -> Option<W> {
        let s = self.shown.as_ref()?;
        let at = pos2(x / s.ui, y / s.ui);
        s.hits.iter().rev().find(|h| h.0.contains(at)).map(|h| h.1)
    }

    fn touch_down(&mut self, id: i32, x: f32, y: f32) {
        if self.lock.lock.is_some() {
            let ui = self.shown.as_ref().map_or(self.lock.ui, |s| s.ui);
            let at = pos2(x / ui, y / ui);
            if self.shown.is_none() {
                // A tap on the lock: open it.
                self.lock.touch = Some((id, None));
                return;
            }
            if let Some(k) = self.lock.keys.as_ref().and_then(|k| k.key_at(at)) {
                self.lock.touch = Some((id, Some(k)));
                if let Some(keys) = &mut self.lock.keys {
                    keys.touching(Some(k));
                }
                self.dirty = true;
                return;
            }
        }
        let on = self.hit(x, y);
        if let Some(s) = &mut self.shown
            && s.touch.is_none()
        {
            s.touch = on.map(|w| (id, w));
            s.hover = Some(pos2(x / s.ui, y / s.ui));
            self.dirty = true;
        }
    }

    fn touch_move(&mut self, id: i32, x: f32, y: f32) {
        let on = self.hit(x, y);
        // Off it: never mind.
        if let Some(s) = &mut self.shown
            && let Some((i, w)) = s.touch
            && i == id
            && on != Some(w)
        {
            s.touch = None;
            self.dirty = true;
        }
    }

    fn touch_up(&mut self, id: i32) {
        if let Some((_, key)) = self.lock.touch.take_if(|t| t.0 == id) {
            match key {
                None if self.shown.is_none() => {
                    self.lock.say = None;
                    let _ = self.reply.send(Reply::Unlock);
                }
                Some(k) => {
                    let typed = self.lock.keys.as_mut().map(|keys| {
                        keys.touching(None);
                        keys.tap(k)
                    });
                    for t in typed.unwrap_or_default() {
                        self.typed(t);
                    }
                    self.dirty = true;
                }
                None => {}
            }
            return;
        }
        if let Some(s) = &mut self.shown
            && let Some((_, w)) = s.touch.take_if(|t| t.0 == id)
        {
            self.press(w);
        }
    }

    /// A real keyboard's.
    fn key(&mut self, e: &KeyEvent) {
        if self.lock.lock.is_some() && self.shown.is_none() {
            if matches!(e.keysym, Keysym::Return | Keysym::KP_Enter | Keysym::space) {
                let _ = self.reply.send(Reply::Unlock);
            }
            return;
        }
        let _ = self.reply.send(Reply::Keyboard(false));
        let t = match e.keysym {
            Keysym::Escape => return self.press(W::No),
            Keysym::Return | Keysym::KP_Enter => Typed::Key(Special::Return, 0),
            Keysym::BackSpace => Typed::Key(Special::BackSpace, 0),
            Keysym::Left => Typed::Key(Special::Left, 0),
            Keysym::Right => Typed::Key(Special::Right, 0),
            Keysym::Home => Typed::Key(Special::Up, 0),
            Keysym::End => Typed::Key(Special::Down, 0),
            _ if self.mods.ctrl || self.mods.alt || self.mods.logo => return,
            _ => match &e.utf8 {
                Some(t) if !t.is_empty() => Typed::Text(t.clone(), 0),
                _ => return,
            },
        };
        self.typed(t);
    }

    fn render(&mut self, qh: &QueueHandle<Window>) {
        if !self.dirty || !self.configured || self.frame_pending {
            return;
        }
        let Some(surf) = self.egl_surface else { return };
        let Some(wl) = self.layer.as_ref().map(|l| l.wl_surface().clone()) else { return };
        let Some(s) = &mut self.shown else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        self.dirty = false;
        let (w, h) = self.size;
        let ppp = self.scale as f32 * s.ui;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32 / s.ui, h as f32 / s.ui))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut out = self.ctx.run_ui(raw, |ui| draw(ui, s));
        crate::theme::reshape(&mut out.shapes);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        let px = [(w as f64 * self.scale).round() as u32, (h as f64 * self.scale).round() as u32];
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0, 0.0, 0.0, 0.0]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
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

/// Text in `width`, at most so many rows.
fn text(p: &Painter, t: &str, font: FontId, c: Color32, width: f32, rows: usize) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(t.to_owned(), egui::TextFormat::simple(font, c));
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows: rows, break_anywhere: false, overflow_character: Some('…') };
    p.layout_job(job)
}

fn draw(ui: &mut egui::Ui, s: &mut Shown) {
    let p = ui.painter().clone();
    let screen = ui.ctx().content_rect();
    let here = s.here();
    let fade = |c: Color32| c.gamma_multiply(here);
    p.rect_filled(screen, 0.0, Color32::from_black_alpha((150.0 * here) as u8));

    let w = WIDE.min(screen.width() - 24.0);
    let inner = w - pad() * 2.0;
    // What is said, then how high it all is.
    let code = s.ask.kind.code();
    let bt = s.ask.kind.bt();
    let number = matches!(s.ask.kind, Kind::BtConfirm | Kind::BtShow);
    let new = s.ask.kind == Kind::Code { new: true };
    let on_lock = s.ask.id == "lock";
    let title = if bt {
        "Сопряжение Bluetooth"
    } else if new {
        "Код с геймпада для sudo"
    } else if on_lock {
        "Экран заблокирован"
    } else {
        "Нужны права администратора"
    };
    let message = text(&p, &s.ask.message, FontId::proportional(15.0), fade(FG), inner, 3);
    let who = s.ask.who.as_ref().map(|n| text(&p, &format!("Просит программа: {n}"), FontId::proportional(13.0), fade(DIM), inner, 1));
    let command = s.ask.command.as_ref().filter(|_| !bt).map(|c| text(&p, c, FontId::monospace(13.0), fade(FG), inner - 24.0, 2));
    let message = (!on_lock).then_some(message);
    let mut h = pad() + 34.0 + 12.0 + message.as_ref().map_or(0.0, |m| m.size().y + 12.0);
    h += who.as_ref().map_or(0.0, |g| g.size().y + 8.0);
    h += command.as_ref().map_or(0.0, |g| g.size().y + 16.0 + 10.0);
    h += 22.0 + 58.0 + 26.0 + if on_lock { 0.0 } else { 46.0 } + pad();
    // High up: the keyboard takes the lower part.
    let top = screen.top() + if code || number { (screen.height() - h) * 0.4 } else { ((screen.height() - h) * 0.12).clamp(8.0, 70.0) } + (1.0 - here) * -26.0;
    let card = Rect::from_min_size(pos2(screen.center().x - w / 2.0, top), vec2(w, h));
    p.rect_filled(card.translate(vec2(0.0, 6.0)).expand(5.0), ROUND + 5.0, fade(Color32::from_black_alpha(90)));
    p.rect_filled(card, ROUND, fade(CARD));
    p.rect_stroke(card, ROUND, Stroke::new(1.0, fade(Color32::from_rgb(58, 64, 82))), StrokeKind::Inside);

    s.hits.clear();
    let x = card.left() + pad();
    let mut y = card.top() + pad();
    lock_icon(&p, pos2(x + 13.0, y + 14.0), 26.0, fade(ACCENT));
    line(&p, pos2(x + 38.0, y + 14.0), Align2::LEFT_CENTER, title, 20.0, fade(FG), inner - 38.0);
    y += 34.0 + 12.0;
    if let Some(message) = message {
        let g = message.size().y;
        p.galley(pos2(x, y), message, FG);
        y += g + 12.0;
    }
    if let Some(g) = who {
        let h = g.size().y;
        p.galley(pos2(x, y), g, DIM);
        y += h + 8.0;
    }
    if let Some(g) = command {
        let r = Rect::from_min_size(pos2(x, y), vec2(inner, g.size().y + 16.0));
        p.rect_filled(r, 10.0, fade(Color32::from_rgb(13, 14, 19)));
        p.galley(r.min + vec2(12.0, 8.0), g, FG);
        y = r.bottom() + 10.0;
    }
    // What went wrong is over the strip: the keyboard may hide what is under.
    let (words, c) = match (&s.say, s.busy) {
        (Some(t), _) => (t.as_str(), BAD),
        (None, true) if code && !s.shapes.waits => ("Секунду…", Color32::from_rgb(140, 175, 245)),
        (None, true) => ("Проверяю…", Color32::from_rgb(140, 175, 245)),
        (None, false) => (s.edit.label.as_str(), Color32::from_rgb(140, 175, 245)),
    };
    line(&p, pos2(x + 2.0, y), Align2::LEFT_TOP, words, 13.0, fade(c), inner);
    y += 22.0;

    // The strip.
    let r = Rect::from_min_size(pos2(x + s.shapes.shake(), y), vec2(inner, 58.0));
    let wrong = s.say.is_some();
    p.rect_filled(r, 14.0, fade(BOX));
    p.rect_stroke(r, 14.0, Stroke::new(2.0, fade(if wrong { BAD } else { ACCENT })), StrokeKind::Inside);
    s.hits.push((r, W::Field));
    let q = Rect::from_min_max(r.min + vec2(16.0, 8.0), r.max - vec2(if s.edit.secret && !code { 62.0 } else { 16.0 }, 8.0));
    let caret = if number {
        // Spaced out, to read off and type.
        let spaced: String = s.edit.text.chars().flat_map(|c| [c, '\u{2009}']).collect();
        line(&p, q.center(), Align2::CENTER_CENTER, spaced.trim_end(), 30.0, fade(FG), q.width());
        f32::NAN
    } else if s.edit.secret && !s.edit.peek {
        // The text has been handed over: the row ends where it ended.
        let mut p = p.clone();
        p.multiply_opacity(here);
        s.shapes.draw(&p, q, s.edit.at)
    } else {
        let font = FontId::proportional(21.0);
        let before: String = s.edit.text.chars().take(s.edit.at).collect();
        let to = p.layout_no_wrap(before, font.clone(), FG).size().x;
        let g = p.layout_no_wrap(s.edit.text.clone(), font, FG);
        let shift = (to - q.width() + 6.0).max(0.0);
        p.with_clip_rect(q).galley(pos2(q.left() - shift, q.center().y - g.size().y / 2.0), g, FG);
        q.left() - shift + to
    };
    if !number && !s.busy && s.closing.is_none() && s.since.elapsed().as_millis() % 1000 < 620 {
        p.rect_filled(Rect::from_center_size(pos2(caret + 1.0, q.center().y), vec2(2.0, 28.0)), 1.0, fade(FOCUS));
    }
    if s.edit.secret && !code {
        let b = Rect::from_center_size(pos2(r.right() - 33.0, r.center().y), vec2(46.0, 46.0));
        eye_icon(&p, b.center(), 24.0, fade(if s.edit.peek { FOCUS } else { DIM }), !s.edit.peek);
        s.hits.push((b, W::Peek));
    }
    y += 58.0;
    let words = match s.ask.kind {
        Kind::Password if s.by_keys => "Enter открыть    Esc назад    Нажать на поле: экранная клавиатура",
        Kind::Password if on_lock => "RT открыть    X стереть    R3 показать    B назад",
        Kind::Password => "A клавиатура    R3 показать    B или X стереть",
        Kind::Code { new: false } => "Menu готово    View стереть    Xbox обычный пароль",
        Kind::Code { new: true } => "Menu готово    View стереть    Xbox отмена",
        Kind::BtPin => "A клавиатура    B или X стереть",
        Kind::BtConfirm => "Совпадает с числом на устройстве?",
        Kind::BtShow => "Окно закроется само, когда устройство подключится",
    };
    line(&p, pos2(x + 2.0, y + 6.0), Align2::LEFT_TOP, words, 12.5, fade(DIM), inner);
    y += 26.0;

    let buttons: &[(&str, &str, W)] = match s.ask.kind {
        // The keyboard's own keys say it.
        Kind::Password if on_lock => &[],
        Kind::Password => &[("B", "Отказать", W::No), ("RT", "Разрешить", W::Yes)],
        Kind::Code { new: false } => &[("Xbox", "Ввести обычный пароль", W::No)],
        Kind::Code { new: true } => &[("Xbox", "Отмена", W::No)],
        Kind::BtPin => &[("B", "Отмена", W::No), ("RT", "Готово", W::Yes)],
        Kind::BtConfirm => &[("B", "Не совпадает", W::No), ("A", "Совпадает", W::Yes)],
        Kind::BtShow => &[("B", "Отмена", W::No)],
    };
    for (i, &(b, words, w)) in buttons.iter().enumerate() {
        // B erases while there is something typed.
        let b = if b == "B" && s.typed() { "" } else { b };
        let one = (inner + 12.0) / buttons.len() as f32 - 12.0;
        let r = Rect::from_min_size(pos2(x + i as f32 * (one + 12.0), y), vec2(one, 46.0));
        let off = w == W::Yes && s.busy;
        let mut fill = if w == W::Yes { ACCENT } else { BOX };
        if off {
            fill = fill.gamma_multiply(0.45);
        }
        p.rect_filled(r, 14.0, fade(fill));
        if s.hover.is_some_and(|h| r.contains(h)) || s.touch.is_some_and(|t| t.1 == w) {
            p.rect_stroke(r, 14.0, Stroke::new(2.0, fade(FOCUS)), StrokeKind::Inside);
        }
        line(&p, r.center(), Align2::CENTER_CENTER, words, 15.0, fade(FG), one - 90.0);
        line(&p, pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER, b, 12.0, fade(FG.gamma_multiply(0.65)), 40.0);
        s.hits.push((r, w));
    }
}

fn line(p: &Painter, at: Pos2, align: Align2, text: &str, size: f32, c: Color32, width: f32) -> Rect {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(FontId::proportional(size), c));
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(10.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let g = p.layout_job(job);
    let r = align.anchor_size(at, g.size());
    p.galley(r.min, g, c);
    r
}

fn lock_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let body = Rect::from_center_size(c + vec2(0.0, s * 0.16), vec2(s * 0.74, s * 0.56));
    p.rect_filled(body, s * 0.13, col);
    let r = s * 0.22;
    let mut pts = vec![pos2(c.x - r, body.top())];
    pts.extend((0..=12).map(|i| c + vec2(0.0, -s * 0.2) + egui::Vec2::angled(-std::f32::consts::PI * (1.0 - i as f32 / 12.0)) * r));
    pts.push(pos2(c.x + r, body.top()));
    p.add(egui::Shape::line(pts, pen(s * 1.1, col)));
}

fn eye_icon(p: &Painter, c: Pos2, s: f32, col: Color32, shut: bool) {
    for k in [1.0, -1.0] {
        let pts = (0..=12).map(|i| {
            let x = i as f32 / 6.0 - 1.0;
            c + vec2(x * s * 0.46, k * s * 0.3 * (1.0 - x * x))
        });
        p.add(egui::Shape::line(pts.collect(), pen(s, col)));
    }
    p.circle_filled(c, s * 0.12, col);
    if shut {
        p.line_segment([c + vec2(-s * 0.36, s * 0.36), c + vec2(s * 0.36, -s * 0.36)], pen(s, col));
    }
}

fn pen(s: f32, c: Color32) -> Stroke {
    Stroke::new((s * 0.09).max(1.2), c)
}

impl KeyboardHandler for Window {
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
        self.key(&e);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(&e);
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

impl CompositorHandler for Window {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        if let Some(i) = self.lock_surf(surface) {
            if self.lock.surfaces[i].viewport.is_none() {
                self.lock.surfaces[i].scale = factor as f64;
                surface.set_buffer_scale(factor);
                self.lock_resize(i);
            }
            return;
        }
        if self.viewport.is_none() {
            self.scale = factor as f64;
            surface.set_buffer_scale(factor);
            self.resize();
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(sh) = self.shade.as_mut().filter(|sh| sh.layer.wl_surface() == surface) {
            sh.frame_pending = false;
            return;
        }
        match self.lock_surf(surface) {
            Some(i) => self.lock.surfaces[i].frame_pending = false,
            None => self.frame_pending = false,
        }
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
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        if self.shown.is_some() {
            self.gone();
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        if let Some(sh) = self.shade.as_mut().filter(|sh| sh.layer == *layer) {
            sh.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
            if sh.egl_window.is_none()
                && let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), sh.size.0 as i32, sh.size.1 as i32)
                && let Ok(surf) = unsafe {
                    self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
                }
            {
                sh.egl_window = Some(win);
                sh.egl_surface = Some(surf);
                // Never waiting on frames: none come while the lock is up.
                let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
                let _ = self.gl.egl.swap_interval(self.gl.display, 0);
            }
            return;
        }
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        self.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if let Some(s) = &mut self.shown {
            s.ui = s.zoom.min(self.size.1 as f32 / TALL).max(0.1);
        }
        if self.egl_window.is_none() {
            let pw = (self.size.0 as f64 * self.scale).round() as i32;
            let ph = (self.size.1 as f64 * self.scale).round() as i32;
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), pw, ph) else { return };
            let surf = unsafe {
                self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
            };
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
            // It slides in from now, not from when it was asked for.
            if let Some(s) = &mut self.shown {
                s.since = Instant::now();
            }
        } else {
            self.resize();
        }
        self.configured = true;
        self.dirty = true;
    }
}

impl SessionLockHandler for Window {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        log::info!("lock: locked");
        self.lock.locked = true;
        crate::lock::set_locked(true);
        let _ = self.reply.send(Reply::Locked);
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        log::warn!("lock: the compositor ended it");
        crate::lock::set_locked(false);
        if let Some(s) = self.shown.take() {
            let _ = s.ask.answer.send(Answer::No);
            let _ = self.reply.send(Reply::Closed);
        }
        self.lock.lock = None;
        self.drop_lock_surfaces();
        self.lock.locked = false;
        self.lock.keys = None;
        let _ = self.reply.send(Reply::LockGone);
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: SessionLockSurface, cfg: SessionLockSurfaceConfigure, _: u32) {
        let Some(i) = self.lock_surf(surface.wl_surface()) else { return };
        let l = &mut self.lock.surfaces[i];
        l.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if l.egl_window.is_none() {
            let pw = (l.size.0 as f64 * l.scale).round() as i32;
            let ph = (l.size.1 as f64 * l.scale).round() as i32;
            let Ok(win) = wayland_egl::WlEglSurface::new(surface.wl_surface().id(), pw, ph) else { return };
            let surf = unsafe {
                self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
            };
            let Ok(surf) = surf else { return };
            l.egl_window = Some(win);
            l.egl_surface = Some(surf);
            let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
            let _ = self.gl.egl.swap_interval(self.gl.display, 0);
            if let Some(vp) = &l.viewport {
                vp.set_destination(l.size.0 as i32, l.size.1 as i32);
            } else {
                surface.wl_surface().set_buffer_scale(l.scale.round() as i32);
            }
            l.configured = true;
            self.dirty = true;
        } else {
            self.lock_resize(i);
        }
    }
}

impl TouchHandler for Window {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        surface: wl_surface::WlSurface,
        id: i32,
        p: (f64, f64),
    ) {
        if self.layer.as_ref().is_some_and(|l| *l.wl_surface() == surface) || self.lock_surf(&surface) == Some(0) {
            self.touch_down(id, p.0 as f32, p.1 as f32);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        self.touch_up(id);
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        self.touch_move(id, p.0 as f32, p.1 as f32);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        if let Some(s) = &mut self.shown {
            s.touch = None;
        }
    }
}

impl PointerHandler for Window {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        const BTN_LEFT: u32 = 0x110;
        for e in events {
            if self.layer.as_ref().is_none_or(|l| *l.wl_surface() != e.surface) && self.lock_surf(&e.surface) != Some(0) {
                continue;
            }
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Press { button: BTN_LEFT, .. } => self.touch_down(MOUSE, x, y),
                PointerEventKind::Motion { .. } => {
                    if let Some(s) = &mut self.shown {
                        s.hover = Some(pos2(x / s.ui, y / s.ui));
                        self.dirty = true;
                    }
                    self.touch_move(MOUSE, x, y);
                }
                PointerEventKind::Leave { .. } => {
                    if let Some(s) = &mut self.shown {
                        s.hover = None;
                        self.dirty = true;
                    }
                }
                PointerEventKind::Release { button: BTN_LEFT, .. } => self.touch_up(MOUSE),
                _ => {}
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

impl ProvidesRegistryState for Window {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Window {
    fn event(
        p: &mut Self,
        frac: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            if let Some(i) = p.lock.surfaces.iter().position(|l| l.frac.as_ref() == Some(frac)) {
                p.lock.surfaces[i].scale = scale as f64 / 120.0;
                p.lock_resize(i);
                return;
            }
            p.scale = scale as f64 / 120.0;
            p.resize();
        }
    }
}

delegate_noop!(Window: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Window: ignore wp_viewporter::WpViewporter);
delegate_noop!(Window: ignore wp_viewport::WpViewport);
delegate_seat!(Window);
delegate_keyboard!(Window);
delegate_touch!(Window);
delegate_pointer!(Window);
delegate_compositor!(Window);
delegate_output!(Window);
delegate_layer!(Window);
delegate_session_lock!(Window);
delegate_registry!(Window);
