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
use crate::lock::look::{self, Pics, Place, View};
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
    /// A new finger for the reader: how far it is.
    Print,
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
    /// A finger will do too, from now on or no more.
    Print(bool),
    /// So much of the new finger is known.
    Stage(usize, usize),
    /// What went wrong; what is typed stays.
    Say(String),
    /// The shell's keyboard is up for the window, or gone.
    Keys(bool),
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
    /// Lock the screen: what it is drawn from, the shell's zoom;
    /// `cover`: black over it till [`Cmd::Reveal`] (going to sleep: on
    /// waking it may open again unseen).
    Lock { scene: Box<crate::lock::Scene>, ui: f32, cover: bool },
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
const LIFT: f32 = 0.3;
/// Longer than this PAM would cut it.
const LONGEST: usize = 500;

/// Touch id the mouse plays.
const MOUSE: i32 = i32::MIN;

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);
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
    /// Where the row of shapes begins on the lock; it glides.
    row: Option<f32>,
    /// On the lock with no keyboard of ours: a real one types.
    by_keys: bool,
    /// A finger will do too (`Cmd::Print`).
    print: bool,
    /// Of a new finger: how much, of how much.
    stage: (usize, usize),
    /// Up out of the shell's keyboard's way, or in the middle; since when.
    up: (bool, Option<Instant>),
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

    /// 0 in the middle, 1 all the way up.
    fn lift(&self) -> f32 {
        let k = self.up.1.map_or(1.0, |t| ease(t.elapsed().as_secs_f32() / LIFT));
        if self.up.0 { k } else { 1.0 - k }
    }

    fn moving(&self) -> bool {
        self.closing.is_some() || self.up.1.is_some_and(|t| t.elapsed().as_secs_f32() < LIFT + 0.05) || self.since.elapsed().as_secs_f32() < OPEN + 0.05 || self.shapes.moving()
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
        Kind::Print => "Прикладывайте палец".into(),
    }
}

