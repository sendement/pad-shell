//! The app switcher: an overlay over everything. On open it shows fresh
//! pictures of the windows on screen at full size and shrinks it into a card (so the
//! running app seems to shrink), cards slide sideways, and the chosen card
//! grows back to full screen before the overlay goes away. The pictures are
//! of windows, not of the screen, so the shell's own things (the bar, the
//! fingers) are not in them; the bar is drawn over the cards, in its place.
//!
//! Runs on its own thread with its own Wayland connection; driven by
//! [`Cmd`]s from the daemon, answers with [`Reply`]s.

use crate::swipes::{ENOUGH, Hold};
use crate::capture::{Capture, Rgba};
use crate::chord::Btn;
use crate::feed::Feed;
use egui::{Color32, FontId, Rect, Stroke, pos2, vec2};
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
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_touch, registry_handlers,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

mod grid;
pub mod map;

#[derive(Debug, Clone)]
pub struct Card {
    pub ws: i64,
    pub address: String,
    pub class: String,
    pub title: String,
    /// The launcher's card: cannot be thrown away.
    pub launcher: bool,
    /// A full-screen window is in front.
    pub fullscreen: bool,
    /// The workspace's windows, the topmost last.
    pub windows: Vec<Win>,
    /// One window's card (the PC profile): choosing it focuses that window.
    pub one: bool,
    pub floating: bool,
    /// It lies over the others: a floating or a full-screen one.
    pub top: bool,
}

/// A window and where it sits on its monitor, in logical pixels.
#[derive(Debug, Clone)]
pub struct Win {
    pub stable_id: String,
    pub at: (f32, f32),
    pub size: (f32, f32),
}

/// A picture, where it was on the monitor and how big.
type Placed = (Rgba, (f32, f32), (f32, f32));

/// A window's pictures of the feed's: their key, and which it is of the
/// card's windows.
type Fed = (u64, usize);
/// The blurs, to the wallpaper's width: Hyprland's own under the dock, and
/// the most of the one behind it all.
const DOCK_BLUR: f32 = 0.004;
const MOST_BLUR: f32 = 0.02;
/// No wider than this twice over is what is blurred.
const SMALL: usize = 1000;
/// The first frame waits so long for the windows on screen.
const WAIT: Duration = Duration::from_millis(120);

/// So many screens' worth of windows' pictures with each frame of the map,
/// besides the chosen one's.
const AT_ONCE: f32 = 1.5;

struct Pic {
    id: egui::TextureId,
    /// Pixels.
    px: egui::Vec2,
    /// Ours; the feed's are its own.
    own: Option<egui::TextureHandle>,
    at: (f32, f32),
    size: (f32, f32),
}

#[derive(Debug)]
pub struct Open {
    pub output: String,
    /// The monitor's logical size.
    pub screen: (f32, f32),
    pub cards: Vec<Card>,
    /// The card of the workspace on screen now.
    pub current: usize,
    /// The shell's own zoom (text, hints), on top of the monitor's scale.
    pub ui: f32,
    /// The PC profile's task view instead of the row of cards.
    pub grid: Option<GridOpen>,
}

#[derive(Debug)]
pub struct GridOpen {
    /// The workspace on screen.
    pub cur: i64,
    /// Every workspace id in use, on any monitor.
    pub taken: Vec<i64>,
    /// The monitors, the one this opens on first.
    pub mons: Vec<DeskMon>,
    /// Which of them each workspace is on.
    pub on: HashMap<i64, usize>,
    /// Desks with nothing on them, in the row all the same.
    pub empty: Vec<i64>,
    /// Empty ones go by themselves, the rest moving up.
    pub tidy: bool,
    /// The canvas (the setting) is on.
    pub canvas: bool,
    /// Its windows keep together.
    pub sticky: bool,
    /// The desks that are one, as they lie.
    pub planes: HashMap<i64, map::Plane>,
}

/// A monitor as the task view needs it.
#[derive(Debug, Clone)]
pub struct DeskMon {
    pub name: String,
    /// What people call it.
    pub label: String,
    /// Its logical size.
    pub screen: (f32, f32),
    /// The game profile: one app to a desk.
    pub game: bool,
    /// The workspace on it now.
    pub active: i64,
}

#[derive(Debug)]
pub enum Cmd {
    /// The virtual finger hovers over it.
    Hover(crate::hover::Hover),
    Open(Open),
    Input(Btn, bool),
    /// Three or four of them on the touchpad (src/swipes.rs).
    Fingers(Fingers),
    /// They bring it out or fold it back: so much more of the way; none: off.
    Grow(Option<f32>),
    /// Like B: back to the app that was on screen.
    Cancel,
    /// The windows' places now: one was closed or moved, others grew.
    Places(Open),
    /// The answer to `Reply::Try` and `Reply::Size`: where each would be.
    Parted { ws: i64, address: String, all: HashMap<String, Rect> },
    /// The daemon switched the workspace under us: go away now.
    Hide,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fingers {
    /// So much further to the right, px of the touchpad.
    By(f32),
    End,
    /// To the next window, or the one before.
    Step(bool),
    /// Any way over the map: right and down, px of the touchpad.
    Move(f32, f32),
    /// So far apart, of what they were at first.
    Zoom(f32),
    /// The map is in the mouse's hand, its button held (hypr/shell/hold.lua),
    /// or no more.
    Hand(bool),
}

/// So far for a whole desk, as Hyprland's own (`workspace_swipe_distance`).
const DESK_WAY: f32 = 300.0;
/// Let go, it goes on for as long as this at the same speed.
const FLICK: f32 = 0.15;

/// The fingers on the touchpad now; all in cards (or desks), on is right.
struct Pull {
    from: f32,
    by: f32,
    v: f32,
    last: Instant,
}

impl Pull {
    fn new(from: f32) -> Pull {
        Pull { from, by: 0.0, v: 0.0, last: Instant::now() }
    }

    fn go(&mut self, dx: f32) {
        // What is on screen goes with the fingers: leftwards comes the next.
        let d = -dx / DESK_WAY;
        self.by += d;
        let dt = self.last.elapsed().as_secs_f32();
        self.last = Instant::now();
        if dt > 0.0005 {
            self.v += (d / dt - self.v) * (dt / 0.05).min(1.0);
        }
    }

    /// Where it stands among `n`; past the ends it gives, but less.
    fn at(&self, n: usize) -> f32 {
        let (at, end) = (self.from + self.by, n.saturating_sub(1) as f32);
        if at < 0.0 { at / 3.0 } else if at > end { end + (at - end) / 3.0 } else { at }
    }