struct Window {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    arrow: crate::arrow::Arrow,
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
    /// The first one asks.
    surfaces: Vec<LockSurf>,
    /// The monitor that asks whenever it is there.
    home: String,
    /// Not made into textures yet.
    scene: Option<Box<crate::lock::Scene>>,
    /// None yet, or one for each of `surfaces`.
    backs: Vec<Back>,
    /// The pictures of a monitor that came later, in the making.
    late: Option<(String, std::sync::mpsc::Receiver<LatePics>)>,
    wall: bool,
    sigma: f32,
    /// The windows' pictures, for what lives behind it; when they were last
    /// drawn.
    feed: Option<crate::feed::Feed>,
    fed: Option<Instant>,
    view: View,
    drawn: Option<Instant>,
    /// A button of the player's held.
    tap: Option<(i32, &'static str)>,
    ui: f32,
    say: Option<String>,
    /// The reader waits for a finger.
    print: bool,
    /// The keyboard for the password.
    keys: Option<crate::osk::Embedded>,
    touch: Option<(i32, Option<(usize, usize)>)>,
    /// The keyboard's fonts (its symbols, CJK) are in.
    fonts: bool,
    /// Black over the lock (1), coming off since.
    cover: bool,
    revealed: Option<Instant>,
}

/// The wallpaper and the blurred one.
type LatePics = (egui::ColorImage, egui::ColorImage);

/// What is behind the lock on one monitor.
#[derive(Default)]
struct Back {
    shot: Option<egui::TextureHandle>,
    sharp: Option<egui::TextureHandle>,
    soft: Option<egui::TextureHandle>,
    desk: Option<crate::lock::Desk>,
    /// Its windows in the feed: their key, which it is.
    keys: Vec<(u64, usize)>,
    live: Option<crate::soft::Soft>,
    /// All there at least once.
    ready: bool,
}

impl Back {
    fn pics(&self, wall: bool) -> Pics {
        let of = |t: &Option<egui::TextureHandle>| t.as_ref().map(|t| (t.id(), t.size_vec2()));
        let live = self.live.as_ref().filter(|_| self.ready).map(|l| (l.id, self.desk.as_ref().map_or(vec2(16.0, 10.0), |d| vec2(d.size.0, d.size.1))));
        Pics { shot: of(&self.shot), sharp: of(&self.sharp), soft: of(&self.soft), live, wall }
    }
}

/// The living blur so many times a second.
const LIVE: Duration = Duration::from_millis(32);

/// Over all for opening the lock: black, unseen, or the lock's own picture:
/// drawn, then the lock goes, then it fades.
struct Shade {
    /// The lock's picture, with what was asked on it.
    pic: Option<(Option<Shown>, Option<crate::osk::Embedded>)>,
    quiet: bool,
    scale: f64,
    viewport: Option<wp_viewport::WpViewport>,
    layer: LayerSurface,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    /// Drawn black once: the lock may go.
    shown: bool,
    fading: Option<Instant>,
    last: Instant,
    frame_pending: bool,
    asked: Instant,
}

/// How long the black takes to come off.
const FADE: f32 = 0.5;

struct LockSurf {
    output: String,
    wl_output: wl_output::WlOutput,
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
        arrow: crate::arrow::Arrow::new(&globals, &qh),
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
            _ if p.lock.lock.is_some() => Some(p.lock_wait()),
            Some(s) if s.moving() => Some(Duration::from_millis(4)),
            // The caret blinks.
            Some(_) => Some(Duration::from_millis(250)),
            _ if p.shade.is_some() => Some(Duration::from_millis(4)),
            None => None,
        };
        event_loop.dispatch(wait, &mut p)?;
        p.dirty |= if p.lock.lock.is_some() { p.lock_due() } else { p.shown.is_some() };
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
            Cmd::Lock { scene, ui, cover } => {
                // Locked again before the black came off: the lock stays
                // (if it was still up), the black goes.
                self.shade_down();
                self.lock_now(scene, ui, qh);
                self.lock.cover = cover;
                self.lock.revealed = None;
            }
            Cmd::Reveal => self.reveal(),
            // Black over it: opened under black, which then fades.
            Cmd::Unlock { quiet: true } if self.lock.cover && self.lock.revealed.is_none() && self.lock.lock.is_some() => {
                self.shade_up(qh, true);
            }
            // Its picture stays over the screen, and fades.
            Cmd::Unlock { quiet: false } if self.lock.locked && self.shade.is_none() && (!self.lock.cover || self.lock.revealed.is_some()) => {
                self.shade_up(qh, false);
            }
            Cmd::Unlock { quiet } => self.unlock(quiet),
            // Still black (the wake was not told): a button shows it.
            Cmd::Input(_, true) if self.lock.lock.is_some() && self.lock.cover && self.lock.revealed.is_none() => self.reveal(),
            Cmd::LockSay(say) => self.lock.say = say,
            // On the lock: its keyboard, and A asks to open it.
            Cmd::Input(b, true) if self.lock.lock.is_some() && self.shown.is_none() => {
                match b {
                    Btn::A | Btn::Start | Btn::R2 => {
                        self.lock.say = None;
                        let _ = self.reply.send(Reply::Unlock);
                    }
                    Btn::Y => self.play("play"),
                    Btn::L1 => self.play("prev"),
                    Btn::R1 => self.play("next"),
                    _ => {}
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
            Cmd::Print(on) => {
                if self.lock.lock.is_some() || choice() {
                    self.lock.print = on;
                }
                if let Some(s) = &mut self.shown {
                    s.print = on;
                }
            }
            Cmd::Stage(at, of) => {
                if at > 0 {
                    sfx::play(Sound::Key);
                }
                if let Some(s) = &mut self.shown {
                    s.say = None;
                    s.stage = (at, of);
                }
            }
            Cmd::Keys(on) => {
                if let Some(s) = self.shown.as_mut().filter(|s| s.up.0 != on) {
                    s.up = (on, Some(Instant::now()));
                }
            }
            Cmd::Say(text) => {
                sfx::play(Sound::Bad);
                match &mut self.shown {
                    Some(s) => {
                        s.busy = false;
                        s.shapes.waits = false;
                        s.say = Some(text);
                    }
                    None => self.lock.say = Some(text),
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
            row: None,
            by_keys: false,
            print: self.lock.print,
            stage: (0, 0),
            up: (false, None),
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
            row: None,
            by_keys,
            print: self.lock.print,
            stage: (0, 0),
            up: (false, None),
            ask,
        });
        // The shell's keyboard does not show over the lock: never asked for.
        let _ = self.reply.send(Reply::Opened { types: false });
        if let Some(s) = self.shown.as_ref().filter(|_| !password) {
            let _ = s.ask.answer.send(Answer::Shown);
        }
        self.dirty = true;
    }

    fn lock_now(&mut self, scene: Box<crate::lock::Scene>, ui: f32, qh: &QueueHandle<Window>) {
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
        // The one in use asks: it is the first.
        let mut outputs: Vec<_> =
            self.outputs.outputs().map(|o| (self.outputs.info(&o).and_then(|i| i.name).unwrap_or_default(), o)).collect();
        outputs.sort_by_key(|o| o.0 != scene.output);
        self.lock.home = outputs.first().map(|o| o.0.clone()).unwrap_or_default();
        self.lock.lock = Some(lock);
        for (n, (name, output)) in outputs.into_iter().enumerate() {
            self.lock_on(n, name, output, qh);
        }
        self.lock.locked = false;
        self.lock.drawn = None;
        self.drop_backs();
        self.lock.scene = Some(scene);
        self.lock.view = View::default();
        self.lock.ui = ui.max(0.1);
        self.lock.say = None;
        self.dirty = true;
    }

    /// The lock on this monitor, the `at`th: every one is to have it, those
    /// plugged in later too, else the compositor shows its own there.
    fn lock_on(&mut self, at: usize, name: String, output: wl_output::WlOutput, qh: &QueueHandle<Window>) {
        let Some(lock) = &self.lock.lock else { return };
        let surface = self.compositor.create_surface(qh);
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        let viewport = if frac.is_some() { self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ())) } else { None };
        let surface = lock.create_lock_surface(surface, &output, qh);
        let l = LockSurf {
            output: name,
            wl_output: output,
            surface,
            viewport,
            frac,
            egl_window: None,
            egl_surface: None,
            size: (0, 0),
            scale: 1.0,
            configured: false,
            frame_pending: false,
        };
        self.lock.surfaces.insert(at, l);
    }

    /// A monitor plugged in while it is locked.
    fn lock_more(&mut self, output: wl_output::WlOutput, qh: &QueueHandle<Window>) {
        if self.lock.lock.is_none() || self.lock.surfaces.iter().any(|l| l.wl_output == output) {
            return;
        }
        let name = self.outputs.info(&output).and_then(|i| i.name).unwrap_or_default();
        log::info!("lock: on {name} too");
        // The one that asked is back.
        let at = if name == self.lock.home { 0 } else { self.lock.surfaces.len() };
        self.lock_on(at, name, output, qh);
        if !self.lock.backs.is_empty() || self.lock.surfaces.len() == 1 {
            self.lock.backs.insert(at, Back::default());
        }
        self.dirty = true;
    }

    /// A monitor pulled out: the next one asks, if it was that one.
    fn lock_less(&mut self, output: &wl_output::WlOutput) {
        let Some(i) = self.lock.surfaces.iter().position(|l| l.wl_output == *output) else { return };
        let l = self.lock.surfaces.remove(i);
        log::info!("lock: {} is gone", l.output);
        let bare = self.gl.egl.make_current(self.gl.display, None, None, Some(self.gl.context)).is_ok();
        self.drop_lock_surface(l);
        if i < self.lock.backs.len()
            && let Some(live) = self.lock.backs.remove(i).live
            && let Some(p) = self.painter.as_mut().filter(|_| bare)
        {
            live.free(&self.gl.gl, p);
        }
        self.dirty = true;
    }

    /// Pressed on another monitor: that one asks from now on.
    fn lock_ask_here(&mut self, surface: &wl_surface::WlSurface) {
        let Some(i) = self.lock_surf(surface).filter(|i| *i > 0) else { return };
        self.lock.surfaces.swap(0, i);
        if i < self.lock.backs.len() {
            self.lock.backs.swap(0, i);
        }
        self.lock.home = self.lock.surfaces[0].output.clone();
        self.dirty = true;
    }

    fn reveal(&mut self) {
        if self.lock.cover && self.lock.revealed.is_none() {
            self.lock.revealed = Some(Instant::now());
            self.lock.view.begin();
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
        let Some(mut sh) = self.shade.take() else { return };
        if let Some(s) = sh.egl_surface.take() {
            let _ = self.gl.egl.destroy_surface(self.gl.display, s);
        }
        if let Some(v) = sh.viewport.take() {
            v.destroy();
        }
        if sh.pic.is_some() && self.lock.lock.is_none() {
            self.drop_backs();
        }
    }

    fn shade_up(&mut self, qh: &QueueHandle<Window>, quiet: bool) {
        // One left from before: a new one.
        self.shade_down();
        let surface = self.compositor.create_surface(qh);
        // The lock's picture: as sharp as the lock, where the lock asks.
        let on = self.lock.surfaces.first().filter(|_| !quiet);
        let scale = on.map_or(1.0, |l| l.scale);
        let viewport = on.and(self.viewporter.as_ref()).map(|v| v.get_viewport(&surface, qh, ()));
        let scale = if viewport.is_some() { scale } else { 1.0 };
        let output = on.map(|l| l.wl_output.clone());
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some("pad-shell-shade"), output.as_ref());
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // Touches go through it.
        if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
            layer.wl_surface().set_input_region(Some(region.wl_region()));
        }
        layer.commit();
        let pic = (!quiet).then_some((None, None));
        self.shade = Some(Shade { pic, quiet, scale, viewport, layer, egl_window: None, egl_surface: None, size: (0, 0), shown: false, fading: None, last: Instant::now(), frame_pending: false, asked: Instant::now() });
    }

    /// The black layer: drawn; once it is, the lock goes; then it fades.
    fn render_shade(&mut self, qh: &QueueHandle<Window>) {
        let Some(sh) = &mut self.shade else { return };
        let quiet = sh.quiet;
        let Some(surf) = sh.egl_surface else {
            // Never made ready: open anyway, a lock is not to stay for it.
            if sh.asked.elapsed() > Duration::from_millis(600) {
                self.unlock(quiet);
                self.shade_down();
            }
            return;
        };
        // Never left up: frames may not come (the screen off), so it goes
        // by the clock, not by them.
        if sh.asked.elapsed() > Duration::from_secs(3) {
            if self.lock.lock.is_some() {
                self.unlock(quiet);
            }
            self.shade_down();
            return;
        }
        let a = match sh.fading {
            None => 1.0,
            Some(t) => 1.0 - ease(t.elapsed().as_secs_f32() / FADE),
        };
        if a <= 0.0 {
            self.shade_down();
            return;
        }
        // Each frame once, but never waiting long for its word.
        if sh.frame_pending && sh.fading.is_some_and(|t| t.elapsed() > Duration::from_millis(60)) && sh.last.elapsed() < Duration::from_millis(30) {
            return;
        }
        sh.last = Instant::now();
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        let wl = sh.layer.wl_surface().clone();
        let gone = sh.fading.map_or(0.0, |t| (t.elapsed().as_secs_f32() / FADE).min(1.0));
        if let Some((shown, keys)) = &mut sh.pic {
            if !sh.shown {
                (*shown, *keys) = (self.shown.take(), self.lock.keys.take());
                if let Some(s) = shown {
                    let _ = s.ask.answer.send(Answer::No);
                    let _ = self.reply.send(Reply::Closed);
                    s.closing.get_or_insert_with(Instant::now);
                }
            }
            let (ui, scale, size) = (self.lock.ui, sh.scale, sh.size);
            let lock = &mut self.lock;
            let pics = lock.backs.first().map(|b| b.pics(lock.wall)).unwrap_or_default();
            lock.view.step(&self.ctx, false, false, pics.live.is_some());
            if let Some(p) = &mut self.painter {
                paint(&self.ctx, p, &self.gl, size, scale, ui, 0.0, |eui| on_lock(eui, &mut lock.view, &pics, ui, true, shown.as_mut(), keys.as_mut(), None, gone));
            }
        } else {
            egui_glow::painter::clear(&self.gl.gl, [sh.size.0.max(1), sh.size.1.max(1)], [0.0, 0.0, 0.0, a]);
        }
        wl.frame(qh, wl.clone());
        sh.frame_pending = true;
        self.gl.swap(surf, None);
        if !sh.shown {
            // The black is committed: the lock goes, it shows instead, and
            // fades. (No frames come for it while the lock is up.)
            sh.shown = true;
            sh.frame_pending = false;
            sh.fading = Some(Instant::now());
            self.unlock(quiet);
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
        if self.shade.as_ref().is_none_or(|s| s.pic.is_none()) {
            self.drop_backs();
        }
        crate::media::watch(false);
        self.lock.cover = false;
        self.lock.revealed = None;
        if !quiet {
            sfx::play(Sound::Activate);
        }
    }

    fn drop_lock_surfaces(&mut self) {
        for l in std::mem::take(&mut self.lock.surfaces) {
            self.drop_lock_surface(l);
        }
    }

    fn drop_lock_surface(&mut self, l: LockSurf) {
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

    /// The player on the lock: play or pause, the next, the one before.
    fn play(&mut self, what: &'static str) {
        if let Some(bus) = self.lock.view.plays() {
            crate::media::act(bus, what);
            self.lock.view.look();
        }
    }

    /// Something on the lock is on its way somewhere.
    fn lock_moves(&self) -> bool {
        self.lock.view.moving()
            || self.shown.as_ref().is_some_and(Shown::moving)
            || self.lock.revealed.is_some_and(|t| t.elapsed().as_secs_f32() < FADE + 0.05)
    }

    /// Till the next frame of a lock at rest: the caret, the clock, what
    /// lives behind it.
    fn lock_rests(&self) -> Duration {
        if self.lock.feed.is_some() {
            LIVE
        } else if self.shown.is_some() {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(1)
        }
    }

    fn lock_due(&self) -> bool {
        self.lock_moves() || self.lock.drawn.is_none_or(|t| t.elapsed() >= self.lock_rests())
    }

    fn lock_wait(&self) -> Duration {
        if self.shade.is_some() {
            return Duration::from_millis(4);
        }
        // The screen may be off: its frames wake us when they come.
        if self.lock.surfaces.iter().all(|l| l.frame_pending || !l.configured) {
            return Duration::from_millis(250);
        }
        if self.lock_moves() {
            return Duration::from_millis(4);
        }
        self.lock.drawn.map_or(Duration::ZERO, |t| self.lock_rests().saturating_sub(t.elapsed())) + Duration::from_millis(1)
    }

    fn drop_backs(&mut self) {
        if self.lock.backs.is_empty() && self.lock.feed.is_none() {
            return;
        }
        let backs = std::mem::take(&mut self.lock.backs);
        let feed = self.lock.feed.take();
        if self.gl.egl.make_current(self.gl.display, None, None, Some(self.gl.context)).is_err() {
            return;
        }
        let Some(p) = &mut self.painter else { return };
        if let Some(mut f) = feed {
            f.clear(&self.gl, p);
        }
        for b in backs {
            if let Some(l) = b.live {
                l.free(&self.gl.gl, p);
            }
        }
        // Their textures go now, not with the next window.
        let mut out = self.ctx.run_ui(egui::RawInput::default(), |_| {});
        for (id, all) in out.textures_delta.set.drain() {
            all.iter().for_each(|d| p.set_texture(id, d));
        }
        for id in out.textures_delta.free.drain() {
            p.free_texture(id);
        }
    }

    /// The scene as textures. Locked before the wallpaper was there (after
    /// a fall): made when it is.
    fn unpack(&mut self) {
        let late = self.lock.scene.is_none() && self.lock.backs.is_empty() && self.lock.drawn.is_none_or(|t| t.elapsed() > Duration::from_millis(500));
        if late && !crate::wall::backdrops().is_empty() {
            self.lock.scene = Some(Box::new(crate::lock::scene(String::new(), true, Vec::new())));
        }
        let Some(mut sc) = self.lock.scene.take() else { return };
        (self.lock.wall, self.lock.sigma) = (sc.wall, sc.sigma);
        let load = |i: egui::ColorImage| self.ctx.load_texture("lock", i, egui::TextureOptions::LINEAR);
        let take = |v: &mut Vec<(String, egui::ColorImage)>, name: &str| v.iter().position(|p| p.0 == name).map(|i| v.swap_remove(i).1);
        let mut backs = Vec::new();
        for l in &self.lock.surfaces {
            let shot = if l.output == sc.output { sc.shot.take() } else { None };
            backs.push(Back {
                shot: shot.map(load),
                sharp: take(&mut sc.sharp, &l.output).map(load),
                soft: take(&mut sc.soft, &l.output).map(load),
                desk: sc.live.iter().find(|d| d.output == l.output).cloned(),
                keys: Vec::new(),
                live: None,
                ready: false,
            });
        }
        if backs.iter().all(|b| b.sharp.is_none() && b.soft.is_none()) {
            return;
        }
        if !sc.live.is_empty() {
            self.lock.feed = crate::feed::Feed::connect(&self.gl).map_err(|e| log::warn!("lock: not live: {e:#}")).ok();
        }
        if let Some(feed) = &mut self.lock.feed {
            for b in &mut backs {
                let wins = b.desk.iter().flat_map(|d| &d.windows).enumerate();
                b.keys = wins.filter_map(|(n, w)| Some((feed.add(&w.stable_id, true)?, n))).collect();
            }
        }
        self.lock.backs = backs;
    }

    /// The wallpaper of monitors that came later: once it is drawn there.
    fn unpack_late(&mut self) {
        if let Some((name, rx)) = &self.lock.late {
            match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Ok((sharp, soft)) => {
                    let at = self.lock.surfaces.iter().position(|l| l.output == *name);
                    if let Some(b) = at.and_then(|i| self.lock.backs.get_mut(i)) {
                        let load = |i| Some(self.ctx.load_texture("lock", i, egui::TextureOptions::LINEAR));
                        (b.sharp, b.soft) = (load(sharp), load(soft));
                    }
                }
                Err(_) => {}
            }
            self.lock.late = None;
        }
        let bare = self.lock.surfaces.iter().zip(&self.lock.backs).filter(|(_, b)| b.soft.is_none() && b.sharp.is_none());
        let Some((name, pic)) = bare.into_iter().find_map(|(l, _)| Some((l.output.clone(), crate::wall::backdrop(&l.output)?))) else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        let sigma = self.lock.sigma;
        std::thread::spawn(move || {
            let _ = tx.send(crate::lock::pictures(&pic, sigma));
        });
        self.lock.late = Some((name, rx));
    }

    /// What lives behind the lock, as it is now. The GL context is current.
    fn live(&mut self) {
        let lock = &mut self.lock;
        let (Some(feed), Some(painter)) = (&mut lock.feed, &mut self.painter) else { return };
        if lock.fed.is_some_and(|t| t.elapsed() < LIVE - Duration::from_millis(4)) {
            return;
        }
        lock.fed = Some(Instant::now());
        let mut going = feed.poll(&self.gl, painter, true, |_| Some(Duration::from_millis(25)));
        for b in &mut lock.backs {
            let (Some(d), Ok(())) = (&b.desk, &going) else { continue };
            // The wallpaper is a texture once it was drawn with, or here.
            let Some((wall, size)) = b.sharp.as_ref().and_then(|t| Some((painter.texture(t.id())?, t.size()))) else { continue };
            if b.live.is_none() {
                match crate::soft::Soft::new(&self.gl.gl, painter, (size[0] as u32, size[1] as u32), lock.sigma) {
                    Ok(l) => b.live = Some(l),
                    Err(e) => {
                        going = Err(e);
                        continue;
                    }
                }
            }
            let mut parts = vec![(wall, (size[0] as i32, size[1] as i32), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)))];
            for (key, n) in &b.keys {
                let w = &d.windows[*n];
                let Some((id, px, true)) = feed.picture(*key) else { continue };
                let Some(tex) = painter.texture(id) else { continue };
                let at = Rect::from_min_size(pos2(w.at.0 / d.size.0, w.at.1 / d.size.1), vec2(w.size.0 / d.size.0, w.size.1 / d.size.1));
                parts.push((tex, (px.x as i32, px.y as i32), at));
            }
            if let Some(l) = &b.live {
                l.draw(&self.gl.gl, &parts);
            }
            b.ready |= b.keys.iter().all(|k| feed.settled(k.0));
        }
        if let Err(e) = going {
            log::warn!("lock: not live from now on: {e:#}");
            feed.clear(&self.gl, painter);
            lock.feed = None;
            lock.backs.iter_mut().for_each(|b| b.ready = false);
        }
    }

    fn render_lock(&mut self, qh: &QueueHandle<Window>) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.unpack();
        self.unpack_late();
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
            let (size, scale) = (l.size, l.scale);
            let wl = l.surface.wl_surface().clone();
            // The first screen asks; the others only show the lock.
            let main = i == 0;
            if main {
                if self.lock.drawn.is_none() {
                    // It comes from its first frame on, not from the asking.
                    self.lock.view.begin();
                }
                let asking = self.shown.as_ref().is_some_and(|s| s.closing.is_none());
                let live = self.lock.backs.iter().any(|b| b.ready);
                self.lock.view.print = self.lock.print;
                self.lock.view.step(&self.ctx, asking, asking && self.lock.keys.is_some(), live);
                self.lock.drawn = Some(Instant::now());
            }
            self.live();
            let covered = self.covered();
            let lock = &mut self.lock;
            let ui = lock.ui;
            let pics = lock.backs.get(i).map(|b| b.pics(lock.wall)).unwrap_or_default();
            let shown = self.shown.as_mut().filter(|_| main);
            let keys = lock.keys.as_mut().filter(|_| main);
            let Some(p) = &mut self.painter else { continue };
            paint(&self.ctx, p, &self.gl, size, scale, ui, 1.0, |eui| {
                on_lock(eui, &mut lock.view, &pics, ui, main, shown, keys, lock.say.as_deref(), 0.0);
                if covered > 0.0 {
                    let screen = eui.ctx().content_rect();
                    eui.painter().rect_filled(screen, 0.0, Color32::BLACK.gamma_multiply(covered));
                }
            });
            wl.frame(qh, wl.clone());
            self.lock.surfaces[i].frame_pending = true;
            self.gl.swap(surf, None);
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
            if let Some(h) = self.lock.view.hits.iter().find(|h| h.0.contains(at)) {
                self.lock.tap = Some((id, h.1));
                return;
            }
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
        if let Some((_, what)) = self.lock.tap.take_if(|t| t.0 == id) {
            self.play(what);
            return;
        }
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
        let mut out = self.ctx.run_ui(raw, |ui| {
            if choice() {
                let r = ui.ctx().content_rect();
                let at = pos2(r.center().x, r.top() + look::field(r.height(), s.lift()));
                return lock_field(ui, s, Place { at, k: 1.0 });
            }
            draw(ui, s)
        });
        crate::theme::reshape(&mut out.shapes);
        crate::emoji::dress(&self.ctx, &mut out);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        let px = [(w as f64 * self.scale).round() as u32, (h as f64 * self.scale).round() as u32];
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0, 0.0, 0.0, 0.0]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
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