    /// Where it is to come to rest.
    fn rest(&self, n: usize) -> usize {
        // Held still before they were lifted: no speed is left.
        let v = if self.last.elapsed() > Duration::from_millis(80) { 0.0 } else { self.v };
        ((self.from + self.by + v * FLICK).round().max(0.0) as usize).min(n.saturating_sub(1))
    }
}

#[derive(Debug)]
pub enum Reply {
    /// The chosen card fills the screen: switch to its workspace (and to
    /// the window, for a window's card), then Hide.
    /// `monitor`: where to make the workspace, if it is a new one.
    ///
    /// `look`: where on its canvas the screen is to be.
    Choose { ws: i64, window: Option<String>, monitor: Option<String>, look: Option<(f32, f32)> },
    /// A card was thrown away: close its window.
    CloseApp { address: String },
    /// A window was carried to another workspace.
    MoveTo { address: String, ws: i64, monitor: Option<String> },
    /// Put down on a desk's map, its corner there.
    Put { address: String, ws: i64, at: (f32, f32) },
    /// Held there: how would the others lie? `Cmd::Parted` tells.
    Try { address: String, ws: i64, at: (f32, f32) },
    /// Its edges (left, top, right, bottom) taken there on the map, drawn
    /// from as far as `reach` to what goes well; `done`: let go.
    Size { address: String, ws: i64, to: [Option<f32>; 4], reach: f32, done: bool },
    /// The canvas's windows are to keep together, or each to stay.
    Mode(bool),
    /// Back where we were; the overlay is already gone.
    Cancelled,
}

// Timings and layout.
const OPEN: f32 = 0.24;
const ZOOM: f32 = 0.22;
const THROW: f32 = 0.34;
/// The row closing up where a card was.
const CLOSE_UP: f32 = 0.38;
const CARD: f32 = 0.6; // of the screen
const GAP: f32 = 0.05; // of the screen width
/// The program's icon by its card's title, and the picture kept for it.
const ICON: f32 = 22.0;
const ICON_PX: u32 = 96;
const REPEAT_FIRST: Duration = Duration::from_millis(350);
const REPEAT: Duration = Duration::from_millis(130);

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Slow at both ends.
fn ease_both(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(a.min.lerp(b.min, t), a.max.lerp(b.max, t))
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Opening(Instant),
    /// As far out as the fingers on the touchpad have it.
    Grown,
    /// Opening undone: back to the screen as it is.
    Undoing(Instant),
    Browsing,
    /// Growing card `.1` to full screen; `.2`: it is a cancel.
    Zooming(Instant, usize, bool),
    /// Chosen card fills the screen, waiting for Hide.
    Held(usize),
}

/// What is on the screen, for its sounds; `end`: going away, and whether
/// back to where it was.
#[derive(Clone, Copy)]
struct Heard {
    cards: usize,
    sel: usize,
    thrown: bool,
    end: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Pad,
    Keys,
    Mouse,
    /// Several of them on the touchpad.
    Fingers,
}

struct Shown {
    cards: Vec<Card>,
    screen_size: (f32, f32),
    /// The shell's own zoom.
    ui: f32,
    /// Each card's windows; none = not known (yet).
    pics: Vec<Vec<Pic>>,
    /// Each card's windows in the feed.
    fed: Vec<Vec<Fed>>,
    /// Pictures a second while it is up; 0: one of each will do.
    live: u32,
    /// Asked for; and the first frame of it is drawn: only then it opens.
    opened: Instant,
    drawn: bool,
    current: Option<usize>,
    sel: usize,
    scroll: f32,
    phase: Phase,
    /// Card being thrown away and since when.
    throw: Option<(usize, Instant)>,
    /// After a card went: how far (in cards) each one stood from its new
    /// place, and since when they close up.
    slide: Option<(Vec<f32>, Instant)>,
    held: Option<(Btn, Instant)>,
    /// A finger (or the mouse) on the cards.
    drag: Option<Drag>,
    /// Fingers on the touchpad.
    pull: Option<Pull>,
    /// They bring it out or fold it, and how far they went past the end;
    /// how far out it is drawn, and was when let go.
    grow: Option<(Hold, f32)>,
    k_now: f32,
    k_from: f32,
    /// A card pulled up by a finger: which, and how far (of the screen height).
    lift: Option<(usize, f32)>,
    /// Where a thrown card started from (of the screen height).
    throw_from: f32,
    /// Pictures still to load: 2 = the app on screen (first frame), 1 = others
    /// (after the first frame is up, so opening is not delayed).
    to_capture: u8,
    /// Frames, the longest, since when, the last one.
    pace: (u32, Duration, Instant, Instant),
    was_opening: bool,
    /// Cards captured through memory, or in vain.
    tried: Vec<String>,
    /// Cards' pictures taken on opening.
    first: Vec<(usize, Vec<Placed>)>,
    last: Instant,
    /// The keyboard is ours till we go.
    board: bool,
    /// What the last thing was done by: the hints speak of it.
    by: By,
    grid: Option<grid::Grid>,
}

/// Touch id the mouse plays.
const MOUSE: i32 = i32::MIN;
/// Moving less than this (logical px) is a tap.
const TAP: f32 = 14.0;

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    /// Not moved enough to tell.
    Undecided,
    /// Sideways: the row of cards follows.
    Scroll,
    /// Up on card `.0`: it follows, let go high enough and it is closed.
    Lift(usize),
    /// Anything else: ignored till let go.
    Nothing,
}

struct Drag {
    id: i32,
    start: (f32, f32),
    at: (f32, f32),
    since: Instant,
    scroll0: f32,
    kind: DragKind,
    /// Speed (logical px/s), smoothed, and when it was last measured.
    v: (f32, f32),
    last: Instant,
}

pub(crate) struct Gl {
    pub egl: egl::Instance<egl::Static>,
    pub display: egl::Display,
    pub config: egl::Config,
    pub context: egl::Context,
    pub gl: Arc<glow::Context>,
}

impl Gl {
    /// Shown; with `only`, no more than that changed since the last time
    /// (pixels from the bottom left): the compositor does the rest, and its
    /// blur, not again.
    pub fn swap(&self, surf: egl::Surface, only: Option<[i32; 4]>) {
        crate::pace::frame(|| self.swap_now(surf, only));
    }

    fn swap_now(&self, surf: egl::Surface, only: Option<[i32; 4]>) {
        type With = extern "system" fn(*const std::ffi::c_void, *const std::ffi::c_void, *const i32, i32) -> u32;
        static WITH: std::sync::OnceLock<Option<With>> = std::sync::OnceLock::new();
        let with = WITH.get_or_init(|| {
            let ext = self.egl.query_string(Some(self.display), egl::EXTENSIONS).ok()?.to_string_lossy().into_owned();
            let name = ["KHR", "EXT"].into_iter().find(|e| ext.split(' ').any(|x| x == format!("EGL_{e}_swap_buffers_with_damage")))?;
            let f = self.egl.get_proc_address(&format!("eglSwapBuffersWithDamage{name}"))?;
            Some(unsafe { std::mem::transmute::<extern "system" fn(), With>(f) })
        });
        if let (Some(f), Some(r)) = (with, only)
            && f(self.display.as_ptr(), surf.as_ptr(), r.as_ptr(), 1) != 0
        {
            return;
        }
        let _ = self.egl.swap_buffers(self.display, surf);
    }

    /// The context without a surface: to free what is in it.
    pub fn bare(&self) -> bool {
        self.egl.make_current(self.display, None, None, Some(self.context)).is_ok()
    }
}

struct Ui {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    arrow: crate::arrow::Arrow,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// The wheel over the row, not yet a card.
    wheeled: f64,
    hand: bool,
    turn: map::Turn,
    shift: bool,
    /// Where the mouse is on the overlay.
    mouse: (f32, f32),
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    capture: Option<Capture>,
    /// The windows' pictures on the graphics card; without it, `capture`'s.
    feed: Option<Feed>,
    /// Points to pixels, last time.
    ppp: f32,
    reply: UnboundedSender<Reply>,
    /// The wallpaper, as `wall.rs` last gave it.
    wall: Option<egui::TextureHandle>,
    /// It smaller, to blur; blurred for under the dock, and for behind it
    /// all: that much.
    wall_small: Option<egui::ColorImage>,
    wall_dock: Option<egui::TextureHandle>,
    wall_back: Option<(f32, egui::TextureHandle)>,
    // The overlay while shown.
    layer: Option<LayerSurface>,
    viewport: Option<wp_viewport::WpViewport>,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    scale: f64,
    configured: bool,
    frame_pending: bool,
    shown: Option<Shown>,
    heard: Option<Heard>,
    /// Programs' icons by window class; `None` = being looked for, or none.
    icons: HashMap<String, Option<egui::TextureHandle>>,
    icons_tx: std::sync::mpsc::Sender<(String, Option<egui::ColorImage>)>,
    icons_rx: std::sync::mpsc::Receiver<(String, Option<egui::ColorImage>)>,
}

pub fn spawn(reply: UnboundedSender<Reply>) -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    {
        let tx = tx.clone();
        crate::hover::sink(&["pad-shell-switcher"], move |h| {
            let _ = tx.send(Cmd::Hover(h));
        });
    }
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("switcher".into()).spawn(move || {
        if let Err(e) = run(rx, reply, &ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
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
    let (globals, queue) = registry_queue_init::<Ui>(&conn)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let painter = egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok();
    let capture = match Capture::connect() {
        Ok(c) => Some(c),
        Err(e) => {
            log::warn!("switcher: no pictures: {e:#}");
            None
        }
    };
    let feed = Feed::connect(&gl).map_err(|e| log::info!("switcher: windows through memory: {e:#}")).ok();
    let (icons_tx, icons_rx) = std::sync::mpsc::channel();
    let mut ui = Ui {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        touch: None,
        pointer: None,
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        keyboard: None,
        wheeled: 0.0,
        hand: false,
        turn: map::Turn::default(),
        shift: false,
        mouse: (0.0, 0.0),
        compositor,
        layer_shell,
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        gl,
        painter,
        ctx: crate::osk::fonted(),
        capture,
        feed,
        ppp: 1.0,
        reply,
        wall: None,
        wall_small: None,
        wall_dock: None,
        wall_back: None,
        layer: None,
        viewport: None,
        frac: None,
        egl_window: None,
        egl_surface: None,
        size: (0, 0),
        scale: 1.0,
        configured: false,
        frame_pending: false,
        shown: None,
        heard: None,
        icons: HashMap::new(),
        icons_tx,
        icons_rx,
    };
    let mut event_loop = EventLoop::<Ui>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, ui: &mut Ui| {
            if let channel::Event::Msg(cmd) = ev {
                ui.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        let busy = ui.shown.is_some();
        let wait = match &ui.shown {
            Some(s) if !s.drawn => Duration::from_millis(1),
            Some(_) => Duration::from_millis(4),
            None => Duration::from_secs(1),
        };
        event_loop.dispatch(Some(wait), &mut ui)?;
        if !busy && ui.shown.is_none() {
            ui.warm();
        }
        if ui.shown.is_some() {
            // Not to wait for the overlay's place first.
            if !ui.configured && ui.current() {
                ui.feed_step();
            }
            ui.step(&qh);
            ui.sounds();
            ui.render(&qh);
        }
        let _ = conn.flush();
    }
}

impl Shown {
    /// How much of it is out, 1 = all.
    fn k(&self) -> f32 {
        match self.phase {
            Phase::Opening(_) if !self.drawn => self.k_from,
            Phase::Opening(t) => self.k_from + (1.0 - self.k_from) * ease(t.elapsed().as_secs_f32() / OPEN),
            Phase::Grown => self.k_now,
            Phase::Undoing(t) => self.k_from * (1.0 - ease(t.elapsed().as_secs_f32() / OPEN)),
            _ => 1.0,
        }
    }

    /// On the way out of the screen as it is, or back into it.
    fn coming(&self) -> bool {
        matches!(self.phase, Phase::Opening(_) | Phase::Grown | Phase::Undoing(_))
    }

    /// The wallpaper over the screen as it is: soon all of it, or the windows
    /// would be seen twice, there and on their way.
    fn hides(&self) -> f32 {
        (self.k() * 5.0).min(1.0)
    }

    fn leaving(&self) -> bool {
        matches!(self.phase, Phase::Zooming(..) | Phase::Held(_) | Phase::Undoing(_))
    }

    /// Shows what the screen under it does: can fold back into it.
    fn foldable(&self) -> bool {
        match &self.grid {
            Some(g) => g.view == g.cur && g.carry.is_none() && g.pan.is_none(),
            None => self.current.is_some(),
        }
    }
}

impl Ui {
    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Ui>) {
        match cmd {
            Cmd::Hover(h) => self.hovered(h),
            Cmd::Open(o) => self.open(o, qh),
            Cmd::Fingers(Fingers::Hand(on)) => self.hand = on,
            Cmd::Fingers(f) if self.is_grid() => self.grid_fingers(f),
            Cmd::Fingers(f) => self.row_fingers(f),
            Cmd::Grow(d) => self.grow(d),
            Cmd::Input(b, down) if self.is_grid() => {
                self.by(By::Pad);
                self.grid_input(b, down)
            }
            Cmd::Input(b, down) => self.input(b, down),
            Cmd::Cancel if self.is_grid() => self.grid_cancel(),
            Cmd::Cancel => self.cancel(),
            Cmd::Places(now) => {
                let Some(s) = &mut self.shown else { return };
                if s.leaving() {
                    return;
                }
                if let (Some(g), Some(n)) = (&mut s.grid, now.grid) {
                    (g.planes, g.sticky) = (n.planes, n.sticky);
                }
                for w in s.cards.iter_mut().flat_map(|c| &mut c.windows) {
                    if let Some(n) = now.cards.iter().flat_map(|c| &c.windows).find(|n| n.stable_id == w.stable_id) {
                        (w.at, w.size) = (n.at, n.size);
                    }
                }
            }
            Cmd::Parted { ws, address, all } => {
                if let Some(g) = self.shown.as_mut().and_then(|s| s.grid.as_mut()) {
                    g.parted(ws, &address, all);
                }
            }
            Cmd::Hide => {
                // A card still flying away is closed all the same.
                self.finish_throw();
                self.hide();
            }
        }
    }

    fn open(&mut self, o: Open, qh: &QueueHandle<Ui>) {
        if self.shown.is_some() {
            return;
        }
        let t = Instant::now();
        let cfg = crate::config::Config::load();
        self.blur_walls(&cfg);
        let mut first = Vec::new();
        // Those on screen before the others.
        let on_screen = |i: usize, c: &Card| o.grid.as_ref().map_or(i == o.current, |g| c.ws == g.cur);
        let mut fed: Vec<Vec<Fed>> = o.cards.iter().map(|_| Vec::new()).collect();
        if let Some(e) = self.feed.as_mut().and_then(|f| f.refresh().err()) {
            log::warn!("switcher: feed: {e:#}");
            self.feed = None;
        }
        if let Some(feed) = &mut self.feed {
            for now in [true, false] {
                for (i, c) in o.cards.iter().enumerate().filter(|(i, c)| on_screen(*i, c) == now) {
                    fed[i] = c.windows.iter().enumerate().filter_map(|(n, w)| Some((feed.add(&w.stable_id, now)?, n))).collect();
                }
            }
        }
        if fed.iter().enumerate().any(|(i, f)| on_screen(i, &o.cards[i]) && !f.is_empty()) {
            log::debug!("switcher: windows asked for in {:?}", t.elapsed());
        } else if let (Some(cap), Some(go)) = (self.capture.as_mut(), &o.grid) {
            let _ = cap.toplevels();
            for (i, card) in o.cards.iter().enumerate().filter(|(_, c)| c.ws == go.cur) {
                first.push((i, windows(cap, card, true)));
            }
        } else if let (Some(cap), Some(card)) = (self.capture.as_mut(), o.cards.get(o.current)) {
            let _ = cap.toplevels();
            // On screen now: all one colour is how it looks (a loading game).
            let mut one = windows(cap, card, true);
            if one.is_empty() {
                // Better with the shell's own things than nothing.
                match cap.output(&o.output) {
                    Ok(i) => one.push((i, (0.0, 0.0), o.screen)),
                    Err(e) => log::warn!("switcher: screen picture: {e:#}"),
                }
            }
            first = vec![(o.current, one)];
        }
        if !first.is_empty() {
            log::debug!("switcher: first picture in {:?}", t.elapsed());
        }
        let n = o.cards.len();
        let current = (o.current < n).then_some(o.current);
        let grid = o.grid.map(|go| grid::Grid::new(&o.cards, go, current));
        self.shown = Some(Shown {
            grid,
            pics: (0..n).map(|_| Vec::new()).collect(),
            fed,
            live: cfg.switcher_live.min(240),
            opened: t,
            drawn: false,
            sel: o.current.min(n.saturating_sub(1)),
            scroll: o.current as f32,
            current,
            cards: o.cards,
            screen_size: o.screen,
            ui: o.ui,
            phase: Phase::Opening(Instant::now()),
            throw: None,
            slide: None,
            held: None,
            drag: None,
            pull: None,
            grow: None,
            k_now: 0.0,
            k_from: 0.0,
            lift: None,
            throw_from: 0.0,
            to_capture: 2,
            tried: Vec::new(),
            pace: (0, Duration::ZERO, t, t),
            was_opening: false,
            first,
            last: Instant::now(),
            board: false,
            by: By::Pad,
        });
        self.find_icons();
        let output = self
            .outputs
            .outputs()
            .find(|w| self.outputs.info(w).and_then(|i| i.name.clone()).as_deref() == Some(o.output.as_str()));
        let surface = self.compositor.create_surface(qh);
        let layer = self
            .layer_shell
            .create_layer_surface(qh, surface.clone(), Layer::Overlay, Some("pad-shell-switcher"), output.as_ref());
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        // The task view is the desk's, and a desk has a keyboard.
        let board = self.is_grid() || crate::docks::takes_keys();
        layer.set_keyboard_interactivity(if board { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
        self.frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        self.viewport = if self.frac.is_some() {
            self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ()))
        } else {
            None
        };
        layer.commit();
        self.layer = Some(layer);
        if let Some(s) = &mut self.shown {
            s.board = board;
        }
        self.configured = false;
        self.frame_pending = false;
    }

    fn hide(&mut self) {
        self.shown = None;
        if self.current()
            && let (Some(f), Some(p)) = (&mut self.feed, &mut self.painter)
        {
            f.clear(&self.gl, p);
        }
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
    }

    /// Look for the icons of cards not seen yet, off this thread.
    fn find_icons(&mut self) {
        let Some(s) = &self.shown else { return };
        let mut new: Vec<String> = s.cards.iter().map(|c| c.class.clone()).filter(|c| self.icons.get(c).is_none_or(Option::is_none)).collect();
        new.sort();
        new.dedup();
        if new.is_empty() {
            return;
        }
        let tx = self.icons_tx.clone();
        let _ = std::thread::Builder::new().name("icons".into()).spawn(move || {
            for c in new {
                let t = Instant::now();
                let i = crate::icons::of(&c, ICON_PX);
                log::debug!("icon of {c}: {} in {:?}", if i.is_some() { "found" } else { "none" }, t.elapsed());
                if tx.send((c, i)).is_err() {
                    return;
                }
            }
        });
    }

    /// Sound what changed since the last frame.
    fn sounds(&mut self) {
        use crate::sfx::{Sound, play};
        let now = self.shown.as_ref().map(|s| Heard {
            cards: s.cards.len(),
            sel: s.sel,
            thrown: s.throw.is_some(),
            end: match s.phase {
                Phase::Zooming(_, _, back) => Some(back),
                Phase::Held(_) => Some(false),
                Phase::Undoing(_) => Some(true),
                _ => None,
            },
        });
        let was = std::mem::replace(&mut self.heard, now);
        let what = match (was, now) {
            (None, Some(_)) => Some(Sound::MenuIn),
            (Some(a), Some(b)) if a.end.is_none() && b.end.is_some() => Some(if b.end == Some(true) { Sound::MenuOut } else { Sound::Activate }),
            (Some(a), Some(b)) if b.thrown && !a.thrown => Some(Sound::Hide),
            // Not when the row closes up by itself.
            (Some(a), Some(b)) if a.sel != b.sel && a.cards == b.cards => Some(Sound::Navigate),
            (Some(a), None) if a.end.is_none() => Some(Sound::MenuOut),
            _ => None,
        };
        if let Some(s) = what {
            play(s);
        }
    }

    /// The thrown card is gone: ask to close its app, close up the row.
    fn finish_throw(&mut self) {
        let Some(s) = &mut self.shown else { return };
        let Some((i, _)) = s.throw.take() else { return };
        s.throw_from = 0.0;
        let mut off: Vec<f32> = (0..s.cards.len()).map(|j| s.offset(j)).collect();
        let card = s.cards.remove(i);
        s.pics.remove(i);
        s.fed.remove(i);
        off.remove(i);
        if let Some(g) = &mut s.grid {
            g.removed(i, &s.cards);
        }
        s.current = match s.current {
            Some(c) if c == i => None,
            Some(c) if c > i => Some(c - 1),
            c => c,
        };
        if s.sel > i || (s.sel >= s.cards.len() && s.sel > 0) {
            s.sel -= 1;
        }
        // Nothing moves at once: the row slides to its new places, from the
        // right, or from the left if there is nothing more on the right.
        if i >= s.cards.len() || i < s.scroll.round().max(0.0) as usize {
            s.scroll -= 1.0;
            off[..i].iter_mut().for_each(|o| *o -= 1.0);
        } else {
            off[i..].iter_mut().for_each(|o| *o += 1.0);
        }
        s.slide = Some((off, Instant::now()));
        let empty = s.cards.is_empty();
        let _ = self.reply.send(Reply::CloseApp { address: card.address });
        if empty {
            self.hide();
            let _ = self.reply.send(Reply::Cancelled);
        }
    }

    /// Hyprland gives no window the focus till it lets go.
    fn let_go(&self) {
        if let Some(l) = &self.layer {
            l.set_keyboard_interactivity(KeyboardInteractivity::None);
            l.commit();
        }
    }

    /// A keyboard's key: the row's, or the task view's.
    fn key(&mut self, k: Keysym, down: bool) {
        if self.is_grid() {
            return self.grid_key(k, down);
        }
        let b = match k {
            Keysym::Left | Keysym::ISO_Left_Tab => Btn::Left,
            Keysym::Tab if self.shift => Btn::Left,
            Keysym::Right | Keysym::Tab => Btn::Right,
            Keysym::Return | Keysym::KP_Enter | Keysym::space => Btn::A,
            Keysym::Escape => Btn::B,
            Keysym::Delete | Keysym::Up => Btn::Y,
            _ => return,
        };
        if let Some(s) = &mut self.shown {
            s.by = By::Keys;
        }
        self.input(b, down);
    }

    /// Fingers on the touchpad bring it out or fold it back.
    fn grow(&mut self, d: Option<f32>) {
        let Some(s) = &mut self.shown else { return };
        if s.leaving() || s.drag.is_some() || s.throw.is_some() {
            s.grow = None;
            return;
        }
        let Some(d) = d else {
            let Some((h, _)) = s.grow.take() else { return };
            if s.phase == Phase::Grown {
                s.k_from = s.k_now;
                s.phase = Phase::Opening(Instant::now());
                if !h.stays() {
                    self.undo();
                }
            }
            return;
        };
        s.by = By::Fingers;
        let (from, foldable) = (s.k(), s.foldable());
        let (h, past) = s.grow.get_or_insert_with(|| (Hold::new(from, 0.0), 0.0));
        h.go(d);
        *past += d;
        let whole = h.from >= 1.0;
        // Out already, and once more the same way: it goes, as by its keys.
        // From another desk it cannot fold into the screen as it is.
        if whole && (*past > ENOUGH || (!foldable && *past < -ENOUGH)) {
            s.grow = None;
            if s.phase == Phase::Grown {
                s.phase = Phase::Browsing;
            }
            return if self.is_grid() { self.grid_cancel() } else { self.cancel() };
        }
        if s.phase != Phase::Grown && (!whole || (foldable && h.at() < 1.0)) {
            s.k_now = from;
            s.held = None;
            s.phase = Phase::Grown;
        }
    }

    /// Back to the screen as it is, from as far out as it got.
    fn undo(&mut self) {
        let Some(s) = &mut self.shown else { return };
        s.k_from = s.k();
        s.phase = Phase::Undoing(Instant::now());
        (s.grow, s.pull, s.held) = (None, None, None);
        s.board = false;
        // Hyprland gives no window the focus till it lets go.
        self.let_go();
    }

    fn cancel(&mut self) {
        let Some(s) = &self.shown else { return };
        if s.leaving() {
            return;
        }
        if s.coming() && s.foldable() {
            return self.undo();
        }
        self.finish_throw();
        let Some(s) = &mut self.shown else { return };
        match s.current {
            Some(c) => {
                s.sel = c;
                s.phase = Phase::Zooming(Instant::now(), c, true);
            }
            // The app that was on screen got closed: take the selected one.
            None if !s.cards.is_empty() => s.phase = Phase::Zooming(Instant::now(), s.sel, false),
            None => {
                self.hide();
                let _ = self.reply.send(Reply::Cancelled);
            }
        }
    }

    fn input(&mut self, b: Btn, down: bool) {
        let Some(s) = &mut self.shown else { return };
        if !down {
            if s.held.is_some_and(|(h, _)| h == b) {
                s.held = None;
            }
            return;
        }
        if s.leaving() || (s.phase == Phase::Grown && b != Btn::B) {
            return;
        }
        match b {
            Btn::Left | Btn::L1 | Btn::Right | Btn::R1 => {
                s.held = Some((b, Instant::now() + REPEAT_FIRST));
                s.nudge(b);
            }
            // Not while a card flies away: it is the selected one.
            Btn::A if !s.cards.is_empty() && s.throw.is_none() => s.phase = Phase::Zooming(Instant::now(), s.sel, false),
            Btn::B => self.cancel(),
            // Y, or up (d-pad, left stick flicked up): throw the card away.
            Btn::Y | Btn::Up if s.throw.is_none() && s.cards.get(s.sel).is_some_and(|c| !c.launcher) => s.throw = Some((s.sel, Instant::now())),
            _ => {}
        }
    }

    /// Fingers on the touchpad: the row goes with them.
    fn row_fingers(&mut self, f: Fingers) {
        let Some(s) = &mut self.shown else { return };
        if s.leaving() || s.phase == Phase::Grown || s.drag.is_some() || s.throw.is_some() {
            s.pull = None;
            return;
        }
        let n = s.cards.len();
        match f {
            Fingers::By(dx) => {
                let from = s.scroll;
                let p = s.pull.get_or_insert_with(|| Pull::new(from));
                p.go(dx);
                s.scroll = p.at(n);
                s.sel = (s.scroll.round().max(0.0) as usize).min(n.saturating_sub(1));
            }
            Fingers::End => {
                if let Some(p) = s.pull.take() {
                    s.sel = p.rest(n);
                }
            }
            Fingers::Step(on) => s.nudge(if on { Btn::Right } else { Btn::Left }),
            Fingers::Move(..) | Fingers::Zoom(_) | Fingers::Hand(_) => {}
        }
    }

    fn by(&mut self, by: By) {
        if let Some(s) = &mut self.shown {
            s.by = by;
        }
    }

    fn is_map(&self) -> bool {
        self.shown.as_ref().and_then(|s| s.grid.as_ref()).is_some_and(grid::Grid::is_map)
    }

    fn is_grid(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.grid.is_some())
    }

    /// Time passing: key repeat, finished animations.
    fn step(&mut self, _qh: &QueueHandle<Ui>) {
        if let Some(s) = self.shown.as_mut().filter(|s| !s.drawn) {
            s.last = Instant::now();
            return;
        }
        if let Some(s) = &mut self.shown {
            if let (Phase::Grown, Some((h, _))) = (s.phase, &s.grow) {
                // Smoothly: it was not there yet when they began.
                s.k_now += (h.at() - s.k_now) * (1.0 - (-s.last.elapsed().as_secs_f32().min(0.05) * 30.0).exp());
            }
            if matches!(s.phase, Phase::Undoing(t) if t.elapsed().as_secs_f32() >= OPEN) {
                self.hide();
                let _ = self.reply.send(Reply::Cancelled);
                return;
            }
        }
        if self.is_grid() {
            return self.grid_step();
        }
        let Some(s) = &mut self.shown else { return };
        let now = Instant::now();
        let dt = now.duration_since(s.last).as_secs_f32().min(0.05);
        s.last = now;
        if let Some((b, at)) = s.held
            && now >= at
        {
            s.held = Some((b, now + REPEAT));
            s.nudge(b);
        }
        if s.pull.is_none() && s.drag.as_ref().is_none_or(|d| d.kind != DragKind::Scroll) {
            s.scroll += (s.sel as f32 - s.scroll) * (1.0 - (-dt * 16.0).exp());
        }
        if s.drag.as_ref().is_none_or(|d| !matches!(d.kind, DragKind::Lift(_)))
            && let Some((i, l)) = s.lift
        {
            // Let go too low: back into the row.
            let l = l * (-dt * 18.0).exp();
            s.lift = (l.abs() > 0.002).then_some((i, l));
        }
        if s.slide.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs_f32() >= CLOSE_UP) {
            s.slide = None;
        }
        if s.throw.is_some_and(|(_, t)| t.elapsed().as_secs_f32() >= THROW) {
            self.finish_throw();
        }
        if self.shown.as_mut().is_some_and(|s| matches!(s.phase, Phase::Zooming(..)) && std::mem::take(&mut s.board)) {
            self.let_go();
        }
        let Some(s) = &mut self.shown else { return };
        match s.phase {
            Phase::Opening(t) if t.elapsed().as_secs_f32() >= OPEN => s.phase = Phase::Browsing,
            Phase::Zooming(t, i, back) if t.elapsed().as_secs_f32() >= ZOOM => {
                if back {
                    self.hide();
                    let _ = self.reply.send(Reply::Cancelled);
                } else {
                    let (ws, window) = (s.cards[i].ws, s.cards[i].one.then(|| s.cards[i].address.clone()));
                    s.phase = Phase::Held(i);
                    let _ = self.reply.send(Reply::Choose { ws, window, monitor: None, look: None });
                }
            }
            _ => {}
        }
    }

    /// The card under a point of the overlay (logical px), if any.
    fn card_at(&self, x: f32, y: f32) -> Option<usize> {
        let s = self.shown.as_ref()?;
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let step = w * (CARD + GAP);
        (0..s.cards.len()).find(|&i| {
            let cx = w / 2.0 + (i as f32 + s.offset(i) - s.scroll) * step;
            let cy = h * 0.53;
            (x - cx).abs() <= w * CARD / 2.0 && (y - cy).abs() <= h * CARD / 2.0
        })
    }

    fn touch_down(&mut self, id: i32, x: f32, y: f32) {
        if self.is_grid() {
            return self.grid_touch_down(id, x, y);
        }
        log::debug!("switcher: touch {id} down at {x:.0},{y:.0}, card {:?}", self.card_at(x, y));
        let Some(s) = &mut self.shown else { return };
        if s.drag.is_some() || s.phase != Phase::Browsing || s.throw.is_some() {
            return;
        }
        s.held = None;
        s.drag = Some(Drag {
            id,
            start: (x, y),
            at: (x, y),
            since: Instant::now(),
            scroll0: s.scroll,
            kind: DragKind::Undecided,
            v: (0.0, 0.0),
            last: Instant::now(),
        });
    }

    fn touch_move(&mut self, id: i32, x: f32, y: f32) {
        if self.is_grid() {
            return self.grid_touch_move(id, x, y);
        }
        let start_card = match &self.shown {
            Some(Shown { drag: Some(d), .. }) if d.id == id && d.kind == DragKind::Undecided => {
                self.card_at(d.start.0, d.start.1)
            }
            _ => None,
        };
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let Some(s) = &mut self.shown else { return };
        let Some(d) = s.drag.as_mut().filter(|d| d.id == id) else { return };
        let now = Instant::now();
        let dt = now.duration_since(d.last).as_secs_f32();
        if dt > 0.0 {
            let k = (dt / 0.05).min(1.0);
            d.v.0 += ((x - d.at.0) / dt - d.v.0) * k;
            d.v.1 += ((y - d.at.1) / dt - d.v.1) * k;
        }
        d.last = now;
        d.at = (x, y);
        let (dx, dy) = (x - d.start.0, y - d.start.1);
        if d.kind == DragKind::Undecided && dx.hypot(dy) > TAP {
            d.kind = if dx.abs() >= dy.abs() {
                DragKind::Scroll
            } else if let Some(i) = start_card.filter(|&i| dy < 0.0 && !s.cards[i].launcher) {
                DragKind::Lift(i)
            } else {
                DragKind::Nothing
            };
            // The row follows from here, not with a jump.
            d.start = (x, y);
            d.scroll0 = s.scroll;
        }
        let (dx, dy) = (x - d.start.0, y - d.start.1);
        match d.kind {
            DragKind::Scroll => {
                let n = s.cards.len() as f32;
                let mut sc = d.scroll0 - dx / (w * (CARD + GAP));
                // Past the ends: give, but less.
                if sc < 0.0 {
                    sc /= 3.0;
                } else if sc > n - 1.0 {
                    sc = n - 1.0 + (sc - (n - 1.0)) / 3.0;
                }
                s.scroll = sc;
                s.sel = (sc.round().max(0.0) as usize).min(s.cards.len().saturating_sub(1));
            }
            DragKind::Lift(i) => s.lift = Some((i, (dy / h).min(0.0))),
            _ => {}
        }
    }

    fn touch_up(&mut self, id: i32) {
        if self.is_grid() {
            return self.grid_touch_up(id);
        }
        let tapped = match &self.shown {
            Some(Shown { drag: Some(d), .. }) if d.id == id => {
                (d.kind == DragKind::Undecided && d.since.elapsed() < Duration::from_millis(600)).then(|| self.card_at(d.at.0, d.at.1))
            }
            _ => return,
        };
        let w = self.size.0 as f32;
        let Some(s) = &mut self.shown else { return };
        let Some(d) = s.drag.take() else { return };
        log::debug!("switcher: touch {id} up at {:.0},{:.0}, {:?}", d.at.0, d.at.1, tapped);
        match d.kind {
            DragKind::Scroll => {
                // A flick carries on a little.
                let t = s.scroll - d.v.0 * 0.12 / (w * (CARD + GAP));
                s.sel = (t.round().max(0.0) as usize).min(s.cards.len().saturating_sub(1));
            }
            DragKind::Lift(i) => {
                let l = s.lift.map(|(_, l)| l).unwrap_or(0.0);
                if l < -0.2 || (l < -0.05 && d.v.1 < -1000.0) {
                    s.sel = i;
                    s.lift = None;
                    s.throw_from = l;
                    s.throw = Some((i, Instant::now()));
                }
            }
            DragKind::Undecided => match tapped {
                Some(Some(i)) => {
                    s.sel = i;
                    s.phase = Phase::Zooming(Instant::now(), i, false);
                }
                // A tap beside the cards: back to the app.
                Some(None) => self.cancel(),
                None => {}
            },
            DragKind::Nothing => {}
        }
    }

    /// Our GL context, with the overlay's surface or with none.
    fn current(&self) -> bool {
        let s = self.egl_surface;
        self.gl.egl.make_current(self.gl.display, s, s, Some(self.gl.context)).is_ok()
    }

    /// The windows' new pictures, none waited for.
    fn feed_step(&mut self) {
        let (Some(s), Some(feed), Some(painter)) = (&mut self.shown, &mut self.feed, &mut self.painter) else { return };
        let mut gaps: HashMap<u64, Duration> = HashMap::new();
        if s.live > 0 && s.drawn && !s.coming() {
            // A bit less: the screen's own frames are to divide it.
            let gap = Duration::from_secs_f32(0.9 / s.live as f32);
            // On a canvas each window is as big as the screen: so many pixels
            // are not to be drawn every frame, and small as they are there
            // it is not seen but on the one chosen.
            let map = s.grid.as_ref().is_some_and(|g| !g.planes.is_empty());
            let chosen = |i: usize| s.grid.as_ref().is_some_and(|g| g.focus == grid::Spot::Win(i));
            let screens: f32 = (0..s.cards.len())
                .filter(|&i| !chosen(i))
                .flat_map(|i| &s.cards[i].windows)
                .map(|w| w.size.0 * w.size.1 / (s.screen_size.0 * s.screen_size.1).max(1.0))
                .sum();
            let rarely = if map { (screens / AT_ONCE).max(1.0) } else { 1.0 };
            for (i, f) in s.fed.iter().enumerate() {
                let gap = if chosen(i) { gap } else { gap.mul_f32(rarely) };
                let gap = match &s.grid {
                    Some(g) if s.cards[i].ws == g.view => gap,
                    // As small as a stamp in the row of desks.
                    Some(_) => gap * 2,
                    None if (i as f32 - s.scroll).abs() < 1.6 => gap,
                    None => continue,
                };
                gaps.extend(f.iter().map(|f| (f.0, gap)));
            }
        }
        if let Err(e) = feed.poll(&self.gl, painter, s.drawn, |k| gaps.get(&k).copied()) {
            log::warn!("switcher: windows through memory from now on: {e:#}");
            feed.clear(&self.gl, painter);
            self.feed = None;
            for (f, p) in s.fed.iter_mut().zip(&mut s.pics) {
                f.clear();
                p.retain(|p| p.own.is_some());
            }
            return;
        }
        let cur = s.grid.as_ref().map(|g| g.cur);
        for (i, f) in s.fed.iter().enumerate().filter(|f| !f.1.is_empty()) {
            // On screen now: all one colour is how it looks (a loading game).
            let any = cur.map_or(s.current == Some(i), |ws| s.cards[i].ws == ws);
            let pic = |&(key, n): &Fed| {
                let Win { at, size, .. } = *s.cards[i].windows.get(n)?;
                let (id, px, _) = feed.picture(key).filter(|p| p.2 || any)?;
                Some(Pic { id, px, own: None, at, size })
            };
            s.pics[i] = f.iter().filter_map(pic).collect();
        }
    }

    /// Another wallpaper, if there is one.
    fn new_wall(&mut self) -> bool {
        let Some(img) = crate::wall::behind() else { return false };
        self.wall_small = img.as_ref().map(|i| if i.size[0] > SMALL { half(i) } else { i.clone() });
        self.wall = img.map(|i| self.ctx.load_texture("wallpaper", i, egui::TextureOptions::LINEAR));
        (self.wall_dock, self.wall_back) = (None, None);
        self.blur_walls(&crate::config::Config::load());
        true
    }

    /// The blurred ones as set, where they are not yet.
    fn blur_walls(&mut self, cfg: &crate::config::Config) {
        let back = cfg.switcher_blur.clamp(0.0, 1.0);
        if !cfg.blurs().0 {
            self.wall_dock = None;
        }
        if self.wall_back.as_ref().is_some_and(|b| b.0 != back) {
            self.wall_back = None;
        }
        let Some(img) = &self.wall_small else { return };
        let t = Instant::now();
        let make = |sigma: f32| {
            let soft = crate::wall::soften(img, sigma * img.size[0] as f32);
            self.ctx.load_texture("wallpaper, blurred", soft, egui::TextureOptions::LINEAR)
        };
        let mut new = false;
        if self.wall_dock.is_none() && cfg.blurs().0 {
            (self.wall_dock, new) = (Some(make(DOCK_BLUR)), true);
        }
        if self.wall_back.is_none() && back > 0.0 {
            (self.wall_back, new) = (Some((back, make(back * MOST_BLUR))), true);
        }
        if new {
            log::debug!("switcher: wallpaper blurred in {:?}", t.elapsed());
        }
    }

    /// While there is nothing to do: the wallpaper to the graphics card, not
    /// on the first frame.
    fn warm(&mut self) {
        if !self.new_wall() {
            return;
        }
        let mut raw = egui::RawInput::default();
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.ppp);
        let mut out = self.ctx.run_ui(raw, |_| {});
        if self.current()
            && let Some(p) = &mut self.painter
        {
            for (id, all) in out.textures_delta.set.drain() {
                all.iter().for_each(|d| p.set_texture(id, d));
            }
            for id in out.textures_delta.free.drain() {
                p.free_texture(id);
            }
        }
    }

    /// Without the feed: through memory.
    fn load_pictures(&mut self) {
        let Some(s) = &mut self.shown else { return };
        if s.to_capture == 0 {
            return;
        }
        if s.to_capture == 2 {
            s.to_capture = 1;
            for (c, first) in std::mem::take(&mut s.first) {
                if c < s.pics.len() {
                    s.pics[c] = first.iter().map(|(img, at, size)| pic(&self.ctx, img, *at, *size)).collect();
                }
            }
            return;
        }
        // After it has opened, not to hold that up; one card a frame.
        if s.coming() {
            return;
        }
        let next = (0..s.cards.len()).find(|&i| s.pics[i].is_empty() && s.fed[i].is_empty() && !s.tried.contains(&s.cards[i].address));
        let Some(i) = next else {
            // Again should the feed give up.
            if self.feed.is_none() {
                s.to_capture = 0;
            }
            return;
        };
        s.tried.push(s.cards[i].address.clone());
        let Some(cap) = self.capture.as_mut() else { return };
        if cap.toplevels().is_err() {
            return;
        }
        s.pics[i] = windows(cap, &s.cards[i], false).iter().map(|(img, at, size)| pic(&self.ctx, img, *at, *size)).collect();
    }

    fn render(&mut self, qh: &QueueHandle<Ui>) {
        if !self.configured || self.frame_pending {
            return;
        }
        let Some(surf) = self.egl_surface else { return };
        let Some(wl) = self.layer.as_ref().map(|l| l.wl_surface().clone()) else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        self.feed_step();
        if let Some(s) = self.shown.as_mut().filter(|s| !s.drawn) {
            // The windows on screen shrink into their cards: not without
            // their pictures.
            let cur = s.grid.as_ref().map(|g| g.cur);
            let here = s.fed.iter().enumerate().filter(|(i, _)| cur.map_or(s.current == Some(*i), |ws| s.cards[*i].ws == ws));
            let ready = self.feed.as_ref().is_none_or(|f| here.flat_map(|h| h.1).all(|w| f.settled(w.0)));
            if !ready && s.opened.elapsed() < WAIT {
                return;
            }
            log::debug!("switcher: first frame after {:?}{}", s.opened.elapsed(), if ready { "" } else { ", without its windows" });
            s.drawn = true;
            s.last = Instant::now();
            if let Phase::Opening(t) = &mut s.phase {
                *t = s.last;
                s.pace = (0, Duration::ZERO, s.last, s.last);
            }
        }
        self.load_pictures();
        self.new_wall();
        while let Ok((class, img)) = self.icons_rx.try_recv() {
            let tex = img.map(|i| self.ctx.load_texture(&class, i, egui::TextureOptions::LINEAR));
            self.icons.insert(class, tex);
        }
        let of = |t: &egui::TextureHandle| (t.id(), t.size_vec2());
        let walls = Walls { sharp: self.wall.as_ref().map(of), back: self.wall_back.as_ref().map(|b| of(&b.1)), dock: self.wall_dock.as_ref().map(of) };
        let Some(s) = &self.shown else { return };
        let (w, h) = self.size;
        // Our zoom: fewer, bigger points on the same pixels.
        let z = s.ui.max(0.1);
        let ppp = self.scale as f32 * z;
        self.ppp = ppp;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(w as f32 / z, h as f32 / z))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut out = self.ctx.run_ui(raw, |ui| draw(ui, s, walls, &self.icons, z));
        crate::theme::reshape(&mut out.shapes);
        crate::emoji::dress(&self.ctx, &mut out);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        let px = ((w as f64 * self.scale).round() as u32, (h as f64 * self.scale).round() as u32);
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, [px.0, px.1], [0.0, 0.0, 0.0, 0.0]);
            p.paint_and_update_textures([px.0, px.1], ppp, &prims, &mut out.textures_delta);
        }
        wl.frame(qh, wl.clone());
        self.frame_pending = true;
        self.gl.swap(surf, None);
        // How smoothly it went, to the log once a second and as it opens.
        let Some(s) = &mut self.shown else { return };
        let opening = s.coming();
        let (n, worst, since, last) = &mut s.pace;
        let now = Instant::now();
        *worst = (*worst).max(now - *last);
        *last = now;
        *n += 1;
        if now - *since >= Duration::from_secs(1) || (s.was_opening && !opening) {
            log::debug!("switcher: {} frames in {:?}, the longest {worst:?}", *n, now - *since);
            s.pace = (0, Duration::ZERO, now, now);
        }
        s.was_opening = opening;
    }

    fn resize(&mut self) {
        let (w, h) = self.size;
        if w == 0 || h == 0 {
            return; // not configured yet
        }
        let pw = (w as f64 * self.scale).round() as i32;
        let ph = (h as f64 * self.scale).round() as i32;
        if let Some(win) = &self.egl_window {
            win.resize(pw, ph, 0, 0);
        }
        if let Some(vp) = &self.viewport {
            vp.set_destination(w as i32, h as i32);
        }
    }
}