/// A fingerprint: ridges round one another, open here and there.
pub fn print_icon(p: &Painter, c: Pos2, size: f32, col: Color32) {
    let s = size / 2.0;
    let w = (size * 0.068).max(1.2);
    // How far out, and the parts of it that are there (degrees, clockwise
    // from the right; the top is at 270).
    const RIDGES: [(f32, &[(f32, f32)]); 4] = [
        (0.95, &[(205.0, 318.0), (338.0, 395.0)]),
        (0.70, &[(150.0, 262.0), (284.0, 420.0)]),
        (0.45, &[(110.0, 330.0), (352.0, 440.0)]),
        (0.20, &[(180.0, 450.0)]),
    ];
    for (r, parts) in RIDGES {
        for &(from, to) in parts {
            let n = ((to - from) / 9.0).ceil() as usize;
            let pts = (0..=n).map(|i| {
                let a = (from + (to - from) * i as f32 / n as f32).to_radians();
                c + vec2(a.cos() * r * s * 0.80, a.sin() * r * s)
            });
            p.add(egui::Shape::line(pts.collect(), Stroke::new(w, col)));
        }
    }
}

/// Text in `width`, at most so many rows.
fn text(p: &Painter, t: &str, font: FontId, c: Color32, width: f32, rows: usize) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(t.to_owned(), egui::TextFormat::simple(font, c));
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows: rows, break_anywhere: false, overflow_character: Some('…') };
    p.layout_job(job)
}