impl Shown {
    /// How far card `i` still is from its place, in cards.
    fn offset(&self, i: usize) -> f32 {
        match &self.slide {
            Some((from, t)) => from.get(i).copied().unwrap_or(0.0) * (1.0 - ease_both(t.elapsed().as_secs_f32() / CLOSE_UP)),
            None => 0.0,
        }
    }

    fn nudge(&mut self, b: Btn) {
        let n = self.cards.len();
        match b {
            Btn::Left | Btn::L1 if self.sel > 0 => self.sel -= 1,
            Btn::Right | Btn::R1 if self.sel + 1 < n => self.sel += 1,
            _ => {}
        }
    }
}

/// The wallpaper as textures: their id and size.
#[derive(Clone, Copy, Default)]
struct Walls {
    sharp: Option<(egui::TextureId, egui::Vec2)>,
    /// Blurred as set, if it is.
    back: Option<(egui::TextureId, egui::Vec2)>,
    /// Blurred for under the dock.
    dock: Option<(egui::TextureId, egui::Vec2)>,
}

impl Walls {
    /// What the dock has under it (`full` as it is drawn with). With the
    /// background blurred that is its blur too: its own one goes as that
    /// comes (`soft`), and is there again as the real dock takes over.
    fn under_dock(&self, screen: Rect, full: f32, soft: f32) -> Option<crate::bar::Blurred> {
        let ((tex, _), (_, size)) = (self.dock?, self.sharp?);
        let k = if self.back.is_some() { full * (1.0 - soft) } else { full };
        (k > 0.0).then(|| crate::bar::Blurred { tex, screen, uv: cover(screen, size), k })
    }
}

/// The picture half as big.
fn half(i: &egui::ColorImage) -> egui::ColorImage {
    let [w, h] = [i.size[0] / 2, i.size[1] / 2];
    let px = (0..w * h).map(|n| {
        let at = (n / w * 2) * i.size[0] + n % w * 2;
        let four = [at, at + 1, at + i.size[0], at + i.size[0] + 1].map(|a| i.pixels[a]);
        let mid = |c: fn(&Color32) -> u8| (four.iter().map(|p| c(p) as u32).sum::<u32>() / 4) as u8;
        Color32::from_rgb(mid(Color32::r), mid(Color32::g), mid(Color32::b))
    });
    egui::ColorImage::new([w, h], px.collect())
}

/// Cover: fill the screen, crop the overflow evenly.
fn cover(screen: Rect, size: egui::Vec2) -> Rect {
    let f = (screen.width() / size.x).max(screen.height() / size.y);
    Rect::from_center_size(pos2(0.5, 0.5), vec2(screen.width() / (size.x * f), screen.height() / (size.y * f)))
}

/// The wallpaper (cover-fitted and dimmed by `dim`) or a dark gradient, `k`
/// shown; `soft` of it blurred, if it is to be.
fn backdrop(ui: &mut egui::Ui, screen: Rect, walls: Walls, k: f32, dim: f32, soft: f32) {
    let a = (255.0 * k) as u8;
    match walls.sharp {
        Some((id, size)) => {
            let uv = cover(screen, size);
            // The blurred one alone comes over the screen as it was.
            if walls.back.is_none() || soft < k {
                ui.painter().image(id, screen, uv, Color32::from_white_alpha(a));
            }
            if let Some((id, _)) = walls.back {
                ui.painter().image(id, screen, uv, Color32::from_white_alpha((255.0 * soft) as u8));
            }
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha((90.0 * dim) as u8));
        }
        None => {
            let mut mesh = egui::Mesh::default();
            let top = Color32::from_rgba_unmultiplied(22, 26, 44, a);
            let bottom = Color32::from_rgba_unmultiplied(8, 9, 14, a);
            mesh.colored_vertex(screen.left_top(), top);
            mesh.colored_vertex(screen.right_top(), top);
            mesh.colored_vertex(screen.right_bottom(), bottom);
            mesh.colored_vertex(screen.left_bottom(), bottom);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            ui.painter().add(mesh);
        }
    }
}