/// One frame of a surface so big (logical px), `ui` of them to a point.
#[allow(clippy::too_many_arguments)]
fn paint(ctx: &egui::Context, painter: &mut egui_glow::Painter, gl: &Gl, (w, h): (u32, u32), scale: f64, ui: f32, clear: f32, draw: impl FnOnce(&mut egui::Ui)) {
    let ppp = scale as f32 * ui;
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32 / ui, h as f32 / ui))),
        max_texture_side: Some(painter.max_texture_side()),
        ..Default::default()
    };
    raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
    let mut draw = Some(draw);
    let mut out = ctx.run_ui(raw, |ui| {
        if let Some(d) = draw.take() {
            d(ui);
        }
    });
    crate::theme::reshape(&mut out.shapes);
    crate::emoji::dress(&ctx, &mut out);
    let mut prims = ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
    crate::theme::recolor(&mut prims);
    let px = [(w as f64 * scale).round() as u32, (h as f64 * scale).round() as u32];
    egui_glow::painter::clear(&gl.gl, px, [0.0, 0.0, 0.0, clear]);
    painter.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
}

/// In the choice of a shell (src/select_ui.rs) what is asked is the lock's
/// bare field, over that screen: set once, as it starts.
static CHOICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn on_choice() {
    CHOICE.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn choice() -> bool {
    CHOICE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The lock with what is asked on it.
#[allow(clippy::too_many_arguments)]
fn on_lock(
    ui: &mut egui::Ui,
    v: &mut View,
    pics: &Pics,
    zoom: f32,
    main: bool,
    shown: Option<&mut Shown>,
    keys: Option<&mut crate::osk::Embedded>,
    say: Option<&str>,
    gone: f32,
) {
    let screen = ui.ctx().content_rect();
    let mut keys = keys;
    let top = keys.as_mut().map_or(screen.height(), |k| k.top((screen.width(), screen.height())));
    let place = look::draw(ui, v, pics, zoom, main, top, say, gone);
    let Some(s) = shown else { return };
    if s.ask.id == "lock" { lock_field(ui, s, place) } else { draw(ui, s) }
    if let Some(k) = keys {
        // Up from under the edge.
        let layer = ui.layer_id();
        let from = ui.ctx().graphics_mut(|g| g.entry(layer).next_idx());
        k.draw(ui, (screen.width(), screen.height()));
        let down = (1.0 - v.keys) * (screen.height() - top + 20.0);
        if down > 0.1 {
            ui.ctx().graphics_mut(|g| {
                let l = g.entry(layer);
                let to = l.next_idx();
                l.transform_range(from, to, egui::emath::TSTransform::from_translation(vec2(0.0, down)));
            });
        }
    }
}

/// The password's field on the lock: see-through, in the middle.
fn lock_field(ui: &mut egui::Ui, s: &mut Shown, place: Place) {
    s.hits.clear();
    let k = place.k.min(s.here());
    if k <= 0.0 {
        return;
    }
    let mut p = ui.painter().clone();
    p.multiply_opacity(k);
    let screen = ui.ctx().content_rect();
    let code = s.ask.kind.code();
    const H: f32 = 56.0;
    // It opens out from its middle.
    let w = 380.0f32.min(screen.width() - 40.0) * (0.45 + 0.55 * place.k);
    let r = Rect::from_center_size(place.at + vec2(s.shapes.shake(), 0.0), vec2(w, H));
    look::glass(&p, r, H / 2.0);
    if s.say.is_some() {
        p.rect_stroke(r, H / 2.0, Stroke::new(1.5, BAD), StrokeKind::Inside);
    }
    s.hits.push((r, W::Field));
    lock_icon(&p, pos2(r.left() + 29.0, r.center().y), 19.0, FG);
    let eye = s.edit.secret && !code;
    let q = Rect::from_min_max(r.min + vec2(52.0, 9.0), r.max - vec2(52.0, 9.0));
    let caret = if s.edit.secret && !s.edit.peek {
        // The row grows from the middle.
        let wide = s.shapes.width(q.height()).min(q.width());
        let from = q.center().x - wide / 2.0;
        let x = s.row.map_or(from, |x| x + (from - x) * 0.25);
        s.row = Some(if (x - from).abs() < 0.3 { from } else { x });
        s.shapes.draw(&p, Rect::from_min_max(pos2(x, q.top()), q.max), s.edit.at)
    } else {
        let font = FontId::proportional(20.0);
        let before: String = s.edit.text.chars().take(s.edit.at).collect();
        let to = p.layout_no_wrap(before, font.clone(), FG).size().x;
        let g = p.layout_no_wrap(s.edit.text.clone(), font, FG);
        let from = q.center().x - g.size().x.min(q.width()) / 2.0;
        let shift = (to - q.width() + 6.0).max(0.0);
        p.with_clip_rect(q).galley(pos2(from - shift, q.center().y - g.size().y / 2.0), g, FG);
        from - shift + to
    };
    let empty = !s.typed() && !s.shapes.moving();
    if empty {
        let words = match (code, s.print) {
            (true, true) => "Код или палец",
            (true, false) => "Код с геймпада",
            (false, true) => "Пароль или палец",
            (false, false) => "Пароль",
        };
        line(&p, q.center(), Align2::CENTER_CENTER, words, 16.0, FG.gamma_multiply(0.6), q.width());
    } else if !s.busy && s.closing.is_none() && s.since.elapsed().as_millis() % 1000 < 620 {
        p.rect_filled(Rect::from_center_size(pos2(caret + 1.0, q.center().y), vec2(2.0, 24.0)), 1.0, FG);
    }
    if eye {
        let b = Rect::from_center_size(pos2(r.right() - 30.0, r.center().y), vec2(46.0, 46.0));
        eye_icon(&p, b.center(), 21.0, if s.edit.peek { FG } else { FG.gamma_multiply(0.6) }, !s.edit.peek);
        s.hits.push((b, W::Peek));
    }

    // Under it: what went wrong or is wanted, then the keys.
    let at = |y: f32| pos2(place.at.x, r.bottom() + y);
    let usual = label(&s.ask);
    let (words, c) = match (&s.say, s.busy) {
        (Some(t), _) => (t.as_str(), BAD),
        (None, true) if code && !s.shapes.waits => ("Секунду…", FG),
        (None, true) => ("Проверяю…", FG),
        // Something else than the password (a second step).
        (None, false) if s.edit.label != usual => (s.edit.label.as_str(), FG),
        (None, false) => ("", FG),
    };
    let keys = match s.ask.kind {
        Kind::Password if s.by_keys => "Enter открыть    Esc назад",
        Kind::Password => "RT открыть    X стереть    R3 показать    B назад",
        _ => "Menu готово    View стереть    Xbox обычный пароль",
    };
    let (words, c, size) = if words.is_empty() { (keys, DIM, 12.5) } else { (words, c, 14.5) };
    look::shaded(&p, at(22.0), Align2::CENTER_CENTER, words, size, c);
    // By a finger or the mouse: the password, or the shell's keyboard.
    let more = match s.ask.kind {
        Kind::Code { .. } => Some(("Ввести обычный пароль", W::No)),
        Kind::Password if s.by_keys => Some(("Экранная клавиатура", W::Field)),
        _ => None,
    };
    if let Some((words, w)) = more {
        let g = p.layout_no_wrap(words.to_owned(), FontId::proportional(13.0), FG);
        let b = Rect::from_center_size(at(60.0), g.size() + vec2(30.0, 16.0));
        look::glass(&p, b, b.height() / 2.0);
        if s.hover.is_some_and(|h| b.contains(h)) {
            p.rect_stroke(b, b.height() / 2.0, Stroke::new(1.5, FG.gamma_multiply(0.6)), StrokeKind::Inside);
        }
        p.galley(b.center() - g.size() / 2.0, g, FG);
        s.hits.push((b, w));
    }
}

fn draw(ui: &mut egui::Ui, s: &mut Shown) {
    let p = ui.painter().clone();
    let screen = ui.ctx().content_rect();
    let here = s.here();
    let fade = |c: Color32| c.gamma_multiply(here);
    // See-through and blurred as the control panel is (theme::apply_hypr tells
    // the card from the dim by this alpha).
    let t = crate::theme::get();
    let (back, field) = (t.panel(), crate::panel::boxed());
    p.rect_filled(screen, 0.0, Color32::from_black_alpha((crate::panel::BACKDROP_MOST as f32 * here) as u8));

    let w = WIDE.min(screen.width() - 24.0);
    let inner = w - pad() * 2.0;
    // What is said, then how high it all is.
    let code = s.ask.kind.code();
    let bt = s.ask.kind.bt();
    let number = matches!(s.ask.kind, Kind::BtConfirm | Kind::BtShow | Kind::Print);
    let new = s.ask.kind == Kind::Code { new: true };
    let title = if s.ask.kind == Kind::Print {
        "Новый отпечаток"
    } else if bt {
        "Сопряжение Bluetooth"
    } else if new {
        "Код с геймпада для sudo"
    } else {
        "Нужны права администратора"
    };
    let message = text(&p, &s.ask.message, FontId::proportional(15.0), fade(FG), inner, 3);
    let who = s.ask.who.as_ref().map(|n| text(&p, &format!("Просит программа: {n}"), FontId::proportional(13.0), fade(DIM), inner, 1));
    let command = s.ask.command.as_ref().filter(|_| !bt).map(|c| text(&p, c, FontId::monospace(13.0), fade(FG), inner - 24.0, 2));
    let mut h = pad() + 34.0 + 12.0 + message.size().y + 12.0;
    h += who.as_ref().map_or(0.0, |g| g.size().y + 8.0);
    h += command.as_ref().map_or(0.0, |g| g.size().y + 16.0 + 10.0);
    h += 22.0 + 58.0 + 26.0 + 46.0 + pad();
    // In the middle; higher up while the keyboard has the lower part.
    let (mid, high) = (((screen.height() - h) * 0.5).max(8.0), ((screen.height() - h) * 0.12).clamp(8.0, 70.0));
    let top = screen.top() + mid + (high - mid) * s.lift() + (1.0 - here) * -26.0;
    let card = Rect::from_min_size(pos2(screen.center().x - w / 2.0, top), vec2(w, h));
    p.rect_filled(card, ROUND, fade(back));
    p.rect_stroke(card, ROUND, Stroke::new(1.0, fade(Color32::from_rgba_unmultiplied(120, 130, 160, 90))), StrokeKind::Inside);

    s.hits.clear();
    let x = card.left() + pad();
    let mut y = card.top() + pad();
    if s.ask.kind == Kind::Print {
        print_icon(&p, pos2(x + 13.0, y + 14.0), 28.0, fade(ACCENT));
    } else {
        lock_icon(&p, pos2(x + 13.0, y + 14.0), 26.0, fade(ACCENT));
    }
    line(&p, pos2(x + 38.0, y + 14.0), Align2::LEFT_CENTER, title, 20.0, fade(FG), inner - 38.0);
    y += 34.0 + 12.0;
    let g = message.size().y;
    p.galley(pos2(x, y), message, FG);
    y += g + 12.0;
    if let Some(g) = who {
        let h = g.size().y;
        p.galley(pos2(x, y), g, DIM);
        y += h + 8.0;
    }
    if let Some(g) = command {
        let r = Rect::from_min_size(pos2(x, y), vec2(inner, g.size().y + 16.0));
        p.rect_filled(r, 10.0, fade(Color32::from_black_alpha(110)));
        p.galley(r.min + vec2(12.0, 8.0), g, FG);
        y = r.bottom() + 10.0;
    }
    // What went wrong is over the strip: the keyboard may hide what is under.
    let (words, c) = match (&s.say, s.busy) {
        (Some(t), _) => (t.as_str(), BAD),
        (None, true) if code && !s.shapes.waits => ("Секунду…", Color32::from_rgb(140, 175, 245)),
        (None, true) => ("Проверяю…", Color32::from_rgb(140, 175, 245)),
        (None, false) if code && !new && s.print => ("Код с геймпада или палец на сканере", Color32::from_rgb(140, 175, 245)),
        (None, false) => (s.edit.label.as_str(), Color32::from_rgb(140, 175, 245)),
    };
    line(&p, pos2(x + 2.0, y), Align2::LEFT_TOP, words, 13.0, fade(c), inner);
    y += 22.0;

    // The strip.
    let r = Rect::from_min_size(pos2(x + s.shapes.shake(), y), vec2(inner, 58.0));
    let wrong = s.say.is_some();
    p.rect_filled(r, 14.0, fade(field));
    p.rect_stroke(r, 14.0, Stroke::new(2.0, fade(if wrong { BAD } else { ACCENT })), StrokeKind::Inside);
    s.hits.push((r, W::Field));
    let q = Rect::from_min_max(r.min + vec2(16.0, 8.0), r.max - vec2(if s.edit.secret && !code { 62.0 } else { 16.0 }, 8.0));
    let caret = if s.ask.kind == Kind::Print {
        // How much of it is known.
        let (at, of) = (s.stage.0, s.stage.1.max(1));
        let k = p.ctx().animate_value_with_time(egui::Id::new("print-stage"), at as f32 / of as f32, 0.25);
        print_icon(&p, pos2(q.left() + 16.0, q.center().y), 34.0, fade(FG));
        let b = Rect::from_min_max(pos2(q.left() + 48.0, q.center().y - 5.0), pos2(q.right() - 62.0, q.center().y + 5.0));
        p.rect_filled(b, 5.0, fade(Color32::from_black_alpha(110)));
        p.rect_filled(Rect::from_min_size(b.min, vec2((b.width() * k).max(10.0), b.height())), 5.0, fade(ACCENT));
        line(&p, pos2(q.right(), q.center().y), Align2::RIGHT_CENTER, &format!("{at} / {of}"), 16.0, fade(FG), 60.0);
        f32::NAN
    } else if number {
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
        Kind::Password => "A клавиатура    R3 показать    B или X стереть",
        Kind::Code { new: false } => "Menu готово    View стереть    Xbox обычный пароль",
        Kind::Code { new: true } => "Menu готово    View стереть    Xbox отмена",
        Kind::BtPin => "A клавиатура    B или X стереть",
        Kind::BtConfirm => "Совпадает с числом на устройстве?",
        Kind::BtShow => "Окно закроется само, когда устройство подключится",
        Kind::Print => "",
    };
    line(&p, pos2(x + 2.0, y + 6.0), Align2::LEFT_TOP, words, 12.5, fade(DIM), inner);
    y += 26.0;

    let buttons: &[(&str, &str, W)] = match s.ask.kind {
        Kind::Password => &[("B", "Отказать", W::No), ("RT", "Разрешить", W::Yes)],
        Kind::Code { new: false } => &[("Xbox", "Ввести обычный пароль", W::No)],
        Kind::Code { new: true } => &[("Xbox", "Отмена", W::No)],
        Kind::BtPin => &[("B", "Отмена", W::No), ("RT", "Готово", W::Yes)],
        Kind::BtConfirm => &[("B", "Не совпадает", W::No), ("A", "Совпадает", W::Yes)],
        Kind::BtShow | Kind::Print => &[("B", "Отмена", W::No)],
    };
    for (i, &(b, words, w)) in buttons.iter().enumerate() {
        // B erases while there is something typed.
        let b = if b == "B" && s.typed() { "" } else { b };
        let one = (inner + 12.0) / buttons.len() as f32 - 12.0;
        let r = Rect::from_min_size(pos2(x + i as f32 * (one + 12.0), y), vec2(one, 46.0));
        let off = w == W::Yes && s.busy;
        let mut fill = if w == W::Yes { ACCENT } else { field };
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
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.lock_more(output, qh);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.lock_less(&output);
    }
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
                && let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), (sh.size.0 as f64 * sh.scale).round() as i32, (sh.size.1 as f64 * sh.scale).round() as i32)
                && let Ok(surf) = unsafe {
                    self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
                }
            {
                sh.egl_window = Some(win);
                sh.egl_surface = Some(surf);
                if let Some(v) = &sh.viewport {
                    v.set_destination(sh.size.0 as i32, sh.size.1 as i32);
                }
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
        self.lock_ask_here(&surface);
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
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        const BTN_LEFT: u32 = 0x110;
        for e in events {
            if matches!(e.kind, PointerEventKind::Press { .. }) {
                self.lock_ask_here(&e.surface);
            }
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