/// One flat colour all over (sampled on a grid).
fn blank(img: &Rgba) -> bool {
    let px = |x: u32, y: u32| {
        let o = ((y * img.w + x) * 4) as usize;
        &img.data[o..o + 3]
    };
    let first = px(0, 0);
    (0..16).all(|i| (0..16).all(|j| px(img.w * i / 16, img.h * j / 16) == first))
}

/// Pictures of a card's windows. One that has nothing yet is left out,
/// unless `blanks` are wanted too.
fn windows(cap: &mut Capture, card: &Card, blanks: bool) -> Vec<Placed> {
    let mut list = Vec::new();
    for w in &card.windows {
        match cap.window(&w.stable_id) {
            // Never shown yet: the compositor has only an empty buffer.
            Ok(img) if !blanks && blank(&img) => log::debug!("switcher: {}: blank picture", card.class),
            Ok(img) => list.push((img, w.at, w.size)),
            Err(e) => log::debug!("switcher: {}: {e:#}", card.class),
        }
    }
    list
}

fn pic(ctx: &egui::Context, img: &Rgba, at: (f32, f32), size: (f32, f32)) -> Pic {
    let tex = texture(ctx, "window", img);
    Pic { id: tex.id(), px: tex.size_vec2(), own: Some(tex), at, size }
}

fn texture(ctx: &egui::Context, name: &str, img: &Rgba) -> egui::TextureHandle {
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.w as usize, img.h as usize], &img.data);
    ctx.load_texture(name, ci, egui::TextureOptions::LINEAR)
}

/// Everything on screen for one frame.
fn draw(
    ui: &mut egui::Ui,
    s: &Shown,
    walls: Walls,
    icons: &HashMap<String, Option<egui::TextureHandle>>,
    z: f32,
) {
    if let Some(g) = &s.grid {
        return grid::draw(ui, s, g, walls, icons, z);
    }
    let screen = ui.max_rect();
    let (sw, sh) = (screen.width(), screen.height());
    let card_size = vec2(sw * CARD, sh * CARD);
    let step = card_size.x + sw * GAP;
    let card_rect = |i: usize| {
        let cx = sw / 2.0 + (i as f32 + s.offset(i) - s.scroll) * step;
        Rect::from_center_size(pos2(cx, sh * 0.53), card_size)
    };
    // 0 = full-screen picture of the app, 1 = cards.
    let (k, zoom) = match s.phase {
        Phase::Opening(_) | Phase::Grown | Phase::Undoing(_) => (s.k(), None),
        Phase::Browsing => (1.0, None),
        Phase::Zooming(t, i, _) => (1.0, Some((i, ease(t.elapsed().as_secs_f32() / ZOOM)))),
        Phase::Held(i) => (1.0, Some((i, 1.0))),
    };
    // Gone when the picture of the app is all there is.
    let soft = k * (1.0 - zoom.map_or(0.0, |(_, z)| z));
    backdrop(ui, screen, walls, if s.coming() { s.hides() } else { k }, k, soft);
    let p = ui.painter().clone();
    let strip = crate::bar::strip();
    let others = k * (1.0 - zoom.map_or(0.0, |(_, z)| z));
    for (i, card) in s.cards.iter().enumerate() {
        let mut r = card_rect(i);
        let mut alpha = others;
        let mut round = 18.0;
        let mut ground = alpha;
        if Some(i) == s.current && s.coming() {
            r = lerp_rect(screen, r, k);
            alpha = 1.0;
            // Between windows the real screen shows until the backdrop is in.
            ground = k;
            round *= k;
        }
        if let Some((zi, z)) = zoom
            && zi == i
        {
            r = lerp_rect(r, screen, z);
            alpha = 1.0;
            ground = 1.0;
            round *= 1.0 - z;
        }
        if let Some((li, l)) = s.lift
            && li == i
        {
            r = r.translate(vec2(0.0, sh * l));
            alpha *= (1.0 + l * 1.5).clamp(0.3, 1.0);
            ground = alpha;
        }
        if let Some((ti, t)) = s.throw
            && ti == i
        {
            let q = ease(t.elapsed().as_secs_f32() / THROW);
            r = r.translate(vec2(0.0, sh * s.throw_from - sh * 0.6 * q));
            alpha *= 1.0 - q;
            ground = alpha;
        }
        if !r.intersects(screen) || alpha <= 0.0 {
            continue;
        }
        // The whole screen's place, and the part of it without the bar's
        // strip: that is the card.
        let whole = r;
        if !card.fullscreen {
            let f = whole.height() / s.screen_size.1.max(1.0);
            r.min.y += strip.0 * f;
            r.max.y -= strip.1 * f;
        }
        let fade = Color32::from_white_alpha((255.0 * alpha) as u8);
        p.rect_filled(r, round, Color32::from_rgba_unmultiplied(28, 28, 34, (255.0 * ground) as u8));
        // Each window where it sits on the screen, scaled to the card.
        let (mw, mh) = s.screen_size;
        let f = vec2(whole.width() / mw.max(1.0), whole.height() / mh.max(1.0));
        let clip = ui.clip_rect();
        ui.set_clip_rect(clip.intersect(r));
        for w in &s.pics[i] {
            let ir = Rect::from_min_size(whole.min + vec2(w.at.0 * f.x, w.at.1 * f.y), vec2(w.size.0 * f.x, w.size.1 * f.y));
            egui::Image::new((w.id, w.px))
                .corner_radius(if s.pics[i].len() > 1 { round * 0.4 } else { round })
                .tint(fade)
                .paint_at(ui, ir);
        }
        ui.set_clip_rect(clip);
        if s.pics[i].is_empty() {
            p.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                &card.class,
                FontId::proportional(28.0),
                Color32::from_white_alpha((200.0 * alpha) as u8),
            );
        }
        let label = (others * 255.0) as u8;
        if label > 0 && zoom.is_none_or(|(zi, _)| zi != i) {
            let name = if card.title.is_empty() { &card.class } else { &card.title };
            let icon = icons.get(&card.class).and_then(Option::as_ref);
            let indent = if icon.is_some() { ICON + 8.0 } else { 0.0 };
            // One line no wider than the card (browsers name windows after
            // the tab, which can be long): cut with "…".
            let mut job = egui::text::LayoutJob::single_section(
                name.clone(),
                egui::TextFormat::simple(FontId::proportional(15.0), Color32::from_white_alpha(label)),
            );
            job.wrap = egui::text::TextWrapping {
                max_width: (r.width() - 8.0 - indent).max(20.0),
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = p.layout_job(job);
            let at = pos2(r.left() + 4.0, r.top() - 10.0 - galley.size().y);
            if let Some(tex) = icon {
                let c = pos2(at.x + ICON / 2.0, at.y + galley.size().y / 2.0);
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                p.image(tex.id(), Rect::from_center_size(c, vec2(ICON, ICON)), uv, Color32::from_white_alpha(label));
            }
            p.galley(at + vec2(indent, 0.0), galley, Color32::WHITE);
            if i == s.sel && matches!(s.phase, Phase::Browsing) && s.throw.is_none() {
                p.rect_stroke(
                    r.expand(3.0),
                    round + 3.0,
                    Stroke::new(2.5, Color32::from_rgb(150, 190, 255)),
                    egui::StrokeKind::Outside,
                );
            }
        }
    }
    // The bar stays in its place over the cards; from and to a full-screen
    // app it comes out of the islands and goes back into them.
    let fs = |i: Option<usize>| i.and_then(|i| s.cards.get(i)).is_some_and(|c| c.fullscreen);
    let full = match (s.phase, zoom) {
        _ if s.coming() && fs(s.current) => k,
        (_, Some((i, z))) if fs(Some(i)) => 1.0 - z,
        _ => 1.0,
    };
    let below = crate::bar::paint_over(ui, z, full, walls.under_dock(screen, full, soft));
    if k > 0.0 && zoom.is_none() {
        p.text(
            pos2(sw / 2.0, sh - 14.0 - below),
            egui::Align2::CENTER_BOTTOM,
            match s.by {
                By::Keys => "←→ листать    Enter открыть    Del закрыть    Esc назад",
                By::Mouse => "колесо: листать    щелчок: открыть, мимо — назад    средняя кнопка: закрыть",
                By::Pad | By::Fingers => "A открыть    B назад    Y закрыть    касание: листать, открыть, смахнуть вверх",
            },
            FontId::proportional(13.0),
            Color32::from_white_alpha((150.0 * k) as u8),
        );
    }
}

impl CompositorHandler for Ui {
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

impl OutputHandler for Ui {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Ui {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        if self.shown.is_some() {
            self.hide();
            let _ = self.reply.send(Reply::Cancelled);
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        self.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if self.egl_window.is_none() {
            let pw = (self.size.0 as f64 * self.scale).round() as i32;
            let ph = (self.size.1 as f64 * self.scale).round() as i32;
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), pw, ph) else {
                return;
            };
            let surf = unsafe {
                self.gl
                    .egl
                    .create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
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
        } else {
            self.resize();
        }
        self.configured = true;
    }
}

impl TouchHandler for Ui {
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
        if self.layer.as_ref().is_some_and(|l| *l.wl_surface() == surface) {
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
            s.drag = None;
        }
    }
}

impl KeyboardHandler for Ui {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(e.keysym, true);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(e.keysym, false);
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        self.shift = m.shift;
    }
}

impl PointerHandler for Ui {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        self.pointed(events);
        // Not by fingers on the touchpad, which move it a little too.
        let brushed = self.shown.as_ref().and_then(|s| s.grid.as_ref()).is_some_and(|g| g.brushed.is_some());
        let pressed = events.iter().any(|e| matches!(e.kind, PointerEventKind::Press { .. }));
        if pressed || !brushed && events.iter().any(|e| matches!(e.kind, PointerEventKind::Motion { .. } | PointerEventKind::Axis { .. })) {
            self.by(By::Mouse);
        }
    }
}

impl Ui {
    /// The virtual finger's hover (src/hover.rs), as the mouse's motion.
    fn hovered(&mut self, h: crate::hover::Hover) {
        if let Some(surface) = self.layer.as_ref().map(|l| l.wl_surface().clone()) {
            self.pointed(&[h.event(&surface)]);
        }
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        const BTN_LEFT: u32 = 0x110;
        const BTN_MIDDLE: u32 = 0x112;
        for e in events {
            if self.layer.as_ref().is_none_or(|l| *l.wl_surface() != e.surface) {
                continue;
            }
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            self.mouse = (x, y);
            if let Some(g) = self.shown.as_mut().and_then(|s| s.grid.as_mut()) {
                g.mouse = if matches!(e.kind, PointerEventKind::Leave { .. }) { None } else { Some((x, y)) };
                // (Come up under it, it says nothing yet.)
                g.mouse_moved |= !matches!(e.kind, PointerEventKind::Axis { .. } | PointerEventKind::Enter { .. });
            }
            match e.kind {
                // The wheel goes along the row, in the grid from desk to
                // desk; the middle button throws a card away.
                PointerEventKind::Axis { vertical, horizontal, source, .. } if source == Some(wl_pointer::AxisSource::Finger) && self.is_map() => {
                    let off = (vertical.stop || horizontal.stop) && vertical.absolute == 0.0 && horizontal.absolute == 0.0;
                    if off { self.map_rest() } else { self.map_pull(-horizontal.absolute as f32, -vertical.absolute as f32, true) }
                }
                PointerEventKind::Axis { vertical, horizontal, .. } => {
                    let by = |a: &smithay_client_toolkit::seat::pointer::AxisScroll| match (a.value120, a.discrete) {
                        (0, 0) => a.absolute,
                        (0, d) => d as f64 * 10.0,
                        (v, _) => v as f64 / 12.0,
                    };
                    if self.hand && self.is_map() || self.over_map(y) {
                        self.wheeled = 0.0;
                        self.map_wheel(by(&vertical) as f32 / 10.0, (x, y));
                        continue;
                    }
                    self.wheeled += by(&vertical) + by(&horizontal);
                    if self.wheeled.abs() >= 10.0 {
                        let on = std::mem::take(&mut self.wheeled) > 0.0;
                        if self.is_grid() {
                            let b = if on { Btn::R1 } else { Btn::L1 };
                            self.grid_input(b, true);
                            self.grid_input(b, false);
                        } else {
                            let b = if on { Btn::Right } else { Btn::Left };
                            self.input(b, true);
                            self.input(b, false);
                        }
                    }
                }
                PointerEventKind::Press { button: BTN_MIDDLE, .. } if self.is_grid() => self.grid_middle(x, y),
                PointerEventKind::Press { button: BTN_MIDDLE, .. } => {
                    let on = self.card_at(x, y);
                    if let (Some(i), Some(s)) = (on, &mut self.shown)
                        && s.throw.is_none()
                        && matches!(s.phase, Phase::Opening(_) | Phase::Browsing)
                    {
                        s.sel = i;
                        self.input(Btn::Y, true);
                    }
                }
                PointerEventKind::Press { button: BTN_LEFT, .. } => self.touch_down(MOUSE, x, y),
                PointerEventKind::Motion { .. } => self.touch_move(MOUSE, x, y),
                PointerEventKind::Release { button: BTN_LEFT, .. } => self.touch_up(MOUSE),
                _ => {}
            }
        }
    }
}

impl SeatHandler for Ui {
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

impl ProvidesRegistryState for Ui {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_seat!(Ui);
delegate_touch!(Ui);
delegate_pointer!(Ui);
delegate_keyboard!(Ui);

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Ui {
    fn event(
        ui: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            ui.scale = scale as f64 / 120.0;
            ui.resize();
        }
    }
}

delegate_noop!(Ui: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Ui: ignore wp_viewporter::WpViewporter);
delegate_noop!(Ui: ignore wp_viewport::WpViewport);
delegate_compositor!(Ui);
delegate_output!(Ui);
delegate_layer!(Ui);
delegate_registry!(Ui);

pub(crate) fn init_egl(conn: &Connection) -> Result<Gl, String> {
    let e = egl::Instance::new(egl::Static);
    const PLATFORM_WAYLAND: egl::Enum = 0x31D8;
    let display = unsafe { e.get_platform_display(PLATFORM_WAYLAND, conn.backend().display_ptr() as *mut _, &[egl::ATTRIB_NONE]) }
        .map_err(|err| format!("EGL display: {err}"))?;
    e.initialize(display).map_err(|err| format!("eglInitialize: {err}"))?;
    e.bind_api(egl::OPENGL_ES_API).map_err(|err| err.to_string())?;
    let attrs = [
        egl::SURFACE_TYPE,
        egl::WINDOW_BIT,
        egl::RENDERABLE_TYPE,
        egl::OPENGL_ES3_BIT,
        egl::RED_SIZE,
        8,
        egl::GREEN_SIZE,
        8,
        egl::BLUE_SIZE,
        8,
        egl::ALPHA_SIZE,
        8,
        egl::NONE,
    ];
    let config = e
        .choose_first_config(display, &attrs)
        .map_err(|err| err.to_string())?
        .ok_or("no EGL config")?;
    let context = e
        .create_context(display, config, None, &[egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE])
        .map_err(|err| format!("eglCreateContext: {err}"))?;
    e.make_current(display, None, None, Some(context)).map_err(|err| err.to_string())?;
    let gl = unsafe { glow::Context::from_loader_function(|s| e.get_proc_address(s).map_or(std::ptr::null(), |f| f as *const _)) };
    Ok(Gl { egl: e, display, config, context, gl: Arc::new(gl) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingers_pull() {
        let mut p = Pull::new(1.0);
        p.go(-150.0);
        assert!((p.at(4) - 1.5).abs() < 0.001);
        p.go(-900.0);
        // Past the last it gives a little, and comes back to it.
        assert!(p.at(4) > 3.0 && p.at(4) < 4.0);
        assert_eq!(p.rest(4), 3);
        let mut p = Pull::new(1.0);
        p.go(60.0);
        p.last = Instant::now() - Duration::from_millis(200);
        assert_eq!(p.rest(4), 1);
        assert_eq!(Pull::new(0.0).rest(0), 0);
    }
}
