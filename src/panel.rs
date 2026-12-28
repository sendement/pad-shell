//! The control panel: a sheet at the side of the screen, sections along
//! its outer edge. Quick: Wi-Fi and Bluetooth tiles that unfold into
//! lists, sliders, where the sound goes, the shell's own switches. Power:
//! what the machine's limits are.
//!
//! Menu (or the corner button) takes it to the middle of the screen as a
//! window: sections by name at the left, and the rest of the settings too
//! (`settings.rs`).
//!
//! Drawn here (egui, its own thread and Wayland connection); what it shows
//! and does is in `quick.rs`, the shell's actions are done by the daemon.

use crate::bar::{self, PadMode};
use crate::dash::{self, Foot, Side};
use crate::dockedit::{self, Editor};
use crate::edge::{self, Corners};
use crate::chord::{Action, Btn};
use crate::icons::{Pic, Textures};
use crate::sfx::{self, Sound};
use crate::{load, media, notes, off, today, tray};
use crate::tune;
use crate::quick::{Do, Flip, Level, Levels, List, Net, News, Quick, Row};
use crate::osk::Typed;
use crate::osk::vk::{CTRL, Special};
use crate::dummy::Look as Drawn;
use crate::settings::{self, Answer, Ask, Did, Edit, Kind, Line, Pages, Part};
use crate::switcher::{Gl, init_egl};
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
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_touch, registry_handlers,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

#[derive(Debug, Clone)]
pub struct Open {
    pub output: String,
    /// The shell's zoom there.
    pub ui: f32,
    /// At the left edge, not the right.
    pub left: bool,
    /// Straight to this section (its page).
    pub at: Option<&'static str>,
    /// As the window at once.
    pub win: bool,
    /// Pulled out by fingers on the touchpad, so far already (px).
    pub pull: Option<f32>,
}

/// So far on the touchpad (px) for all of the sheet.
const PULL: f32 = 260.0;
/// Let go, it goes on for as long as this at the same speed (s).
const FLICK: f32 = 0.15;
/// So much of the way, and it goes the rest by itself.
const ENOUGH: f32 = 0.3;

/// Fingers on the touchpad move the sheet: how much of it was out, and since.
struct Pulled {
    from: f32,
    by: f32,
    v: f32,
    last: Instant,
}

impl Pulled {
    fn new(from: f32, by: f32) -> Pulled {
        Pulled { from, by, v: 0.0, last: Instant::now() }
    }

    fn go(&mut self, d: f32) {
        // No further than it goes, or the way back would begin late.
        self.by = (self.by + d).clamp(-self.from, 1.0 - self.from);
        let dt = self.last.elapsed().as_secs_f32();
        self.last = Instant::now();
        if dt > 0.0005 {
            self.v += (d / dt - self.v) * (dt / 0.05).min(1.0);
        }
    }

    fn at(&self) -> f32 {
        (self.from + self.by).clamp(0.0, 1.0)
    }

    /// Let go now: does it stay out?
    fn stays(&self) -> bool {
        let v = if self.last.elapsed() > Duration::from_millis(80) { 0.0 } else { self.v };
        let by = self.by + v * FLICK;
        if self.from >= 0.5 { by > -ENOUGH } else { by > ENOUGH }
    }
}

/// How much of a window, the fingers `scale` as far apart as at first.
fn spread(from: f32, scale: f32) -> f32 {
    if from < 0.5 { ((scale - 1.0) / 0.8).clamp(0.0, 1.0) } else { (1.0 - (1.0 - scale) / 0.45).clamp(0.0, 1.0) }
}

#[derive(Debug, Clone)]
pub enum Cmd {
    /// The virtual finger hovers over it.
    Hover(crate::hover::Hover),
    Open(Open),
    /// To this section, if it is up.
    At(&'static str),
    /// The same, but put away if it is there already; "": the window.
    Again(&'static str),
    Close,
    /// Fingers on the touchpad.
    Fingers(crate::swipes::Panel),
    Input(Btn, bool),
    News(News),
    Page(Answer),
    /// The notifications or the tray changed.
    Own,
    /// The pad's button while a chord is chosen; none: let it be.
    Caught(Option<Btn>),
    /// From the shell's keyboard, asked for by `Reply::Keyboard`.
    Typed(Typed),
    Pasted(String),
    /// Show the password or hide it.
    Peek,
    /// The keyboard was put away: never mind.
    Untype,
    /// Drawn again (the magnifier wants its picture).
    Redraw,
}

#[derive(Debug)]
pub enum Reply {
    /// Gone; something to do after it, if chosen.
    Closed(Option<Action>),
    /// Our field wants the keyboard, or is done with it.
    Keyboard(bool),
    /// A chord is being chosen: the pad's buttons as they are
    /// (`Cmd::Caught`), or no more.
    Catch(bool),
}

/// A thing on the panel that can be chosen.
#[derive(Debug, Clone, PartialEq)]
enum W {
    Section(usize),
    Wifi,
    Bluetooth,
    Slider(Level),
    /// The picture by a slider (touch only): sound on and off.
    Mute(Level),
    Output,
    Do(Action),
    Flip(Flip),
    /// To a section of the window.
    Jump(&'static str),
    /// The switch at the top of an unfolded list.
    Switch(List),
    Row(String),
    /// Out to the window and back to the side.
    Expand,
    /// The window's own: close, back a page, a line of a page ("" when it
    /// has none to choose), a slider's groove (touch only).
    Shut,
    Back,
    Line(String),
    Track(String),
    Peek,
    /// The search field over the sections, and what it found.
    Search,
    Found(usize),
    /// A button of a player or the calendar: what, and whose.
    Bit(&'static str, String),
}

/// The search field's id as it is typed into.
const FIND: &str = "find";
/// Its height, and a line of what it found.
const FIND_H: f32 = 40.0;
const FOUND_H: f32 = 52.0;
/// The list of sections' own back.
const NAV_BACK: (u8, u8, u8) = (24, 26, 34);

/// A line of some page, as the search knows it.
#[derive(Debug, Clone)]
struct Found {
    page: String,
    /// The section it is under (the page itself, or the one leading to it).
    section: String,
    title: String,
    head: String,
    label: String,
    hint: String,
    words: String,
    /// The line's key on its page; "" for the section itself.
    key: String,
}

/// What these keys type in the Russian layout.
fn russian(s: &str) -> String {
    const EN: &str = "`qwertyuiop[]asdfghjkl;'zxcvbnm,.";
    const RU: &str = "ёйцукенгшщзхъфывапролджэячсмитьбю";
    s.to_lowercase().chars().map(|c| EN.find(c).and_then(|i| RU.chars().nth(i)).unwrap_or(c)).collect()
}

/// What fits these words: sections first, then lines by how well.
fn find(query: &str, index: &[Found], parts: &[Part]) -> Vec<Found> {
    // Words people say that the pages put otherwise.
    const ALIASES: [(&str, &str); 8] = [
        ("блюр", "размы"),
        ("blur", "размы"),
        ("тдп", "tdp"),
        ("вайфай", "wi-fi"),
        ("wifi", "wi-fi"),
        ("блютуз", "bluetooth"),
        ("пароль", "пароль"),
        ("рамк", "скругл"),
    ];
    let words: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(|w| ALIASES.iter().find(|(a, _)| a.starts_with(w) && w.chars().count() >= 3).map_or(w, |(_, to)| to).to_owned())
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    let has = |t: &str| {
        let t = t.to_lowercase();
        words.iter().all(|w| t.contains(w.as_str()))
    };
    let starts = |t: &str| {
        let t = t.to_lowercase();
        t.starts_with(words[0].as_str()) || t.split(|c: char| !c.is_alphanumeric()).any(|x| x.starts_with(words[0].as_str()))
    };
    let mut out: Vec<(u8, Found)> = Vec::new();
    for p in parts.iter().filter(|p| has(&p.label)) {
        let f = Found { page: p.page.clone(), section: p.page.clone(), title: p.label.clone(), head: String::new(), label: p.label.clone(),
                        hint: String::new(), words: String::new(), key: String::new() };
        out.push((0, f));
    }
    for f in index {
        let rank = match () {
            _ if has(&f.label) && starts(&f.label) => 1,
            _ if has(&f.label) => 2,
            _ if has(&format!("{} {} {}", f.title, f.head, f.label)) => 3,
            _ if has(&format!("{} {} {} {}", f.title, f.label, f.hint, f.words)) => 4,
            _ => continue,
        };
        out.push((rank, f.clone()));
    }
    out.sort_by_key(|x| x.0);
    out.into_iter().map(|x| x.1).take(60).collect()
}

/// Drawn here; the pages of `settings.rs` come after it: the first of them
/// (power) at the side too, all in the window.
const SECTIONS: usize = 1;
const AT_SIDE: usize = 8;
/// The way to the middle of the screen and back.
const MORPH: f32 = 0.34;
pub const SLIDE: f32 = 0.2;
const UNFOLD: f32 = 0.22;
const LONG: Duration = Duration::from_millis(450);
const REPEAT_FIRST: Duration = Duration::from_millis(350);
const REPEAT: Duration = Duration::from_millis(70);
/// What was set here is believed over the news for this long.
const OURS: Duration = Duration::from_millis(1500);
const OURS_NET: Duration = Duration::from_secs(5);
/// Touch id the mouse plays.
pub const MOUSE: i32 = i32::MIN;
pub const TAP: f32 = 12.0;
/// The second click of two, at most so long after the first.
const DOUBLE: Duration = Duration::from_millis(400);
pub const ROUND: f32 = 22.0;
/// The names of the sections drawn here.
const OWN: [&str; SECTIONS] = ["Быстрое"];

// Sizes, in points.
const WIDTH: f32 = 430.0;
/// All of the first section needs this much height: a bigger zoom gives way.
const HEIGHT: f32 = 548.0;
const RAIL: f32 = 58.0;
/// Room inside, and between tiles (as the theme sets it).
fn pad() -> f32 {
    crate::theme::get().room(16.0)
}
const TILE_H: f32 = 126.0;
fn gap() -> f32 {
    crate::theme::get().room(12.0)
}
const ROW_H: f32 = 48.0;
const SMALL_H: f32 = 60.0;
const LINE_H: f32 = 52.0;
/// The panel is made a little big for what else there is of the shell.
const MADE: f32 = 0.85;
/// The window at most, and its list of sections.
const WINDOW: Vec2 = Vec2::new(1080.0, 720.0);
const NAV: f32 = 236.0;
/// A section in the window's list, with the gap after it.
const NAV_H: f32 = 44.0;
const NAV_PAD: f32 = 12.0;
/// A group's name over its sections in the list.
const NAV_HEAD: f32 = 30.0;

/// Where section `i` is in the window's list (points from its top), the
/// groups' names counted.
fn nav_top(parts: &[Part], i: usize) -> f32 {
    let heads = (0..=i.saturating_sub(SECTIONS).min(parts.len().saturating_sub(1)))
        .take_while(|_| i >= SECTIONS)
        .filter(|&j| group_starts(parts, j))
        .count();
    NAV_PAD + i as f32 * NAV_H + heads as f32 * NAV_HEAD
}

/// Does a group begin at this part?
fn group_starts(parts: &[Part], j: usize) -> bool {
    let g = &parts[j].group;
    !g.is_empty() && (j == 0 || parts[j - 1].group != *g)
}
const LINE_GAP: f32 = 6.0;

pub const FG: Color32 = Color32::from_rgb(232, 234, 240);
pub const DIM: Color32 = Color32::from_rgb(160, 166, 180);
/// Rows and tiles: a little see-through too when the panels are.
pub fn boxed() -> Color32 {
    let t = crate::theme::get();
    // See-through for real on the blur, and lighter the more it is, so
    // that it still stands out of the panel under it.
    let g = t.panel_glass;
    let k = 1.0 - g;
    let mix = |a: f32, b: f32| (a + (b - a) * k) as u8;
    Color32::from_rgba_unmultiplied(mix(38.0, 74.0), mix(42.0, 80.0), mix(54.0, 100.0), (255.0 * (0.15 + 0.85 * g * g * g)) as u8)
}

/// The dim backdrop's alpha behind the panel at the side, and behind the
/// window: the most it has. The blur's rule tells the panel from it by
/// this (theme::apply_hypr).
pub const BACKDROP_SHEET: u8 = 70;
pub const BACKDROP_MOST: u8 = 100;
pub const ACCENT: Color32 = Color32::from_rgb(70, 120, 220);
pub const FOCUS: Color32 = Color32::from_rgb(150, 190, 255);
const BAD: Color32 = Color32::from_rgb(255, 120, 110);

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

struct Touch {
    id: i32,
    start: Pos2,
    /// Where it first came down (`start` moves on once it scrolls).
    from: Pos2,
    at: Pos2,
    since: Instant,
    on: Option<W>,
    /// Moved too far to be a tap, or already did its thing.
    spent: bool,
    /// Dragging a slider of a page.
    sliding: bool,
    scroll0: f32,
}

struct Shown {
    /// A real keyboard works it; the last thing done was by it.
    board: bool,
    keys: bool,
    /// The monitor.
    output: String,
    /// The shell's zoom, and the panel's own: less where it would not fit.
    zoom: f32,
    ui: f32,
    /// How much of the shell's zoom is its own.
    own: f32,
    left: bool,
    section: usize,
    focus: W,
    /// The pad was used last: show where it is.
    pad: bool,
    since: Instant,
    closing: Option<(Instant, Option<Action>)>,
    /// Fingers on the touchpad hold it; how much was out when it was let go.
    pull: Option<Pulled>,
    out_from: f32,
    /// They spread it or fold it: from the sheet (0) or the window (1), and
    /// how much of a window it is now.
    pinch: Option<(f32, f32)>,
    /// The unfolded list, since when, and whether it is folding up.
    list: Option<(List, Instant, bool)>,
    /// What can be chosen, as last drawn.
    hits: Vec<(Rect, W)>,
    /// Where rows may be touched, and how tall all of them are.
    view: Option<(Rect, f32)>,
    held: Option<(Btn, Instant)>,
    touch: Option<Touch>,
    /// The dock's items are being placed, instead of the panel.
    editor: Option<Editor>,
    /// The card the mouse clicked last, when and where: a second click
    /// there opens it (the card may have moved from under it meanwhile).
    clicked: Option<(String, Instant, Pos2)>,
    scroll: f32,
    scroll_to: f32,
    /// The window's list of sections: where it is, where to, where drawn and
    /// how tall all of it is; the section last brought in sight, and whether
    /// the pad was on it.
    nav: f32,
    nav_to: f32,
    nav_view: Option<(Rect, f32)>,
    nav_at: Option<(usize, bool)>,
    say: Option<(String, bool, Instant)>,
    /// The row worked on.
    busy: Option<String>,
    last: Instant,
    /// The window, not the sheet; since when, and how far it was then.
    win: bool,
    win_since: Instant,
    win_from: f32,
    /// Pages opened from the section's own (a network).
    stack: Vec<String>,
    /// The choice whose options are shown.
    choice: Option<String>,
    /// The monitor chosen in the picture of them.
    screen: Option<String>,
    /// A button that asks first, pressed once.
    armed: Option<(String, Instant)>,
    /// Read the page again then.
    refresh: Option<Instant>,
    /// Lines as last drawn: key, top, height, can be chosen.
    tops: Vec<(String, f32, f32, bool)>,
    tracks: HashMap<String, Rect>,
    /// The pictures that are of a pad.
    pads: std::collections::HashSet<String>,
    /// Which of the tracks are graphs.
    curves: std::collections::HashSet<String>,
    /// Bring the chosen line in sight at the next drawing.
    chase: bool,
    /// The buttons of a picture, by their keys, as last drawn; the picture
    /// walked last, so that the list goes along with it; and where a page
    /// was opened from, if from a picture.
    spots: Vec<(String, Rect)>,
    along: bool,
    came: Option<(String, String)>,
    /// On a graph: the point chosen, whether the pad moves it, and the one
    /// a finger holds.
    point: usize,
    grab: bool,
    drag: Option<usize>,
    /// Where the mouse is.
    hover: Option<Pos2>,
    edit: Option<Edit>,
    catch: Option<Catch>,
    /// Searched for, and found: the one chosen last.
    query: String,
    found: Vec<Found>,
    found_at: usize,
    /// What was typed last, to mend rather than type anew: page, id, text.
    tried: Option<(String, String, String)>,
}

/// A chord waited for: the page and the line it is for, since when.
struct Catch {
    page: String,
    id: String,
    since: Instant,
    /// The keyboard's: the keys held, and the chord they made; it counts
    /// once they are let go, or the release would be another's.
    keys: Vec<u32>,
    got: Option<String>,
}

/// Before a picture's key: a button of it is waited for, not a chord.
const SEEK: &str = "seek:";

/// How long a chord is waited for (Hyprland's side lets go a bit later).
const CATCH: Duration = Duration::from_secs(10);

/// What the panel looks like, for its sounds.
#[derive(Clone, PartialEq)]
struct Look {
    closing: bool,
    win: bool,
    section: usize,
    deep: usize,
    open: bool,
    armed: bool,
    focus: W,
}

/// The frames of one motion.
struct Pace {
    moving: bool,
    since: Instant,
    last: Instant,
    frames: u32,
    worst: Duration,
    /// Spent on them by us, not the compositor.
    ours: Duration,
}

struct Panel {
    pace: Pace,
    look: Option<Look>,
    /// What to sound this time round; something was pressed, or moved, by
    /// hand.
    snd: Option<Sound>,
    pressed: bool,
    moved: bool,
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    arrow: crate::arrow::Arrow,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    mods: Modifiers,
    /// The minute the clock was drawn at.
    minute: u64,
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    reply: UnboundedSender<Reply>,
    /// To ourselves, from helpers.
    me: channel::Sender<Cmd>,
    quick: Quick,
    levels: Levels,
    net: Net,
    /// Set here lately: level, and Wi-Fi / Bluetooth.
    ours: Vec<(Level, Instant)>,
    ours_flip: Option<Instant>,
    ours_wifi: Option<Instant>,
    ours_bluetooth: Option<Instant>,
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
    pages: Pages,
    parts: Vec<Part>,
    /// A section asked for before they were read.
    meant: Option<String>,
    /// Pages as last read.
    read: HashMap<String, Value>,
    /// Every line of every page, to search.
    index: Vec<Found>,
    /// Set here lately: page, id, value.
    set: Vec<(String, String, Value, Instant)>,
    pics: Textures,
}

pub fn spawn(reply: UnboundedSender<Reply>) -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    {
        let tx = tx.clone();
        crate::hover::sink(&["pad-shell-panel"], move |h| {
            let _ = tx.send(Cmd::Hover(h));
        });
    }
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    let news = tx.clone();
    let quick = Quick::new(move |n| {
        let _ = news.send(Cmd::News(n));
    })?;
    let own = std::sync::Mutex::new(tx.clone());
    let own2 = std::sync::Mutex::new(tx.clone());
    let poke = |t: &std::sync::Mutex<channel::Sender<Cmd>>| {
        let _ = t.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Own);
    };
    notes::hear(move |_| poke(&own));
    tray::hear(move || poke(&own2));
    let (own3, own4) = (std::sync::Mutex::new(tx.clone()), std::sync::Mutex::new(tx.clone()));
    media::hear(move || poke(&own3));
    load::hear(move || poke(&own4));
    let own5 = std::sync::Mutex::new(tx.clone());
    crate::wall::hear(move || {
        let _ = own5.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Redraw);
    });
    let me = tx.clone();
    let answers = tx.clone();
    let again = std::sync::Mutex::new(tx.clone());
    crate::peek::register(move || {
        let _ = again.lock().unwrap_or_else(|e| e.into_inner()).send(Cmd::Redraw);
    });
    let pages = Pages::new(move |a| {
        let _ = answers.send(Cmd::Page(a));
    })?;
    std::thread::Builder::new().name("panel".into()).spawn(move || {
        if let Err(e) = run(rx, reply, me, quick, pages, &ok_tx) {
            log::error!("panel: {e:#}");
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()??;
    Ok(tx)
}

fn run(
    rx: channel::Channel<Cmd>,
    reply: UnboundedSender<Reply>,
    me: channel::Sender<Cmd>,
    quick: Quick,
    pages: Pages,
    ok: &std::sync::mpsc::Sender<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Panel>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let painter = egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok();
    let mut p = Panel {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        touch: None,
        pointer: None,
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        keyboard: None,
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        gl,
        painter,
        ctx: crate::osk::fonted(),
        reply,
        me,
        quick,
        levels: Levels::default(),
        net: Net::default(),
        ours: Vec::new(),
        ours_flip: None,
        ours_wifi: None,
        ours_bluetooth: None,
        layer: None,
        viewport: None,
        frac: None,
        egl_window: None,
        egl_surface: None,
        size: (0, 0),
        scale: 1.0,
        configured: false,
        frame_pending: false,
        pace: Pace { moving: false, since: Instant::now(), last: Instant::now(), frames: 0, worst: Duration::ZERO, ours: Duration::ZERO },
        look: None,
        snd: None,
        pressed: false,
        moved: false,
        dirty: false,
        shown: None,
        pages,
        parts: ordered(Vec::new()),
        meant: None,
        mods: Modifiers::default(),
        minute: 0,
        pics: Textures::default(),
        read: HashMap::new(),
        index: Vec::new(),
        set: Vec::new(),
    };
    let mut event_loop = EventLoop::<Panel>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, p: &mut Panel| {
            if let channel::Event::Msg(cmd) = ev {
                p.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        let wait = match &p.shown {
            None => None,
            Some(s) if s.moving() => Some(Duration::from_millis(4)),
            // A held button or finger is waited on.
            Some(s) if s.held.is_some() || s.touch.is_some() => Some(Duration::from_millis(15)),
            Some(_) => Some(Duration::from_millis(250)),
        };
        event_loop.dispatch(wait, &mut p)?;
        p.step();
        p.sounds();
        p.render(&qh);
        let _ = conn.flush();
    }
}

impl Shown {
    /// Something is in motion: every frame is drawn.
    fn moving(&self) -> bool {
        self.since.elapsed().as_secs_f32() < SLIDE + 0.05
            || self.closing.is_some()
            || self.pull.is_some()
            || self.pinch.is_some()
            || self.list.is_some_and(|(_, t, _)| t.elapsed().as_secs_f32() < UNFOLD + 0.05)
            || (self.scroll - self.scroll_to).abs() > 0.5
            || (self.nav - self.nav_to).abs() > 0.5
            || self.busy.is_some()
            || self.win_since.elapsed().as_secs_f32() < MORPH + 0.05
            || self.editor.as_ref().is_some_and(Editor::moving)
    }

    /// How much of the sheet is out.
    fn out(&self) -> f32 {
        match (&self.closing, &self.pull) {
            (Some((t, _)), _) => self.out_from * (1.0 - ease(t.elapsed().as_secs_f32() / self.slide())),
            (None, Some(p)) if !self.win => p.at(),
            _ => self.out_from + (1.0 - self.out_from) * ease(self.since.elapsed().as_secs_f32() / SLIDE),
        }
    }

    /// How much of a window it is: 0 the sheet, 1 the window.
    fn morph(&self) -> f32 {
        if let Some((_, m)) = self.pinch {
            return m;
        }
        let to = if self.win { 1.0 } else { 0.0 };
        let t = (self.win_since.elapsed().as_secs_f32() / MORPH).clamp(0.0, 1.0);
        // Slow at both ends: it goes a long way.
        self.win_from + (to - self.win_from) * t * t * (3.0 - 2.0 * t)
    }

    fn turn(&mut self, win: bool) {
        self.win_from = self.morph();
        self.win_since = Instant::now();
        self.win = win;
        WHERE.store(if win { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
        self.nav_view = None;
        self.nav_at = None;
    }

    /// Sliding away takes longer from the middle of the screen.
    fn slide(&self) -> f32 {
        if self.closing.is_some() && self.win_from > 0.0 { MORPH } else { SLIDE }
    }

    /// Back to the list on the left: what was found, or the sections.
    fn to_list(&mut self) -> W {
        if self.query.is_empty() || self.found.is_empty() {
            W::Section(self.section)
        } else {
            W::Found(self.found_at.min(self.found.len() - 1))
        }
    }

    /// The list that is open (not folding up).
    fn open_list(&self) -> Option<List> {
        self.list.filter(|l| !l.2).map(|l| l.0)
    }

    /// Move the focus that way: the nearest thing there, those in line
    /// with it first.
    fn go(&mut self, b: Btn) {
        let win = self.win;
        let Some(from) = self.hits.iter().find(|h| h.1 == self.focus).map(|h| h.0) else {
            if let Some(h) = self.hits.iter().find(|h| reachable(&h.1, win)) {
                self.focus = h.1.clone();
            }
            return;
        };
        if let Some(w) = toward(&self.hits, from, b, |w| reachable(w, win)) {
            self.focus = w.clone();
        }
    }
}

/// The nearest of these that way from `from`, those in line with it first.
pub fn toward<T>(hits: &[(Rect, T)], from: Rect, b: Btn, ok: impl Fn(&T) -> bool) -> Option<&T> {
    let score = |r: &Rect| {
        let d = r.center() - from.center();
        let (along, side, overlap) = match b {
            Btn::Up => (-d.y, d.x.abs(), r.right() > from.left() && r.left() < from.right()),
            Btn::Down => (d.y, d.x.abs(), r.right() > from.left() && r.left() < from.right()),
            Btn::Left => (-d.x, d.y.abs(), r.bottom() > from.top() && r.top() < from.bottom()),
            _ => (d.x, d.y.abs(), r.bottom() > from.top() && r.top() < from.bottom()),
        };
        // Sideways only within the line: no jumping to other rows.
        let ok = along > 4.0 && (overlap || matches!(b, Btn::Up | Btn::Down));
        ok.then_some(along + side * if overlap { 0.05 } else { 2.0 })
    };
    let best = hits.iter().filter(|h| ok(&h.1)).filter_map(|h| score(&h.0).map(|s| (s, h))).min_by(|a, b| a.0.total_cmp(&b.0));
    best.map(|(_, h)| &h.1)
}

/// Where what a tile does is set up: the section, a page of it.
fn settings_of(w: &W) -> Option<(&'static str, Option<&'static str>)> {
    Some(match w {
        W::Wifi => ("wifi", None),
        W::Bluetooth => ("bluetooth", None),
        W::Slider(Level::Brightness) | W::Flip(Flip::Hz | Flip::Vrr) => ("screen", None),
        W::Do(Action::PointerMode) | W::Flip(Flip::Gestures) => ("finger", None),
        W::Do(Action::Desk) => ("finger", Some("desk")),
        W::Do(Action::ProfileToggle) => ("windows", None),
        W::Flip(Flip::Lights) => (crate::lights::PAGE, None),
        W::Flip(Flip::Saver) => (crate::saver::PAGE, None),
        W::Flip(Flip::Keyboard) => ("keyboard", None),
        W::Flip(Flip::Frames) => ("power", Some(crate::frames::PAGE)),
        W::Flip(Flip::Hud) => ("hud", None),
        W::Jump(page) => (page, None),
        _ => return None,
    })
}

/// What the buttons do on the first section's tiles.
fn tile_words(w: &W) -> &'static str {
    match w {
        W::Wifi | W::Bluetooth => "A вкл/выкл    Y раскрыть    X настройки",
        W::Output => "A раскрыть",
        W::Slider(Level::Brightness) => "◀ ▶ изменить    X настройки",
        W::Slider(_) => "◀ ▶ изменить    A без звука",
        W::Jump(_) => "A открыть",
        w if settings_of(w).is_some() => "A вкл/выкл    X настройки",
        _ => "A выбрать",
    }
}

/// Can the pad walk onto it? (Sections are LB/RB's, and the window's are
/// walked by `steer`.)
fn reachable(w: &W, win: bool) -> bool {
    !matches!(w, W::Section(_) | W::Mute(_) | W::Shut | W::Back | W::Track(_) | W::Peek | W::Search | W::Found(_) | W::Bit(..)) && !(win && *w == W::Expand)
}

impl Panel {
    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Panel>) {
        self.dirty = true;
        match cmd {
            Cmd::Hover(h) => self.hovered(h),
            Cmd::Open(o) => self.open(o, qh),
            Cmd::Redraw => {}
            Cmd::At(page) => self.go(page),
            Cmd::Again(page) => {
                let Some(s) = &self.shown else { return };
                if s.editor.is_some() && page == bar::EDIT {
                    return self.edited(dockedit::Did::Close);
                }
                let here = if page.is_empty() { s.win } else { s.stack.is_empty() && page_of(s, &self.parts).as_deref() == Some(page) };
                match page {
                    _ if here => self.close(None),
                    "" => self.window(true),
                    _ => self.go(page),
                }
            }
            Cmd::Close => self.close(None),
            Cmd::Fingers(f) => self.fingers(f),
            Cmd::Input(b, down) => {
                if let Some(s) = &mut self.shown {
                    s.keys = false;
                }
                self.input(b, down)
            }
            Cmd::News(n) => self.news(n),
            Cmd::Page(a) => self.answer(a),
            Cmd::Own => {
                // There was nothing to choose but the settings: the new one.
                if let Some(s) = &mut self.shown
                    && s.focus == W::Line("link:notes_set".into())
                    && s.tops.iter().filter(|t| t.3).count() == 1
                {
                    s.focus = W::Line(String::new());
                }
                self.settle();
            }
            Cmd::Typed(t) => self.typed(t),
            Cmd::Caught(b) => self.caught(b),
            Cmd::Pasted(t) => {
                if let Some(s) = &mut self.shown
                    && let Some(e) = &mut s.edit
                {
                    e.insert(&t);
                    if t.is_empty() {
                        s.say = Some(("Нечего вставить (нужен ещё пакет wl-clipboard)".into(), false, Instant::now()));
                    }
                }
                self.refind();
            }
            Cmd::Peek => self.press(W::Peek),
            Cmd::Untype => {
                if let Some(s) = &mut self.shown {
                    s.edit = None;
                }
                self.board(true);
            }
        }
    }

    fn news(&mut self, n: News) {
        match n {
            News::Levels(mut l) => {
                self.ours.retain(|(_, t)| t.elapsed() < OURS);
                for (which, _) in &self.ours {
                    match which {
                        Level::Brightness => l.brightness = self.levels.brightness,
                        Level::Speaker => l.speaker = self.levels.speaker,
                        Level::Mic => l.mic = self.levels.mic,
                    }
                }
                if self.ours_flip.is_some_and(|t| t.elapsed() < OURS) {
                    l.flips = self.levels.flips;
                }
                self.levels = l;
            }
            News::Net(mut n) => {
                if self.ours_wifi.is_some_and(|t| t.elapsed() < OURS_NET) && n.wifi != self.net.wifi {
                    n.wifi = self.net.wifi;
                }
                if self.ours_bluetooth.is_some_and(|t| t.elapsed() < OURS_NET) && n.bluetooth != self.net.bluetooth {
                    n.bluetooth = self.net.bluetooth;
                }
                self.net = n;
            }
            News::Say(text, bad) => {
                if bad {
                    log::warn!("panel: {text}");
                    // What we showed ahead of time may not have happened.
                    self.ours.clear();
                    self.ours_flip = None;
                    self.ours_wifi = None;
                    self.ours_bluetooth = None;
                }
                if let Some(s) = &mut self.shown {
                    s.say = Some((text, bad, Instant::now()));
                }
            }
            News::Done => {
                if let Some(s) = &mut self.shown {
                    s.busy = None;
                }
            }
        }
    }

    fn open(&mut self, o: Open, qh: &QueueHandle<Panel>) {
        if self.shown.is_some() {
            return;
        }
        let output = self
            .outputs
            .outputs()
            .find(|w| self.outputs.info(w).and_then(|i| i.name.clone()).as_deref() == Some(o.output.as_str()));
        let surface = self.compositor.create_surface(qh);
        let layer = self
            .layer_shell
            .create_layer_surface(qh, surface.clone(), Layer::Overlay, Some("pad-shell-panel"), output.as_ref());
        // The whole monitor, the bar too (dimmed and blurred with the
        // rest; the sheet keeps clear of it): a touch beside the sheet
        // closes it.
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        // The keyboard works it too; a game would lose the focus.
        let board = crate::docks::takes_keys();
        layer.set_keyboard_interactivity(if board { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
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
        let cfg = crate::config::Config::load();
        // `o.ui` is the screen's; with a size of its own it has another base.
        let base = crate::screen::named(&o.output).map_or(o.ui, |m| m.ui(&cfg, "panel_size"));
        let own = MADE * cfg.size_of("panel_size").clamp(0.5, 2.0) * base / o.ui.max(0.1);
        self.shown = Some(Shown {
            output: o.output.clone(),
            zoom: o.ui * own,
            ui: (o.ui * own).max(0.1),
            own,
            left: o.left,
            section: 0,
            focus: W::Wifi,
            pad: false,
            since: Instant::now(),
            closing: None,
            pull: o.pull.map(|d| Pulled::new(0.0, d / PULL)),
            out_from: 0.0,
            pinch: None,
            list: None,
            hits: Vec::new(),
            view: None,
            held: None,
            touch: None,
            editor: None,
            scroll: 0.0,
            scroll_to: 0.0,
            nav: 0.0,
            nav_to: 0.0,
            nav_view: None,
            nav_at: None,
            say: None,
            busy: None,
            last: Instant::now(),
            win: false,
            win_since: Instant::now() - Duration::from_secs(1),
            win_from: 0.0,
            stack: Vec::new(),
            choice: None,
            screen: None,
            clicked: None,
            armed: None,
            refresh: None,
            tops: Vec::new(),
            tracks: HashMap::new(),
            pads: Default::default(),
            curves: Default::default(),
            chase: false,
            spots: Vec::new(),
            along: false,
            came: None,
            point: 0,
            grab: false,
            drag: None,
            hover: None,
            edit: None,
            board,
            keys: false,
            catch: None,
            tried: None,
            query: String::new(),
            found: Vec::new(),
            found_at: 0,
        });
        WHERE.store(1, std::sync::atomic::Ordering::Relaxed);
        *SIDE.lock().unwrap_or_else(|e| e.into_inner()) = Some((o.output.clone(), o.left, (WIDTH + margin() * 2.0) * o.ui));
        // One just came: to it.
        if let Some(page) = o.at.or(notes::fresh().then_some(notes::PAGE)) {
            self.go(page);
        }
        today::turn(0);
        if o.win {
            self.window(true);
        }
        self.quick.send(Do::Open(true));
        // For the window's list of sections, should it be wanted, and
        // everything there is to search.
        self.pages.ask(Ask::Page("main".into()));
        self.pages.ask(Ask::Page("find".into()));
    }

    /// Slide away, then say so (and what to do after).
    fn close(&mut self, then: Option<Action>) {
        self.meant = None;
        self.uncatch();
        if let Some(s) = &mut self.shown
            && s.closing.is_none()
        {
            s.out_from = s.out();
            s.pull = None;
            // A window goes by the side it came from.
            s.turn(false);
            s.pinch = None;
            s.edit = None;
            s.closing = Some((Instant::now(), then));
            s.board = false;
            s.held = None;
            s.touch = None;
            self.quick.send(Do::Open(false));
            self.looked();
            // Windows cannot be given the focus till it lets go.
            self.board(false);
        }
    }

    fn gone(&mut self) {
        WHERE.store(0, std::sync::atomic::Ordering::Relaxed);
        crate::bar::cover(None);
        dash::cover(None);
        self.uncatch();
        notes::watch(false);
        media::watch(false);
        load::watch(load::Watch::No);
        crate::peek::gone("pad-shell-panel");
        crate::stick::leave("panel");
        crate::glass::gone_all("panel");
        let then = self.shown.take().and_then(|s| s.closing).and_then(|c| c.1);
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
        self.quick.send(Do::Open(false));
        let _ = self.reply.send(Reply::Closed(then));
    }

    /// The dock's items to be placed: "page" is one of `bar::EDIT…`.
    fn edit_dock(&mut self, page: &str, alone: bool) {
        let game = match page {
            bar::EDIT_GAME => true,
            bar::EDIT_PC => false,
            _ => bar::state().1,
        };
        if let Some(s) = &mut self.shown {
            s.held = None;
            s.touch = None;
            s.editor = Some(Editor::new(game, alone, s.pad));
        }
    }

    /// What came of something done while placing them.
    fn edited(&mut self, did: dockedit::Did) {
        self.dirty = true;
        match did {
            dockedit::Did::Nothing => {}
            dockedit::Did::Sound(x) => self.snd = Some(x),
            dockedit::Did::Close => {
                let Some(s) = &mut self.shown else { return };
                s.held = None;
                // By itself it goes with the panel, else back to the page.
                if s.editor.as_ref().is_some_and(|e| e.alone) {
                    self.close(None);
                } else {
                    s.editor = None;
                    self.snd = Some(Sound::Out);
                    self.ask_page();
                }
            }
        }
    }

    fn input(&mut self, b: Btn, down: bool) {
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() {
            return;
        }
        if let Some(e) = &mut s.editor {
            s.pad = true;
            if !down {
                s.held.take_if(|h| h.0 == b);
                return;
            }
            s.held = matches!(b, Btn::Up | Btn::Down | Btn::Left | Btn::Right).then(|| (b, Instant::now() + REPEAT_FIRST));
            let did = e.button(b, false);
            return self.edited(did);
        }
        if !down {
            let was = s.held.take_if(|h| h.0 == b);
            // A does its thing on release: held, it unfolds (see `step`).
            if b == Btn::A && was.is_some() {
                let w = s.focus.clone();
                self.press(w);
                return;
            }
            // So does X on a notification: held, it clears them all.
            if b == Btn::X
                && was.is_some()
                && let W::Line(k) = &s.focus
                && let Some((id, _)) = notes::parse(k)
            {
                notes::act(notes::Do::Drop(id));
                self.snd = Some(Sound::Hide);
            }
            return;
        }
        s.pad = true;
        s.hover = None;
        match b {
            Btn::Up | Btn::Down | Btn::Left | Btn::Right => {
                s.held = Some((b, Instant::now() + REPEAT_FIRST));
                self.steer(b, false);
            }
            Btn::Start => {
                let win = !s.win;
                self.window(win);
            }
            Btn::A => s.held = Some((b, Instant::now() + LONG)),
            Btn::X if page_of(s, &self.parts).as_deref() == Some(notes::PAGE) => s.held = Some((b, Instant::now() + LONG)),
            Btn::Y | Btn::X if let W::Line(k) = &s.focus && let Some(bus) = k.strip_prefix("play:") => {
                media::act(bus, if b == Btn::Y { "ahead" } else { "back" });
            }
            Btn::X if let W::Line(k) = &s.focus && let Some((board, _)) = k.split_once('=') && s.pads.contains(board) => {
                let board = board.to_owned();
                self.seek(&board);
            }
            Btn::X if s.open_list().is_none() && let Some((page, sub)) = settings_of(&s.focus) => self.jump(page, sub),
            Btn::Y | Btn::X => {
                let w = s.focus.clone();
                self.unfold_or(w);
            }
            Btn::L1 | Btn::R1 => {
                let all = (SECTIONS + self.parts.len()).min(if s.win { usize::MAX } else { AT_SIDE });
                let n = if b == Btn::R1 { s.section + 1 } else { s.section + all - 1 } % all;
                self.section(n);
            }
            Btn::B if s.grab && matches!(&s.focus, W::Line(k) if s.curves.contains(k)) => {
                s.grab = false;
                self.snd = Some(Sound::Out);
            }
            Btn::B if s.open_list().is_some() => self.fold(),
            Btn::B if s.choice.is_some() => self.unchoose(),
            Btn::B if !s.stack.is_empty() => self.back(),
            // Out of the search: the sections again.
            Btn::B if s.win && matches!(s.focus, W::Search | W::Found(_)) && !s.query.is_empty() => {
                s.query.clear();
                s.focus = W::Search;
                self.refind();
            }
            Btn::B if s.win => match s.focus {
                W::Section(_) | W::Search => self.window(false),
                _ => s.focus = s.to_list(),
            },
            Btn::B => self.close(None),
            _ => {}
        }
    }

    /// Search again for what is typed (or was).
    fn refind(&mut self) {
        let Some(s) = &mut self.shown else { return };
        if let Some(e) = s.edit.as_ref().filter(|e| e.id == FIND) {
            s.query = e.text.clone();
        }
        s.found = find(&s.query, &self.index, &self.parts);
        // Nothing: typed in the other layout, perhaps.
        if s.found.is_empty() && s.query.is_ascii() {
            s.found = find(&russian(&s.query), &self.index, &self.parts);
        }
        s.found_at = s.found_at.min(s.found.len().saturating_sub(1));
        if let W::Found(i) = s.focus
            && i >= s.found.len()
        {
            s.focus = if s.found.is_empty() { W::Search } else { W::Found(s.found_at) };
        }
        s.nav_at = None;
        self.dirty = true;
    }

    /// To what was found: its section, the page, the line.
    fn pick(&mut self, i: usize) {
        let Some(f) = self.shown.as_ref().and_then(|s| s.found.get(i).cloned()) else { return };
        let Some(n) = self.parts.iter().position(|p| p.page == f.section) else { return };
        self.untype();
        self.section(SECTIONS + n);
        let Some(s) = &mut self.shown else { return };
        s.found_at = i;
        let deeper = f.page != f.section;
        if !s.stack.is_empty() || deeper {
            s.stack.clear();
            if deeper {
                s.stack.push(f.page.clone());
            }
            self.fresh();
        }
        if f.key.is_empty() {
            self.enter();
        } else if let Some(s) = &mut self.shown {
            s.focus = W::Line(f.key);
            s.chase = true;
        }
        self.pressed = true;
    }

    /// Out to the window, into this section (and a page of it).
    fn jump(&mut self, page: &str, sub: Option<&str>) {
        self.window(true);
        self.go(page);
        if let (Some(sub), Some(s)) = (sub, &mut self.shown) {
            s.stack.push(sub.to_owned());
            self.fresh();
        }
        self.enter();
        self.pressed = true;
    }

    fn go(&mut self, page: &str) {
        if matches!(page, bar::EDIT | bar::EDIT_PC | bar::EDIT_GAME) {
            // Over whatever is open; just opened for it, alone.
            let alone = self.shown.as_ref().is_some_and(|s| !s.win && !self.configured);
            return self.edit_dock(page, alone);
        }
        if let Some(i) = self.parts.iter().position(|p| p.page == page) {
            self.section(SECTIONS + i);
        } else if self.parts.iter().all(|p| p.group.is_empty()) {
            self.meant = Some(page.to_owned());
        }
    }

    fn section(&mut self, n: usize) {
        let Some(s) = &mut self.shown else { return };
        s.editor = None;
        if s.section == n {
            return;
        }
        self.looked();
        let Some(s) = &mut self.shown else { return };
        s.section = n;
        s.list = None;
        s.focus = if s.win { W::Section(n) } else { W::Wifi };
        let side = !s.win;
        s.stack.clear();
        self.fresh();
        if side {
            self.enter();
        }
        self.quick.send(Do::Look(None));
    }

    /// Sound what changed since the last time, whatever did it: the pad, a
    /// finger or the mouse.
    fn sounds(&mut self) {
        let now = self.shown.as_ref().map(|s| Look {
            closing: s.closing.is_some(),
            win: s.win,
            section: s.section,
            deep: s.stack.len(),
            open: s.choice.is_some() || s.open_list().is_some(),
            armed: s.armed.is_some(),
            focus: s.focus.clone(),
        });
        let (snd, pressed, moved) = (self.snd.take(), std::mem::take(&mut self.pressed), std::mem::take(&mut self.moved));
        let was = std::mem::replace(&mut self.look, now);
        let what = match (&was, &self.look) {
            (None, Some(_)) => Some(Sound::MenuIn),
            (Some(a), Some(b)) if a.closing || b.closing => (!a.closing).then_some(Sound::MenuOut),
            (Some(a), None) => (!a.closing).then_some(Sound::MenuOut),
            (Some(a), Some(b)) => snd.or(match () {
                _ if a.win != b.win => Some(if b.win { Sound::Show } else { Sound::Hide }),
                _ if a.deep != b.deep => Some(if b.deep > a.deep { Sound::Into } else { Sound::Out }),
                _ if a.section != b.section => Some(Sound::Tab),
                _ if pressed || a.open != b.open || (b.armed && !a.armed) => Some(Sound::Activate),
                _ if moved && a.focus != b.focus => Some(Sound::Navigate),
                _ => None,
            }),
            _ => None,
        };
        if let Some(s) = what {
            sfx::play(s);
        }
    }

    /// The notifications on the screen till now were seen.
    fn looked(&self) {
        if self.page().as_deref() == Some(notes::PAGE) {
            notes::seen();
        }
    }

    /// Unfold a notification or a program of the tray, or fold it.
    fn turn_line(&mut self, key: &str) {
        let Some(l) = self.lines().into_iter().find(|l| l.key == key) else { return };
        let open = match l.kind {
            Kind::Note { open, .. } => open,
            Kind::Item { menu: true, open, .. } => open,
            Kind::Act { more: Some(open), .. } => open,
            _ => return,
        };
        if !open && let Some((svc, way)) = tray::parse(key) {
            tray::act(tray::Do::Menu(svc.to_owned(), way));
        }
        let Some(s) = &mut self.shown else { return };
        s.choice = if open { key.rsplit_once('|').map(|k| k.0.to_owned()) } else { Some(key.to_owned()) };
        s.focus = W::Line(key.to_owned());
        s.chase = true;
        self.dirty = true;
    }

    /// Is there something behind it, for a long press?
    fn unfolds(&self, w: &W) -> bool {
        match w {
            W::Wifi | W::Bluetooth | W::Output => true,
            // To its settings.
            W::Do(_) | W::Flip(_) => settings_of(w).is_some(),
            W::Line(k) => self.lines().iter().any(|l| l.key == *k && matches!(l.kind, Kind::Note { .. } | Kind::Item { menu: true, .. })),
            _ => false,
        }
    }

    /// A notification's or a tray program's own line (not one under it).
    fn is_card(w: &W) -> bool {
        matches!(w, W::Line(k) if matches!(notes::parse(k), Some((_, None))) || k.starts_with("t:") && !k.contains('|'))
    }

    /// To the program itself.
    fn open_card(&mut self, w: W) {
        // All that some can do is show their menu: not to be folded again.
        let W::Line(k) = &w else { return };
        let lines = self.lines();
        let shows = lines.iter().any(|l| l.key == *k && matches!(l.kind, Kind::Item { open: true, .. }));
        let only_menu = tray::parse(k).is_some_and(|(svc, _)| tray::list().iter().any(|i| i.svc == svc && i.only_menu));
        if !(shows && only_menu) {
            self.press(w);
        }
    }

    /// Y, or a long press: the list behind a tile, sound off on a slider.
    fn unfold_or(&mut self, w: W) {
        match w {
            W::Wifi => self.unfold(List::Wifi),
            W::Bluetooth => self.unfold(List::Bluetooth),
            W::Output => self.unfold(List::Output),
            W::Slider(l) => self.mute(l),
            W::Line(k) => self.turn_line(&k),
            w => {
                if let Some((page, sub)) = settings_of(&w) {
                    self.jump(page, sub);
                }
            }
        }
    }

    fn unfold(&mut self, l: List) {
        let Some(s) = &mut self.shown else { return };
        s.list = Some((l, Instant::now(), false));
        s.focus = W::Switch(l);
        s.scroll = 0.0;
        s.scroll_to = 0.0;
        // Straight to what is in use, when there is something.
        if l == List::Output
            && let Some(r) = self.levels.outputs.iter().find(|r| r.on)
        {
            s.focus = W::Row(r.id.clone());
        }
        self.quick.send(Do::Look(Some(l)));
    }

    fn fold(&mut self) {
        let Some(s) = &mut self.shown else { return };
        if let Some((l, t, closing)) = &mut s.list
            && !*closing
        {
            s.focus = match l {
                List::Wifi => W::Wifi,
                List::Bluetooth => W::Bluetooth,
                List::Output => W::Output,
            };
            *t = Instant::now();
            *closing = true;
            self.quick.send(Do::Look(None));
        }
    }

    fn nudge(&mut self, l: Level, by: f32) {
        let now = match l {
            Level::Brightness => self.levels.brightness,
            Level::Speaker => self.levels.speaker.map(|v| v.0),
            Level::Mic => self.levels.mic.map(|v| v.0),
        };
        if let Some(v) = now {
            // Onto the step: 0.43 and up is 0.45.
            let n = by.abs();
            let v = if by > 0.0 { ((v / n + 0.01).floor() + 1.0) * n } else { ((v / n - 0.01).ceil() - 1.0) * n };
            self.set_level(l, v);
        }
    }

    fn set_level(&mut self, l: Level, v: f32) {
        let v = v.clamp(if l == Level::Brightness { 0.01 } else { 0.0 }, 1.0);
        let was = match l {
            Level::Brightness => self.levels.brightness,
            Level::Speaker => self.levels.speaker.map(|x| x.0),
            Level::Mic => self.levels.mic.map(|x| x.0),
        };
        // A finger sends every pixel: a step apart is enough to hear.
        if was.is_some_and(|w| (w * 20.0).round() != (v * 20.0).round()) {
            self.snd = was.map(|w| if v > w { Sound::Up } else { Sound::Down });
        }
        match l {
            Level::Brightness => self.levels.brightness = Some(v),
            Level::Speaker => self.levels.speaker = self.levels.speaker.map(|s| (v, s.1)),
            Level::Mic => self.levels.mic = self.levels.mic.map(|s| (v, s.1)),
        }
        self.mine(l);
        self.quick.send(Do::Set(l, v));
    }

    fn mine(&mut self, l: Level) {
        self.ours.retain(|o| o.0 != l);
        self.ours.push((l, Instant::now()));
    }

    fn mute(&mut self, l: Level) {
        let s = match l {
            Level::Speaker => &mut self.levels.speaker,
            Level::Mic => &mut self.levels.mic,
            Level::Brightness => return,
        };
        let Some((_, m)) = s else { return };
        *m = !*m;
        let m = *m;
        self.mine(l);
        self.quick.send(Do::Mute(l, m));
        self.snd = Some(toggled(!m));
    }

    /// A, or a tap.
    fn press(&mut self, w: W) {
        // A click or a touch while a chord is waited for: never mind it.
        if self.uncatch().is_some() {
            return;
        }
        self.pressed = true;
        match w {
            W::Section(n) => match &mut self.shown {
                // A on the section it is at already: into it.
                Some(s) if s.win && s.pad && s.section == n => self.enter(),
                _ => self.section(n),
            },
            W::Search => {
                let Some(s) = &mut self.shown else { return };
                s.focus = W::Search;
                let q = s.query.clone();
                self.type_into(Edit::new(String::new(), FIND, "Поиск", q, false));
            }
            W::Found(i) => self.pick(i),
            W::Bit("seek", of) => self.seek(&of),
            W::Bit(what, of) => {
                self.snd = Some(Sound::Activate);
                match what {
                    "before" => today::turn(-1),
                    "after" => today::turn(1),
                    "hours" | "days" => {
                        crate::weather::turn(what == "days");
                        media::tell();
                    }
                    "set" => self.go(crate::weather::PAGE),
                    _ => media::act(&of, what),
                }
            }
            W::Wifi | W::Switch(List::Wifi) => {
                if let Some(on) = self.net.wifi {
                    self.net.wifi = Some(!on);
                    self.net.wifi_to.clear();
                    self.ours_wifi = Some(Instant::now());
                    self.snd = Some(toggled(!on));
                    self.quick.send(Do::Wifi(!on));
                }
            }
            W::Bluetooth | W::Switch(List::Bluetooth) => {
                if let Some(on) = self.net.bluetooth {
                    self.net.bluetooth = Some(!on);
                    self.net.bluetooth_to.clear();
                    self.ours_bluetooth = Some(Instant::now());
                    self.snd = Some(toggled(!on));
                    self.quick.send(Do::Bluetooth(!on));
                }
            }
            W::Slider(l) | W::Mute(l) => self.mute(l),
            W::Output => self.unfold(List::Output),
            W::Switch(List::Output) => self.fold(),
            W::Do(a) => self.close(Some(a)),
            W::Flip(f) => self.flip(f),
            W::Jump(page) => self.jump(page, None),
            W::Expand => self.window(!self.shown.as_ref().is_some_and(|s| s.win)),
            W::Shut => self.close(None),
            W::Back => self.back(),
            W::Peek => {
                if let Some(e) = self.shown.as_mut().and_then(|s| s.edit.as_mut()) {
                    e.peek = !e.peek;
                }
            }
            W::Line(k) | W::Track(k) => self.press_line(&k),
            W::Row(id) => self.row(id),
        }
    }

    fn flip(&mut self, f: Flip) {
        let flips = &mut self.levels.flips;
        let on = match f {
            Flip::Hz => {
                let Some((_, top)) = &mut flips.hz else { return };
                *top = !*top;
                *top
            }
            Flip::Vrr => *flips.vrr.insert(!flips.vrr.unwrap_or_default()),
            Flip::Lights => *flips.lights.insert(!flips.lights.unwrap_or_default()),
            Flip::Saver => {
                flips.saver = !flips.saver;
                flips.saver
            }
            Flip::Keyboard => {
                flips.keyboard = !flips.keyboard;
                flips.keyboard
            }
            Flip::Gestures => {
                flips.gestures = !flips.gestures;
                flips.gestures
            }
            Flip::Frames => {
                let Some((on, _)) = &mut flips.frames else { return };
                *on = !*on;
                *on
            }
            Flip::Hud => *flips.hud.insert(!flips.hud.unwrap_or_default()),
        };
        self.ours_flip = Some(Instant::now());
        self.snd = Some(toggled(on));
        self.quick.send(Do::Flip(f, on));
    }

    fn row(&mut self, id: String) {
        let Some(s) = &mut self.shown else { return };
        let Some(list) = s.open_list() else { return };
        if s.busy.is_some() {
            return;
        }
        let Some(row) = rows(list, &self.levels, &self.net).iter().find(|r| r.id == id) else { return };
        if list == List::Wifi && row.on {
            s.say = Some(("Уже подключено".into(), false, Instant::now()));
        } else if !row.ready {
            self.new_network(id);
        } else if !(list == List::Output && row.on) {
            s.busy = Some(id.clone());
            s.say = None;
            self.quick.send(Do::Row(list, id));
        }
    }

    /// Keep the chosen row in sight.
    fn follow(&mut self) {
        let Some(s) = &mut self.shown else { return };
        let (Some((view, all)), Some(list)) = (s.view, s.open_list()) else { return };
        let W::Row(id) = &s.focus else { return };
        let Some(i) = rows(list, &self.levels, &self.net).iter().position(|r| r.id == *id) else { return };
        let (top, h) = (i as f32 * ROW_H, view.height());
        s.scroll_to = s.scroll_to.clamp((top + ROW_H * 1.5 - h).max(0.0), (top - ROW_H * 0.5).max(0.0));
        s.scroll_to = s.scroll_to.min((all - h).max(0.0));
    }

    // ------------------------------------------------ the window

    /// Fingers on the touchpad: the sheet goes with them, or grows into the
    /// window and folds back.
    fn fingers(&mut self, f: crate::swipes::Panel) {
        use crate::swipes::Panel as F;
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() || s.editor.is_some() {
            (s.pull, s.pinch) = (None, None);
            return;
        }
        match f {
            F::Pull(dx) if s.pinch.is_none() => {
                let from = s.out();
                let d = if s.left { dx } else { -dx } / PULL;
                let p = s.pull.get_or_insert_with(|| Pulled::new(from, 0.0));
                p.go(d);
                // The window does not follow: far enough, it goes.
                if s.win && p.by < -ENOUGH {
                    self.close(None);
                }
            }
            F::PullEnd => {
                let at = s.out();
                let Some(p) = s.pull.take() else { return };
                if s.win {
                    return;
                }
                (s.out_from, s.since) = (at, Instant::now());
                if !p.stays() {
                    // From where it is, not a jump back out.
                    self.close(None);
                }
            }
            F::Pinch(scale) if s.pull.is_none() && s.out() >= 1.0 => {
                let from = s.pinch.map_or(s.morph().round(), |p| p.0);
                let m = spread(from, scale);
                s.pinch = Some((from, m));
                // Halfway neither is seen: there one gives way to the other.
                if s.win != (m >= 0.5) {
                    self.window(m >= 0.5);
                }
            }
            F::PinchEnd => {
                let Some((from, m)) = s.pinch else { return };
                let win = if from < 0.5 { m >= ENOUGH } else { m > 1.0 - ENOUGH };
                if s.win == win {
                    (s.win_from, s.win_since) = (m, Instant::now());
                } else {
                    self.window(win);
                }
                if let Some(s) = &mut self.shown {
                    s.pinch = None;
                }
            }
            _ => {}
        }
    }

    /// To the middle of the screen, or back to the side.
    fn window(&mut self, win: bool) {
        let Some(s) = &mut self.shown else { return };
        s.editor = None;
        if s.win == win || s.closing.is_some() {
            return;
        }
        s.turn(win);
        s.held = None;
        s.hover = None;
        s.stack.clear();
        s.choice = None;
        if win {
            // From a list of networks to their own section.
            let page = match s.open_list() {
                Some(List::Wifi) => Some("wifi"),
                Some(List::Bluetooth) => Some("bluetooth"),
                _ => None,
            };
            s.list = None;
            s.focus = W::Section(s.section);
            self.fresh();
            if let Some(i) = page.and_then(|p| self.parts.iter().position(|x| x.page == p)) {
                self.section(SECTIONS + i);
            }
        } else {
            if s.section >= AT_SIDE {
                s.section = 0;
            }
            s.list = None;
            s.view = None;
            s.refresh = None;
            self.fresh();
            self.enter();
        }
        self.quick.send(Do::Look(None));
    }

    fn page(&self) -> Option<String> {
        page_of(self.shown.as_ref()?, &self.parts)
    }

    /// The graph of this key, if it is one.
    fn curve(&self, key: &str) -> Option<Kind> {
        self.lines().into_iter().find(|l| l.key == key).map(|l| l.kind).filter(|k| matches!(k, Kind::Curve { .. }))
    }

    fn lines(&self) -> Vec<Line> {
        let choice = self.shown.as_ref().and_then(|s| s.choice.as_deref());
        let screen = self.shown.as_ref().and_then(|s| s.screen.as_deref());
        self.page().map(|p| lines_of(&p, &self.read, &self.set, choice, screen)).unwrap_or_default()
    }

    fn ask_page(&self) {
        if let Some(p) = self.page().filter(|p| !own_page(p)) {
            self.pages.ask(Ask::Page(p));
        }
    }

    /// Another page: from its top, and read again.
    fn fresh(&mut self) {
        if let Some(s) = &mut self.shown {
            s.scroll = 0.0;
            s.scroll_to = 0.0;
            s.choice = None;
            s.armed = None;
            s.refresh = None;
        }
        self.ask_page();
    }

    /// Into the section from the list of them.
    fn enter(&mut self) {
        let first = first(&self.lines());
        let Some(s) = &mut self.shown else { return };
        s.focus = match s.section {
            0 => W::Wifi,
            _ => W::Line(first),
        };
        s.chase = true;
    }

    fn back(&mut self) {
        let Some(s) = &mut self.shown else { return };
        let Some(was) = s.stack.pop() else { return };
        s.focus = W::Line(s.came.take().filter(|c| c.0 == was).map_or_else(|| format!("link:{was}"), |c| c.1));
        self.fresh();
        if let Some(s) = &mut self.shown {
            s.chase = true;
        }
    }

    fn unchoose(&mut self) {
        if let Some(s) = &mut self.shown
            && let Some(id) = s.choice.take()
        {
            // Out of a submenu: into the menu it is in.
            s.choice = id.rsplit_once('|').filter(|_| id.starts_with("t:")).map(|k| k.0.to_owned());
            s.focus = W::Line(id);
            s.chase = true;
        }
    }

    /// An arrow; `again`: held.
    fn steer(&mut self, b: Btn, again: bool) {
        if let Some(e) = self.shown.as_mut().and_then(|s| s.editor.as_mut()) {
            let did = e.button(b, again);
            return self.edited(did);
        }
        self.moved = true;
        let graph = match self.shown.as_ref().map(|s| &s.focus) {
            Some(W::Line(k)) => self.curve(k),
            _ => None,
        };
        let Some(s) = &mut self.shown else { return };
        let sign = if b == Btn::Right { 1.0 } else { -1.0 };
        let aside = matches!(b, Btn::Left | Btn::Right);
        match s.focus.clone() {
            W::Slider(l) if aside => self.nudge(l, sign * if again { 0.02 } else { 0.05 }),
            W::Section(0) if s.win && b == Btn::Up && !again => s.focus = W::Search,
            W::Search if s.win => {
                if b == Btn::Down {
                    s.focus = if s.query.is_empty() { W::Section(s.section) } else if s.found.is_empty() { W::Search } else { W::Found(0) };
                }
            }
            W::Found(i) if s.win => match b {
                Btn::Up if i == 0 => {
                    if !again {
                        s.focus = W::Search;
                    }
                }
                Btn::Up => {
                    s.focus = W::Found(i - 1);
                    s.found_at = i - 1;
                }
                Btn::Down if i + 1 < s.found.len() => {
                    s.focus = W::Found(i + 1);
                    s.found_at = i + 1;
                }
                Btn::Right if !again => self.pick(i),
                _ => {}
            },
            W::Section(n) if s.win => match b {
                Btn::Up | Btn::Down => {
                    let all = SECTIONS + self.parts.len();
                    let to = if b == Btn::Down { n + 1 } else { n + all - 1 };
                    // Held, it stops at the ends.
                    if !again || (to > 0 && to < all) || (b == Btn::Up && n > 0) {
                        self.section(to % all);
                    }
                }
                Btn::Right if !again => self.enter(),
                _ => {}
            },
            W::Line(k) if graph.is_some() => {
                let Some(Kind::Curve { points, lo, hi, .. }) = graph else { return };
                let i = s.point.min(points.len().saturating_sub(1));
                s.point = i;
                if s.grab {
                    let Some(&[t, v]) = points.get(i) else { return };
                    let p = match b {
                        Btn::Left | Btn::Right => [t + sign as f64, v],
                        _ => [t, v + if b == Btn::Up { 1.0 } else { -1.0 } * if again { 2.0 } else { 5.0 }],
                    };
                    self.snd = Some(if matches!(b, Btn::Right | Btn::Up) { Sound::Up } else { Sound::Down });
                    self.move_point(&k, &points, i, p, lo, hi);
                } else if aside {
                    match (b == Btn::Right, i) {
                        (false, 0) if !again => self.leave_page(),
                        (false, 0) => {}
                        (false, _) => s.point = i - 1,
                        (true, _) if i + 1 < points.len() => s.point = i + 1,
                        _ => {}
                    }
                    self.moved = true;
                } else {
                    self.walk(&k, b == Btn::Down);
                }
            }
            W::Line(k) if s.spots.iter().any(|x| x.0 == k) => self.step_spot(&k, b, again),
            W::Line(k) => {
                if aside {
                    self.adjust(&k, sign as f64, again);
                } else {
                    self.walk(&k, b == Btn::Down);
                }
            }
            was => {
                s.go(b);
                // Nothing further left: the sections.
                if s.win && b == Btn::Left && !again && s.focus == was && s.list.is_none() {
                    s.focus = s.to_list();
                }
                self.follow();
            }
        }
    }

    /// Over a picture's buttons, and out of it where there are no more.
    fn step_spot(&mut self, key: &str, b: Btn, again: bool) {
        let Some(s) = &mut self.shown else { return };
        let own = key.split_once('=').map_or(key, |k| k.0);
        let all: Vec<(String, Rect)> = s.spots.iter().filter(|x| x.0.split_once('=').is_some_and(|k| k.0 == own)).cloned().collect();
        match crate::dummy::toward(&all, key, b) {
            Some(to) => {
                s.focus = W::Line(to);
                (s.chase, s.along) = (true, true);
            }
            None if matches!(b, Btn::Up | Btn::Down) => {
                if !again {
                    self.walk(key, b == Btn::Down);
                }
            }
            None if b == Btn::Left && !again => self.leave_page(),
            None => {}
        }
    }

    /// Wait for a button of the pad, to go to it in the picture.
    fn seek(&mut self, board: &str) {
        let page = self.page().unwrap_or_default();
        let Some(s) = self.shown.as_mut().filter(|s| s.busy.is_none() && s.catch.is_none()) else { return };
        s.catch = Some(Catch { page, id: format!("{SEEK}{board}"), since: Instant::now(), keys: Vec::new(), got: None });
        s.say = None;
        s.held = None;
        self.snd = Some(Sound::Activate);
        self.dirty = true;
        let _ = self.reply.send(Reply::Catch(true));
    }

    /// It was pressed.
    fn sought(&mut self, b: Btn) {
        let Some(board) = self.shown.as_ref().and_then(|s| s.catch.as_ref()).and_then(|c| c.id.strip_prefix(SEEK)).map(str::to_owned) else { return };
        let lines = self.lines();
        let spot = crate::remap::button_id(b).and_then(|id| match lines.iter().find(|l| l.key == board).map(|l| &l.kind) {
            Some(Kind::Board { spots, .. }) => spots.iter().find(|s| crate::dummy::bare(&s.id) == id),
            _ => None,
        });
        match spot {
            Some(spot) => {
                self.uncatch();
                if let Some(s) = &mut self.shown {
                    s.focus = W::Line(format!("{board}={}", spot.id));
                    (s.chase, s.along) = (true, true);
                }
                self.snd = Some(Sound::Navigate);
            }
            None => self.no_chord("Этой кнопки здесь нет"),
        }
    }

    /// Up and down a page; past the last thing to choose it scrolls.
    fn walk(&mut self, key: &str, down: bool) {
        let lines = self.lines();
        let Some(s) = &mut self.shown else { return };
        let Some((view, all)) = s.view else { return };
        let h = view.height();
        let i = s.tops.iter().position(|t| t.0 == key);
        let next = match (i, down) {
            // Not onto a tile beside it.
            (Some(i), true) => s.tops[i + 1..].iter().find(|t| t.3 && t.1 != s.tops[i].1),
            (Some(i), false) => s.tops[..i].iter().rev().find(|t| t.3 && t.1 != s.tops[i].1),
            _ => None,
        };
        // Over a picture that stays in place there is nothing to scroll to.
        if !down && i.is_some_and(|i| s.tops[i].1 < 0.0) {
            return;
        }
        // A long text on the way is read first.
        let far = |t: &(String, f32, f32, bool)| if down { t.1 - s.scroll_to > h } else { t.1 + t.2 < s.scroll_to };
        match next.filter(|t| !far(t)) {
            Some(t) => {
                let grid = |k: &str| lines.iter().any(|l| match l.kind {
                    Kind::Pictures { .. } => l.has(k),
                    // From elsewhere: to the one chosen.
                    Kind::Tiles { .. } => l.has(k) && l.has(key),
                    _ => false,
                });
                let to = if grid(&t.0) {
                    // The same place in the next row; from elsewhere, its first.
                    let row: Vec<&str> = s.tops.iter().filter(|x| x.1 == t.1).map(|x| x.0.as_str()).collect();
                    let at = s.tops.iter().find(|x| x.0 == key).filter(|_| grid(key)).map_or(0, |me| {
                        s.tops.iter().filter(|x| x.1 == me.1).position(|x| x.0 == key).unwrap_or(0)
                    });
                    row[at.min(row.len() - 1)].to_owned()
                } else {
                    lines.iter().find(|l| l.has(&t.0)).map_or_else(|| t.0.clone(), |l| l.stop())
                };
                s.focus = W::Line(to);
                s.chase = true;
            }
            None => {
                let to = s.scroll_to + if down { 80.0 } else { -80.0 };
                s.scroll_to = to.clamp(0.0, (all - h).max(0.0));
            }
        }
    }

    /// Is it the first of the tiles or pictures beside each other?
    fn starts_row(&self, key: &str) -> bool {
        self.shown.as_ref().is_some_and(|s| {
            let y = s.tops.iter().find(|t| t.0 == key).map(|t| t.1);
            s.tops.iter().find(|t| Some(t.1) == y).is_some_and(|t| t.0 == key)
        })
    }

    /// Left and right on a line.
    fn adjust(&mut self, key: &str, sign: f64, again: bool) {
        let Some(l) = self.lines().into_iter().find(|l| l.has(key)) else {
            if sign < 0.0 { self.leave_page() }
            return;
        };
        match l.kind {
            Kind::Slider { v, min, max, step, .. } => {
                let to = settings::step(v, sign, min, max, step);
                if to != v {
                    self.set_line(key, json!(to));
                }
            }
            Kind::Choice { value, options, open: false, .. } if !again => {
                let i = options.iter().position(|o| o.0 == value).unwrap_or(0) as i64 + sign as i64;
                if let Some((v, _)) = usize::try_from(i).ok().and_then(|i| options.get(i)) {
                    self.set_line(key, v.clone());
                }
            }
            Kind::Tiles { ref options, .. } => {
                let at = l.tile(key).and_then(|v| options.iter().position(|o| o.0 == v)).unwrap_or(0) as i64;
                if sign < 0.0 && self.starts_row(key) {
                    if !again {
                        self.leave_page();
                    }
                } else if let Some(o) = options.get((at + sign as i64).max(0) as usize)
                    && let Some(s) = &mut self.shown
                {
                    s.focus = W::Line(format!("{}={}", l.key, o.0));
                    s.chase = true;
                }
            }
            // Along the row and on to the next; left of a row is the way out.
            Kind::Pictures { ref options, .. } => {
                let at = l.tile(key).and_then(|v| options.iter().position(|o| o.path == v)).unwrap_or(0);
                if sign < 0.0 && self.starts_row(key) {
                    if !again {
                        self.leave_page();
                    }
                } else if let Some(o) = options.get((at as i64 + sign as i64).max(0) as usize)
                    && let Some(s) = &mut self.shown
                {
                    s.focus = W::Line(format!("{}={}", l.key, o.path));
                    s.chase = true;
                }
            }
            // The one come to is the one set up below.
            Kind::Screens { ref value, ref options } => {
                let mut row: Vec<&settings::Screen> = options.iter().collect();
                row.sort_by(|a, b| (a.at[0] + a.at[2] / 2.0).total_cmp(&(b.at[0] + b.at[2] / 2.0)));
                let i = row.iter().position(|o| o.id == *value).unwrap_or(0) as i64 + sign as i64;
                match usize::try_from(i).ok().and_then(|i| row.get(i)) {
                    Some(o) => self.choose_screen(&l.key, &o.id),
                    None if i < 0 && !again => self.leave_page(),
                    None => {}
                }
            }
            Kind::Choice { .. } | Kind::Opt { .. } | Kind::Board { .. } => {}
            Kind::Player(p) => {
                if !again {
                    self.press(W::Bit(if sign > 0.0 { "next" } else { "prev" }, p.bus));
                }
            }
            Kind::Month(_) => self.press(W::Bit(if sign > 0.0 { "after" } else { "before" }, String::new())),
            Kind::Weather(_) => self.press(W::Bit(if sign > 0.0 { "days" } else { "hours" }, String::new())),
            // Right unfolds, left folds.
            Kind::Note { open, .. } | Kind::Item { menu: true, open, .. } | Kind::Act { more: Some(open), .. }
                if !again && open == (sign < 0.0) => self.turn_line(key),
            Kind::Act { .. } if sign < 0.0 && !again => self.unchoose(),
            _ if sign < 0.0 && !again => self.leave_page(),
            _ => {}
        }
    }

    fn choose_screen(&mut self, key: &str, id: &str) {
        if let Some(s) = &mut self.shown {
            s.screen = Some(id.to_owned());
            s.focus = W::Line(format!("{key}={id}"));
            self.snd = Some(Sound::Navigate);
            self.dirty = true;
        }
    }

    fn leave_page(&mut self) {
        if let Some(s) = &mut self.shown
            && s.stack.is_empty()
            && s.win
        {
            s.focus = W::Section(s.section);
        }
    }

    fn set_line(&mut self, id: &str, value: Value) {
        let Some(page) = self.page() else { return };
        let was = self.lines().into_iter().find(|l| l.key == id).map(|l| l.kind);
        // Those of the sounds themselves are heard once they are in force.
        self.snd = match (&value, was) {
            _ if page == sfx::PAGE => None,
            (Value::Bool(on), _) => Some(toggled(*on)),
            (_, Some(Kind::Curve { .. })) => None,
            (v, Some(Kind::Slider { v: was, .. })) => Some(if v.as_f64() > Some(was) { Sound::Up } else { Sound::Down }),
            _ => Some(Sound::Activate),
        };
        self.pressed = false;
        // Of two pictures only one has the button chosen.
        let pictures = ["on_keys", "on_pad", "plain"];
        self.set.retain(|x| !(x.0 == page && (x.1 == id || pictures.contains(&id) && pictures.contains(&x.1.as_str()))));
        self.set.push((page.clone(), id.to_owned(), value.clone(), Instant::now()));
        self.pages.ask(Ask::Set { page, id: id.to_owned(), value });
        self.dirty = true;
    }

    /// A finger on a slider's groove, or on a graph: `moved` drags, else
    /// only the nearest point is chosen.
    fn slide_line(&mut self, key: &str, at: Pos2, moved: bool) {
        let x = at.x;
        let Some(t) = self.shown.as_ref().and_then(|s| s.tracks.get(key).copied()) else { return };
        let kind = self.lines().into_iter().find(|l| l.key == key).map(|l| l.kind);
        if let Some(Kind::Curve { points, lo, hi, .. }) = kind {
            let Some(s) = &mut self.shown else { return };
            let to = |p: &[f64; 2]| graph_at(t, lo, hi, *p);
            let i = match s.drag {
                Some(i) => i,
                None => {
                    let near = points.iter().enumerate().min_by(|a, b| to(a.1).distance(at).total_cmp(&to(b.1).distance(at)));
                    let Some((i, _)) = near else { return };
                    s.drag = Some(i);
                    i
                }
            };
            s.focus = W::Line(key.to_owned());
            s.point = i;
            if moved {
                let k = ((at.x - t.left()) / t.width().max(1.0), (t.bottom() - at.y) / t.height().max(1.0));
                let p = [lo[0] + (hi[0] - lo[0]) * k.0.clamp(0.0, 1.0) as f64, lo[1] + (hi[1] - lo[1]) * k.1.clamp(0.0, 1.0) as f64];
                self.move_point(key, &points, i, p.map(f64::round), lo, hi);
            }
            return;
        }
        let Some(Kind::Slider { v, min, max, step, .. }) = kind else {
            return;
        };
        let to = min + (max - min) * ((x - t.left()) / t.width().max(1.0)).clamp(0.0, 1.0) as f64;
        let to = settings::step(to, 0.0, min, max, step);
        if let Some(s) = &mut self.shown {
            s.focus = W::Line(key.to_owned());
        }
        if to != v {
            self.set_line(key, json!(to));
        }
    }

    /// Point `i` of a graph to `p`; those beside it give way.
    fn move_point(&mut self, key: &str, points: &[[f64; 2]], i: usize, p: [f64; 2], lo: [f64; 2], hi: [f64; 2]) {
        let to = push_point(points, i, p, lo, hi);
        if to.as_slice() != points {
            let v: Vec<[i64; 2]> = to.iter().map(|p| [p[0] as i64, p[1] as i64]).collect();
            let snd = self.snd.take();
            self.set_line(key, json!(v));
            self.snd = snd;
        }
    }

    fn press_line(&mut self, key: &str) {
        let Some(l) = self.lines().into_iter().find(|l| l.has(key)) else { return };
        let page = self.page().unwrap_or_default();
        let Some(s) = &mut self.shown else { return };
        match l.kind {
            Kind::Tiles { .. } | Kind::Pictures { .. } => {
                if let Some(v) = l.tile(key) {
                    self.set_line(&l.key, json!(v));
                }
            }
            Kind::Screens { .. } => {
                if let Some(v) = l.tile(key) {
                    self.choose_screen(&l.key, v);
                }
            }
            Kind::Board { .. } => {
                let Some(spot) = l.spot(key) else { return };
                if spot.page.is_empty() {
                    self.set_line(&l.key, json!(spot.id));
                } else {
                    s.came = Some((spot.page.clone(), key.to_owned()));
                    s.stack.push(spot.page.clone());
                    s.focus = W::Line(String::new());
                    self.fresh();
                }
            }
            Kind::Toggle(v) => self.set_line(key, json!(!v)),
            Kind::Player(p) => self.press(W::Bit("play", p.bus)),
            Kind::Month(_) => today::turn(0),
            Kind::Weather(_) => self.press(W::Bit("set", String::new())),
            Kind::Curve { .. } => {
                s.grab = !s.grab;
                self.snd = Some(if s.grab { Sound::Activate } else { Sound::Out });
            }
            Kind::Choice { open: true, .. } => self.unchoose(),
            Kind::Choice { options, value, .. } => {
                s.choice = Some(key.to_owned());
                let on = options.iter().find(|o| o.0 == value).or(options.first()).map(|o| o.0.clone()).unwrap_or_default();
                let on = on.as_str().map(str::to_owned).unwrap_or_else(|| on.to_string());
                s.focus = W::Line(format!("{key}={on}"));
                s.chase = true;
            }
            Kind::Opt { of, value, .. } => {
                self.unchoose();
                self.set_line(&of, value);
            }
            Kind::Link { page, .. } => {
                s.came = None;
                s.stack.push(page);
                s.focus = W::Line(String::new());
                self.fresh();
            }
            Kind::Button { .. } if page == notes::PAGE => notes::act(notes::Do::Clear),
            Kind::Note { .. } => {
                if let Some((id, _)) = notes::parse(key) {
                    notes::act(notes::Do::Open(id));
                    self.close(None);
                }
            }
            Kind::Item { menu, .. } => {
                let Some((svc, _)) = tray::parse(key) else { return };
                // Some can do nothing but show their menu.
                if menu && tray::list().iter().any(|i| i.svc == svc && i.only_menu) {
                    self.turn_line(key);
                } else {
                    tray::act(tray::Do::Open(svc.to_owned()));
                    self.close(None);
                }
            }
            Kind::Act { more: Some(_), .. } => self.turn_line(key),
            Kind::Act { mark, .. } => {
                if let Some((id, act)) = notes::parse(key) {
                    match act.filter(|a| !a.is_empty()) {
                        Some(a) => notes::act(notes::Do::Act(id, a.to_owned())),
                        None => notes::act(notes::Do::Drop(id)),
                    }
                } else if let Some((svc, way)) = tray::parse(key).filter(|w| !w.1.is_empty()) {
                    tray::act(tray::Do::Click(svc.to_owned(), way));
                    // A tick is looked at; the rest show something.
                    if mark.is_none() {
                        self.close(None);
                    }
                }
            }
            Kind::Button { .. } if matches!(key, bar::EDIT_PC | bar::EDIT_GAME) => {
                self.edit_dock(key, false);
                self.snd = Some(Sound::Into);
            }
            Kind::Button { danger, .. } => {
                if s.busy.is_some() {
                    return;
                }
                if danger && s.armed.take().is_none_or(|a| a.0 != key) {
                    s.armed = Some((key.to_owned(), Instant::now()));
                    return;
                }
                s.busy = Some(key.to_owned());
                s.say = None;
                self.pages.ask(Ask::Press { page, id: key.to_owned() });
            }
            Kind::Hotkey(_) if s.busy.is_none() => {
                s.catch = Some(Catch { page, id: key.to_owned(), since: Instant::now(), keys: Vec::new(), got: None });
                s.say = None;
                s.held = None;
                let _ = self.reply.send(Reply::Catch(true));
                if key == "key" {
                    self.grab_keys(true);
                }
            }
            Kind::Input { value, secret } => {
                if s.busy.is_none() {
                    self.type_into(Edit::new(page, key, &l.label, value, secret));
                }
            }
            _ => {}
        }
    }

    /// The keyboard's keys to us, past Hyprland's chords, or no more.
    fn grab_keys(&mut self, on: bool) {
        if let Some(l) = &self.layer {
            l.set_keyboard_interactivity(if on { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
            l.commit();
        }
        crate::hotkeys::catching(on);
        if !on {
            self.board(true);
        }
    }

    /// The desk's keyboard is ours, or (the shell's own one is up, and takes
    /// the mouse) not now.
    fn board(&mut self, on: bool) {
        let on = on && self.shown.as_ref().is_some_and(|s| s.board);
        if let Some(l) = &self.layer {
            l.set_keyboard_interactivity(if on { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
            l.commit();
        }
    }

    /// A key of a real keyboard: it does what the pad does, and types.
    fn keyed(&mut self, e: &KeyEvent, down: bool, again: bool) {
        let m = self.mods;
        let Some(s) = self.shown.as_mut().filter(|s| s.board && s.closing.is_none()) else { return };
        self.dirty = true;
        let text = e.utf8.clone().filter(|t| !m.ctrl && !m.alt && !m.logo && !t.is_empty() && !t.chars().any(char::is_control));
        if let Some(edit) = &s.edit {
            if !down {
                return;
            }
            let (find, secret) = (edit.id == FIND, edit.secret);
            let t = match e.keysym {
                Keysym::Escape => return self.untype(),
                Keysym::Tab if secret => return self.press(W::Peek),
                Keysym::Down if find => Typed::Key(Special::Return, 0),
                Keysym::Return | Keysym::KP_Enter => Typed::Key(Special::Return, 0),
                Keysym::BackSpace => Typed::Key(Special::BackSpace, 0),
                Keysym::Left => Typed::Key(Special::Left, 0),
                Keysym::Right => Typed::Key(Special::Right, 0),
                Keysym::Up | Keysym::Home => Typed::Key(Special::Up, 0),
                Keysym::Down | Keysym::End => Typed::Key(Special::Down, 0),
                // V, in any layout.
                _ if m.ctrl && e.raw_code == 47 => Typed::Text("v".into(), CTRL),
                _ => match text {
                    Some(t) => Typed::Text(t, 0),
                    None => return,
                },
            };
            return self.typed(t);
        }
        // Held, a key is repeated as a button is.
        if again {
            return;
        }
        s.keys = true;
        let b = match e.keysym {
            Keysym::Up => Btn::Up,
            Keysym::Down => Btn::Down,
            Keysym::Left => Btn::Left,
            Keysym::Right => Btn::Right,
            Keysym::Return | Keysym::KP_Enter if m.shift => Btn::Y,
            Keysym::Return | Keysym::KP_Enter | Keysym::space => Btn::A,
            Keysym::Escape => Btn::B,
            Keysym::Tab if !m.shift => Btn::R1,
            Keysym::Page_Down => Btn::R1,
            Keysym::Tab | Keysym::ISO_Left_Tab | Keysym::Page_Up => Btn::L1,
            Keysym::Delete | Keysym::Menu => Btn::X,
            Keysym::F11 => Btn::Start,
            _ => {
                // In the window letters look for a setting.
                if down && s.win && s.editor.is_none() && let Some(t) = text {
                    s.query.clear();
                    self.press(W::Search);
                    self.typed(Typed::Text(t, 0));
                }
                return;
            }
        };
        self.input(b, down);
    }

    /// Enough of waiting for a chord.
    fn uncatch(&mut self) -> Option<Catch> {
        let c = self.shown.as_mut()?.catch.take()?;
        self.dirty = true;
        let _ = self.reply.send(Reply::Catch(false));
        if c.id == "key" {
            self.grab_keys(false);
        }
        Some(c)
    }

    /// The chord is this: to its page.
    fn chosen(&mut self, what: String) {
        let Some(c) = self.uncatch() else { return };
        if let Some(s) = &mut self.shown {
            s.busy = Some(c.id.clone());
        }
        self.pages.ask(Ask::Set { page: c.page, id: c.id, value: json!(what) });
    }

    fn caught(&mut self, b: Option<Btn>) {
        let Some(c) = self.shown.as_ref().and_then(|s| s.catch.as_ref()) else { return };
        let keys = c.id == "key";
        if c.id.starts_with(SEEK) {
            // B by itself is one of them too.
            return self.sought(b.unwrap_or(Btn::B));
        }
        match b {
            None => {
                self.uncatch();
                self.snd = Some(Sound::Out);
            }
            Some(_) if keys => {}
            Some(b) => match crate::hotkeys::button_id(b) {
                Some(id) => self.chosen(format!("pad:{id}")),
                None => self.no_chord("Эту кнопку назначить нельзя"),
            },
        }
    }

    fn no_chord(&mut self, why: &str) {
        if let Some(s) = &mut self.shown {
            s.say = Some((why.to_owned(), true, Instant::now()));
            self.snd = Some(Sound::Bad);
            self.dirty = true;
        }
    }

    /// A key of a keyboard while a chord is chosen (evdev's code).
    fn key(&mut self, code: u32, down: bool) {
        // A button of the pad is waited for: of the keys only Esc counts.
        if down && code == 1 && self.shown.as_ref().is_some_and(|s| s.catch.as_ref().is_some_and(|c| c.id != "key")) {
            self.uncatch();
            self.snd = Some(Sound::Out);
            return;
        }
        let Some(c) = self.shown.as_mut().and_then(|s| s.catch.as_mut()).filter(|c| c.id == "key") else { return };
        if !down {
            c.keys.retain(|k| *k != code);
            if c.keys.is_empty()
                && let Some(g) = c.got.take()
            {
                self.chosen(format!("key:{g}"));
            }
            return;
        }
        // Esc alone: never mind.
        if code == 1 && c.keys.is_empty() {
            self.uncatch();
            self.snd = Some(Sound::Out);
            return;
        }
        let made = (!crate::hotkeys::is_mod(code)).then(|| crate::hotkeys::combo(&c.keys, code));
        c.keys.push(code);
        match made {
            Some(Ok(g)) => c.got = Some(g),
            Some(Err(why)) => self.no_chord(why),
            None => {}
        }
    }

    /// The keyboard for this field.
    fn type_into(&mut self, mut e: Edit) {
        let Some(s) = &mut self.shown else { return };
        if let Some((_, _, t)) = s.tried.take().filter(|t| t.0 == e.page && t.1 == e.id) {
            e = Edit::new(e.page, &e.id, &e.label, t, e.secret);
        }
        s.edit = Some(e);
        s.say = None;
        s.held = None;
        // At a real keyboard already.
        if s.keys {
            return;
        }
        // One is there: its keys to us (in the game profile too).
        if crate::devices::at_keys() {
            (s.keys, s.board) = (true, true);
            self.board(true);
            return;
        }
        self.board(false);
        let _ = self.reply.send(Reply::Keyboard(true));
    }

    fn untype(&mut self) {
        if let Some(s) = &mut self.shown
            && s.edit.take().is_some()
        {
            self.dirty = true;
            let _ = self.reply.send(Reply::Keyboard(false));
            self.board(true);
        }
    }

    fn typed(&mut self, t: Typed) {
        let Some(s) = &mut self.shown else { return };
        let Some(e) = &mut s.edit else { return };
        if e.id == FIND {
            match e.typed(t) {
                Did::Typed => {}
                Did::Paste => {
                    let me = self.me.clone();
                    std::thread::spawn(move || {
                        let t = crate::lenta_net::run("wl-paste", &["--no-newline", "--type", "text"]);
                        let _ = me.send(Cmd::Pasted(t));
                    });
                }
                // Done: to the first found.
                Did::Enter => {
                    s.query = e.text.clone();
                    self.untype();
                    if let Some(s) = &mut self.shown {
                        s.focus = if s.found.is_empty() { W::Search } else { W::Found(0) };
                    }
                }
            }
            self.refind();
            return;
        }
        match e.typed(t) {
            Did::Typed => {}
            Did::Paste => {
                let me = self.me.clone();
                std::thread::spawn(move || {
                    let t = crate::lenta_net::run("wl-paste", &["--no-newline", "--type", "text"]);
                    let _ = me.send(Cmd::Pasted(t));
                });
            }
            // Nothing typed: nothing to send.
            Did::Enter if e.text.is_empty() => {}
            Did::Enter => {
                let (page, id, text) = (e.page.clone(), e.id.clone(), e.text.clone());
                s.busy = Some(id.clone());
                s.tried = Some((page.clone(), id.clone(), text.clone()));
                self.pages.ask(Ask::Set { page, id, value: json!(text) });
                self.untype();
            }
        }
    }

    /// A network without a password yet: to its page in the window, typing.
    fn new_network(&mut self, ssid: String) {
        let Some(i) = self.parts.iter().position(|p| p.page == "wifi") else { return };
        self.window(true);
        self.section(SECTIONS + i);
        let page = format!("net:{ssid}");
        if let Some(s) = &mut self.shown {
            s.stack.push(page.clone());
            s.focus = W::Line("password".into());
        }
        self.fresh();
        self.type_into(Edit::new(page, "password", "Пароль", String::new(), true));
    }

    fn answer(&mut self, a: Answer) {
        let Answer { page, act, value } = a;
        let now = Instant::now();
        let here = self.page().as_deref() == Some(page.as_str());
        if value["nav"].is_array() {
            self.parts = ordered(settings::parts(&value["nav"]));
            // Unless one went elsewhere meanwhile.
            if let Some(page) = self.meant.take()
                && self.shown.as_ref().is_some_and(|s| s.section < SECTIONS)
            {
                self.go(&page);
            }
        }
        if let Some(all) = value["find"].as_array() {
            let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
            self.index = all
                .iter()
                .map(|f| Found {
                    page: s(&f["page"]),
                    section: s(&f["section"]),
                    title: s(&f["title"]),
                    head: s(&f["head"]),
                    label: s(&f["label"]),
                    hint: s(&f["hint"]),
                    words: s(&f["words"]),
                    key: s(&f["key"]),
                })
                .collect();
            self.refind();
            return;
        }
        // A page read before a value was set does not know it.
        self.set.retain(|x| x.3.elapsed() < OURS);
        let Some(s) = &mut self.shown else { return };
        if act {
            s.busy = None;
            if page == "power" || page == tune::CORES {
                tune::poke();
            } else if crate::remap::ours(&page) {
                crate::remap::poke();
            }
            if value["error"].is_string() {
                self.snd = Some(Sound::Bad);
            } else if page == sfx::PAGE {
                self.snd = Some(Sound::Activate);
            }
            // It goes to sleep or off: nothing more to choose here.
            if value["close"] == true {
                let then = match value["then"].as_str() {
                    Some("lock") => Some(Action::Lock),
                    Some("screen_off") => Some(Action::ScreenOff),
                    _ => None,
                };
                self.close(then);
                return;
            }
        }
        let words = value["error"].as_str().map(|t| (t, true)).or(value["toast"].as_str().map(|t| (t, false)));
        if let Some((t, bad)) = words {
            s.say = Some((t.to_owned(), bad, now));
            if bad {
                log::warn!("settings {page}: {t}");
                self.set.retain(|x| x.0 != page);
            }
            if !bad {
                s.tried = None;
            }
        } else if value.is_null() {
            s.say = Some(("Не удалось прочитать эту страницу".into(), true, now));
            self.set.retain(|x| x.0 != page);
        }
        if here && let Some(ms) = value["refresh"].as_u64() {
            s.refresh = Some(now + Duration::from_millis(ms.max(500)));
        }
        if here && let Some(k) = value["focus"].as_str() {
            s.focus = W::Line(k.to_owned());
            s.chase = true;
        }
        if value["items"].is_array() {
            self.read.insert(page, value);
        } else if act && here {
            if value["back"] == true && !s.stack.is_empty() {
                self.back();
            } else if let Some(to) = value["open"].as_str() {
                s.stack.push(to.to_owned());
                s.focus = W::Line(String::new());
                self.fresh();
            } else {
                self.ask_page();
            }
        }
        self.settle();
    }

    /// The chosen line went away: the one after it, or the first.
    fn settle(&mut self) {
        let Some(W::Line(k)) = self.shown.as_ref().map(|s| s.focus.clone()) else { return };
        let lines = self.lines();
        if lines.is_empty() || lines.iter().any(|l| l.has(&k) && l.live()) {
            return;
        }
        // Found by the search, but another monitor's: that one is chosen.
        let of = self.page().and_then(|p| {
            let i = self.read.get(&p)?["items"].as_array()?.iter().find(|i| i["id"] == k.as_str())?;
            i["for"].as_str().map(str::to_owned)
        });
        if let Some(s) = &mut self.shown
            && of.is_some()
            && s.screen != of
        {
            s.screen = of;
            s.chase = true;
            return;
        }
        let tops = self.shown.as_ref().map_or(&[][..], |s| &s.tops);
        let near = tops.iter().position(|t| t.0 == k).and_then(|i| {
            let mut by = tops[i + 1..].iter().chain(tops[..i].iter().rev());
            by.find_map(|t| lines.iter().find(|l| l.live() && l.has(&t.0)))
        });
        let to = near.map(|l| l.stop()).unwrap_or_else(|| first(&lines));
        if let Some(s) = &mut self.shown {
            s.focus = W::Line(to);
            s.chase = true;
        }
    }

    /// One motion ended or began: how the last one went, to the log.
    fn paced(&mut self) {
        let moving = self.shown.as_ref().is_some_and(Shown::moving);
        let p = &mut self.pace;
        if p.moving == moving {
            return;
        }
        if p.frames > 1 {
            log::debug!("panel: {} frames in {:?}, the longest {:?}, {:?} of each ours", p.frames, p.last - p.since, p.worst, p.ours / p.frames);
        }
        let now = Instant::now();
        *p = Pace { moving, since: now, last: now, frames: 0, worst: Duration::ZERO, ours: Duration::ZERO };
    }

    /// Time passing.
    fn step(&mut self) {
        self.paced();
        let Some(s) = &mut self.shown else { return };
        let now = Instant::now();
        let dt = now.duration_since(s.last).as_secs_f32().min(0.05);
        s.last = now;
        if s.moving() {
            self.dirty = true;
        }
        if s.closing.as_ref().is_some_and(|(t, _)| t.elapsed().as_secs_f32() >= s.slide()) {
            self.gone();
            return;
        }
        if s.list.is_some_and(|(_, t, closing)| closing && t.elapsed().as_secs_f32() >= UNFOLD) {
            s.list = None;
            s.view = None;
            self.dirty = true;
        }
        for (at, to) in [(&mut s.scroll, s.scroll_to), (&mut s.nav, s.nav_to)] {
            let d = to - *at;
            *at = if d.abs() < 0.5 { to } else { *at + d * (1.0 - (-dt * 18.0).exp()) };
        }
        let minute = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 60);
        if std::mem::replace(&mut self.minute, minute) != minute {
            self.dirty = true;
        }
        if s.say.as_ref().is_some_and(|(_, _, t)| t.elapsed() > Duration::from_secs(5)) {
            s.say = None;
            self.dirty = true;
        }
        // The chosen row went away (the list is read again now and then).
        if let (W::Row(id), Some(l)) = (&s.focus, s.open_list())
            && !rows(l, &self.levels, &self.net).iter().any(|r| r.id == *id)
        {
            s.focus = W::Switch(l);
        }
        if let Some(e) = &mut s.edit
            && e.fresh.is_some_and(|t| t.elapsed() > settings::FRESH)
        {
            e.fresh = None;
            self.dirty = true;
        }
        if s.armed.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(4)) {
            s.armed = None;
            self.dirty = true;
        }
        if s.catch.as_ref().is_some_and(|c| c.since.elapsed() > CATCH) {
            self.uncatch();
            return;
        }
        if s.refresh.is_some_and(|t| now >= t) {
            s.refresh = None;
            self.ask_page();
        }
        let Some(s) = &mut self.shown else { return };
        if let Some((b, at)) = s.held
            && now >= at
        {
            self.dirty = true;
            let w = s.focus.clone();
            if b == Btn::A {
                s.held = None;
                // Nothing behind it: as if pressed.
                if self.unfolds(&w) { self.unfold_or(w) } else { self.press(w) }
                return;
            }
            if b == Btn::X {
                s.held = None;
                notes::act(notes::Do::Clear);
                return;
            }
            s.held = Some((b, now + REPEAT));
            self.steer(b, true);
            return;
        }
        // A finger held on a tile unfolds it.
        let long = s.touch.as_ref().filter(|t| !t.spent && t.since.elapsed() >= LONG).and_then(|t| Some((t.on.clone()?, t.id == MOUSE)));
        if let Some((w, mouse)) = long
            && (self.unfolds(&w) || Self::is_card(&w))
        {
            // Of a card a finger opens the program; the mouse has its
            // double click for that.
            let card = Self::is_card(&w);
            if card && mouse {
                return;
            }
            if let Some(t) = self.shown.as_mut().and_then(|s| s.touch.as_mut()) {
                t.spent = true;
            }
            self.dirty = true;
            if card { self.open_card(w) } else { self.unfold_or(w) }
        }
    }

    fn hit(&self, at: Pos2) -> Option<(Rect, W)> {
        // What is drawn later lies on top.
        self.shown.as_ref()?.hits.iter().rev().find(|h| h.0.contains(at)).cloned()
    }

    fn touch_down(&mut self, id: i32, x: f32, y: f32) {
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() || s.touch.is_some() {
            return;
        }
        let at = pos2(x / s.ui, y / s.ui);
        if let Some(e) = &mut s.editor {
            s.pad = false;
            s.held = None;
            e.down(id, at);
            self.dirty = true;
            return;
        }
        let hit = self.hit(at);
        let Some(s) = &self.shown else { return };
        let whole = if s.win { window(self.size, s.ui, dash::foot(&s.output)) } else { sheet(self.size, s.ui, s.left, 1.0, dash::foot(&s.output)) };
        let outside = !whole.contains(at);
        if s.edit.is_some() && !matches!(hit, Some((_, W::Peek))) {
            self.untype();
            return;
        }
        if outside {
            self.close(None);
            return;
        }
        let Some(s) = &mut self.shown else { return };
        s.pad = false;
        s.held = None;
        s.hover = None;
        let on = hit.as_ref().map(|h| h.1.clone());
        let twice = s.clicked.take().filter(|c| id == MOUSE && c.1.elapsed() < DOUBLE && c.2.distance(at) < TAP);
        s.touch = Some(Touch { id, start: at, from: at, at, since: Instant::now(), on, spent: twice.is_some(), sliding: false, scroll0: s.scroll });
        self.dirty = true;
        if let Some((k, ..)) = twice {
            self.open_card(W::Line(k));
            return;
        }
        if let Some((r, W::Slider(l))) = hit {
            self.slide_to(r, l, at.x);
        }
    }

    fn slide_to(&mut self, r: Rect, l: Level, x: f32) {
        let t = track(r);
        self.set_level(l, ((x - t.left()) / t.width()).clamp(0.0, 1.0));
    }

    fn touch_move(&mut self, id: i32, x: f32, y: f32) {
        let Some(s) = &mut self.shown else { return };
        if let Some(e) = &mut s.editor {
            e.drag(id, pos2(x / s.ui, y / s.ui));
            self.dirty = true;
            return;
        }
        let (ui, scroll, view) = (s.ui, s.scroll, s.view);
        let (nav, nav_view) = (s.nav, s.nav_view);
        let Some(t) = s.touch.as_mut().filter(|t| t.id == id) else { return };
        let at = pos2(x / ui, y / ui);
        t.at = at;
        self.dirty = true;
        if let Some(W::Slider(l)) = t.on {
            if let Some(r) = s.hits.iter().find(|h| h.1 == W::Slider(l)).map(|h| h.0) {
                self.slide_to(r, l, at.x);
            }
            return;
        }
        if t.sliding {
            if let Some(W::Track(k)) = t.on.clone() {
                self.slide_line(&k, at, true);
            }
            return;
        }
        if !t.spent && at.distance(t.start) > TAP {
            // Along a groove: its value; across it: the page scrolls.
            let d = at - t.start;
            if matches!(&t.on, Some(W::Track(k)) if d.x.abs() > d.y.abs() || s.curves.contains(k)) {
                t.sliding = true;
                t.spent = true;
                return;
            }
            t.spent = true;
            t.start = at;
            t.scroll0 = if nav_view.is_some_and(|v| v.0.contains(at)) { nav } else { scroll };
        }
        if t.spent
            && let Some((view, all)) = nav_view
            && view.contains(t.start)
        {
            s.nav = (t.scroll0 - (at.y - t.start.y)).clamp(0.0, (all - view.height()).max(0.0));
            s.nav_to = s.nav;
            return;
        }
        if t.spent
            && let Some((view, all)) = view
            && view.contains(t.start)
        {
            let to = (t.scroll0 - (at.y - t.start.y)).clamp(0.0, (all - view.height()).max(0.0));
            s.scroll = to;
            s.scroll_to = to;
        }
    }

    fn touch_up(&mut self, id: i32) {
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_none()
            && let Some(e) = &mut s.editor
        {
            let did = e.up(id);
            return self.edited(did);
        }
        let Some(t) = s.touch.take_if(|t| t.id == id) else { return };
        s.drag = None;
        self.dirty = true;
        match t.on {
            Some(W::Slider(_)) | None => {}
            Some(W::Track(k)) if !t.spent => self.slide_line(&k, t.at, false),
            // Swiped aside: away with it.
            Some(W::Line(k)) if t.spent && (t.at.x - t.from.x).abs() > 90.0 && (t.at.x - t.from.x).abs() > 2.0 * (t.at.y - t.from.y).abs() => {
                if let Some((id, None)) = notes::parse(&k) {
                    notes::act(notes::Do::Drop(id));
                }
            }
            Some(w) if !t.spent => {
                if reachable(&w, s.win) {
                    s.focus = w.clone();
                }
                if Self::is_card(&w) {
                    if let (MOUSE, W::Line(k)) = (id, &w) {
                        s.clicked = Some((k.clone(), Instant::now(), t.at));
                    }
                    // With nothing behind it, a click is all there is.
                    if self.unfolds(&w) { self.unfold_or(w) } else { self.press(w) }
                } else {
                    self.press(w);
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, qh: &QueueHandle<Panel>) {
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
        let from = Instant::now();
        let page = page_of(s, &self.parts).filter(|_| s.closing.is_none());
        notes::watch(page.as_deref() == Some(notes::PAGE));
        media::watch(page.as_deref() == Some(media::PAGE));
        load::watch(match page.as_deref() {
            Some(load::PAGE) => load::Watch::Full,
            _ if s.closing.is_some() => load::Watch::No,
            _ => load::Watch::Light,
        });
        let (w, h) = self.size;
        let ppp = self.scale as f32 * s.ui;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32 / s.ui, h as f32 / s.ui))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let page = page_of(s, &self.parts);
        let lines = page.as_ref().map(|p| lines_of(p, &self.read, &self.set, s.choice.as_deref(), s.screen.as_deref()));
        let all = All {
            levels: &self.levels,
            net: &self.net,
            parts: &self.parts,
            title: page.and_then(|p| self.read.get(&p)?["title"].as_str().map(str::to_owned)).unwrap_or_default(),
            lines: lines.unwrap_or_default(),
        };
        let size = self.size;
        self.pics.turn();
        let pics = &mut self.pics;
        let mut out = self.ctx.run_ui(raw, |ui| draw(ui, s, &all, size, pics));
        crate::theme::reshape(&mut out.shapes);
        crate::emoji::dress(&self.ctx, &mut out);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        let px = [(w as f64 * self.scale).round() as u32, (h as f64 * self.scale).round() as u32];
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0, 0.0, 0.0, 0.0]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
        crate::peek::publish("pad-shell-panel", &s.output, &self.gl.gl, px, self.scale as f32);
        wl.frame(qh, wl.clone());
        self.frame_pending = true;
        self.gl.swap(surf, None);
        // How smoothly a motion went, to the log at its end.
        let now = Instant::now();
        let p = &mut self.pace;
        if p.moving {
            p.frames += 1;
            p.worst = p.worst.max(now - p.last);
            p.ours += now - from;
        }
        p.last = now;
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

/// Where a page is entered: a notification or a program before the buttons,
/// a picture to choose from before the lines over it.
fn first(lines: &[Line]) -> String {
    let card = lines.iter().find(|l| matches!(l.kind, Kind::Note { .. } | Kind::Item { .. }));
    let board = lines.iter().find(|l| matches!(l.kind, Kind::Board { .. } | Kind::Tiles { .. })).filter(|l| matches!(l.kind, Kind::Board { .. }));
    card.or(board).or(lines.iter().find(|l| l.live())).map(|l| l.stop()).unwrap_or_default()
}

/// What cards do by the mouse and by a finger.
const BY_HAND: &str = "Клик: раскрыть    2 клика, держать: открыть";

/// Pages made here, not read.
fn own_page(page: &str) -> bool {
    matches!(page, notes::PAGE | tray::PAGE | media::PAGE | today::PAGE | load::PAGE)
}

fn toggled(on: bool) -> Sound {
    if on { Sound::ToggleOn } else { Sound::ToggleOff }
}

/// The sections after ours: first those at the side too.
fn ordered(all: Vec<Part>) -> Vec<Part> {
    let mut rest = all;
    let power = rest.iter().position(|p| p.page == "power").map(|i| rest.remove(i));
    let last = rest.iter().position(|p| p.page == off::PAGE).map(|i| rest.remove(i));
    let part = |page: &str, label: &str| Part { page: page.into(), label: label.into(), value: String::new(), group: String::new() };
    let mut out = vec![power.unwrap_or_else(|| part("power", "Производительность")), part(notes::PAGE, "Уведомления"), part(tray::PAGE, "В фоне")];
    out.extend([part(media::PAGE, "Медиа"), part(today::PAGE, "Сегодня"), part(load::PAGE, "Нагрузка")]);
    out.push(last.unwrap_or_else(|| part(off::PAGE, "Питание")));
    for p in &mut out {
        p.group.clear();
    }
    // Reached from the notifications themselves.
    out.extend(rest.into_iter().filter(|p| p.page != "notes_set"));
    out
}

/// The page the window is at, if it is one of `settings.rs`.
fn page_of(s: &Shown, parts: &[Part]) -> Option<String> {
    let own = parts.get(s.section.checked_sub(SECTIONS)?)?;
    Some(s.stack.last().unwrap_or(&own.page).clone())
}

fn lines_of(
    page: &str,
    read: &HashMap<String, Value>,
    set: &[(String, String, Value, Instant)],
    choice: Option<&str>,
    screen: Option<&str>,
) -> Vec<Line> {
    match page {
        notes::PAGE => return notes::page(choice),
        tray::PAGE => return tray::page(choice),
        media::PAGE => return media::page(),
        today::PAGE => return today::page(),
        load::PAGE => return load::page(),
        _ => {}
    }
    let mut set: Vec<(String, Value)> = set.iter().filter(|x| x.0 == page).map(|x| (x.1.clone(), x.2.clone())).collect();
    set.extend(screen.map(|v| ("screens".to_owned(), json!(v))));
    read.get(page).map(|v| settings::lines(v, &set, choice)).unwrap_or_default()
}

fn rows<'a>(l: List, levels: &'a Levels, net: &'a Net) -> &'a [Row] {
    match l {
        List::Wifi => &net.networks,
        List::Bluetooth => &net.devices,
        List::Output => &levels.outputs,
    }
}

// ------------------------------------------------------------ drawing

/// The sheet, `k` of the way in (points).
fn sheet(size: (u32, u32), ui: f32, left: bool, k: f32, foot: Option<Foot>) -> Rect {
    let mut free = free(size, ui);
    if let Some(f) = foot.filter(|f| stands(size, ui, left, f)) {
        // A bubble has a margin of its own there.
        free = Foot { gap: if margin() > 0.0 { 0.0 } else { f.gap }, ..f }.leave(free, ui);
    }
    let (w, h) = (free.width(), free.height());
    // A bubble keeps off the screen's edges, as the theme has it.
    let mg = margin().min(h / 6.0);
    let sw = WIDTH.min(w * 0.9 - mg);
    let x = if left { mg - (sw + mg) * (1.0 - k) } else { w - (sw + mg) * k };
    Rect::from_min_size(pos2(x, free.top() + mg), vec2(sw, h - mg * 2.0))
}

/// Is the apps dock over or under the sheet? Beside it there is room to the
/// very edge.
fn stands(size: (u32, u32), ui: f32, left: bool, f: &Foot) -> bool {
    let (w, mg) = (size.0 as f32 / ui, margin());
    let sw = WIDTH.min(w * 0.9 - mg) + mg * 2.0;
    f.side.flat() && if left { f.from / ui < sw } else { f.to / ui > w - sw }
}

/// The screen but for the dock, points.
fn free(size: (u32, u32), ui: f32) -> Rect {
    let (w, h) = (size.0 as f32 / ui, size.1 as f32 / ui);
    let (top, bottom) = crate::bar::strip();
    Rect::from_min_max(pos2(0.0, top / ui), pos2(w, h - bottom / ui))
}

/// Off the edges: only as a bubble.
fn margin() -> f32 {
    let t = crate::theme::get();
    if t.panel_bubble { t.margin.max(8.0) } else { 0.0 }
}

/// A part of the panel as see-through as all of it.
fn panel_back(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    crate::theme::get().on_panel(r, g, b, a)
}

/// A slider's groove within its line.
fn track(r: Rect) -> Rect {
    Rect::from_min_max(pos2(r.left() + 46.0, r.center().y - 5.0), pos2(r.right() - 54.0, r.center().y + 5.0))
}

/// One line, cut with "…".
pub fn line(p: &Painter, at: Pos2, align: Align2, text: &str, size: f32, c: Color32, width: f32) -> Rect {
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

struct Draw<'a> {
    p: Painter,
    hits: Vec<(Rect, W)>,
    focus: Option<&'a W>,
    hover: Option<Pos2>,
    clip: Rect,
    pics: &'a mut Textures,
}

impl Draw<'_> {
    /// Something to choose, with its ring when the pad is on it.
    fn hit(&mut self, r: Rect, w: W, round: f32) {
        if self.focus == Some(&w) {
            self.p.rect_stroke(r.expand(2.0), round + 2.0, Stroke::new(2.5, FOCUS), StrokeKind::Outside);
        }
        let seen = r.intersect(self.clip);
        if self.hover.is_some_and(|h| seen.contains(h)) && !matches!(w, W::Track(_) | W::Mute(_)) {
            self.p.rect_filled(r, round, Color32::from_white_alpha(10));
        }
        if seen.is_positive() {
            self.hits.push((seen, w));
        }
    }
}

/// The window, when it is one (points).
fn window(size: (u32, u32), ui: f32, foot: Option<Foot>) -> Rect {
    let mut free = free(size, ui);
    if let Some(f) = foot {
        free = f.leave(free, ui);
    }
    Rect::from_center_size(free.center(), (free.size() - vec2(40.0, 32.0)).min(WINDOW))
}

/// How the sheet's corners at that end meet the apps dock, as radii (points).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Joint {
    /// Flared out along what it stands on, at its inner side.
    inner: f32,
    /// Nothing under its inner corner: it may be as round as this.
    air: Option<f32>,
    /// Flared down the screen's side, where the dock ends short of it.
    outer: f32,
}

impl Joint {
    /// `k`: the radius wanted.
    fn of(foot: Option<Foot>, stands: bool, r: Rect, ui: f32, width: f32, left: bool, k: f32) -> Joint {
        let Some(f) = foot else { return Joint { inner: k, air: None, outer: 0.0 } };
        let (l, e) = (f.from / ui, f.to / ui);
        // What of the dock is beyond the sheet's inner side, and what is
        // left to the screen's side on the other.
        let (past, short, ends) = if left { (e - r.right(), l, width - e) } else { (r.left() - l, width - e, l) };
        if !stands {
            // Both go to the same edge: half of what is between for each.
            let between = if left { l - r.right() } else { r.left() - e };
            return Joint { inner: k.min(between.max(0.0) / 2.0), air: None, outer: 0.0 };
        }
        // The dock's own round corner wants its half.
        let room = if ends < 0.5 { past } else { past / 2.0 };
        Joint {
            inner: if past > 0.5 { k.min(room) } else { 0.0 },
            air: (past <= 0.5).then_some(-past.min(0.0) / 2.0),
            outer: if short > 0.5 { k.min(short / 2.0) } else { 0.0 },
        }
    }
}

/// What there is to draw.
struct All<'a> {
    levels: &'a Levels,
    net: &'a Net,
    parts: &'a [Part],
    title: String,
    lines: Vec<Line>,
}

fn draw(ui: &mut egui::Ui, s: &mut Shown, all: &All, size: (u32, u32), pics: &mut Textures) {
    let k = s.out();
    if s.editor.is_some() {
        return placing(ui, s, size, k);
    }
    let m = s.morph();
    let foot = dash::foot(&s.output);
    let (a, b) = (sheet(size, s.ui, s.left, k, foot), window(size, s.ui, foot));
    let r = Rect::from_min_max(a.min + (b.min - a.min) * m, a.max + (b.max - a.max) * m);
    let p = ui.painter().clone();
    p.rect_filled(ui.max_rect(), 0.0, Color32::from_black_alpha((BACKDROP_SHEET as f32 * k + (BACKDROP_MOST - BACKDROP_SHEET) as f32 * m) as u8));
    // The dock over the dim and the blur, as it is under them, and the
    // panel's own shape.
    let t = crate::theme::get();
    let full = crate::bar::full_on(&s.output);
    // The corners as big as the dock's.
    let corner = t.edge_round / s.own;
    let back = t.panel();
    // All behind it is blurred, the docks as well: drawn again over it, the
    // ones below fading. Else they stay as they are, and only dim.
    let again = crate::theme::backdrop_blur();
    let by = (again && s.closing.is_none()).then_some(s.output.as_str());
    // The docks are under the dim and the panel over it: one with them, it
    // takes on the same, or it would be lighter where they meet.
    let back = if t.as_dock && !again {
        let lit = 1.0 - BACKDROP_SHEET as f32 / 255.0 * k * (1.0 - m);
        let c = |v: u8| (v as f32 * lit).round() as u8;
        Color32::from_rgba_premultiplied(c(back.r()), c(back.g()), c(back.b()), back.a())
    } else {
        back
    };
    crate::bar::cover(by);
    dash::cover(by);
    // Its back, for the blur it shares with the docks.
    let mut backs = Vec::new();
    let mut back_of = |f: &mut dyn FnMut()| {
        if crate::glass::panel() {
            backs.extend(crate::glass::record(f).1);
        } else {
            f();
        }
    };
    let screen = ui.max_rect();
    // The apps dock has what the dock bar leaves, and that the corners it
    // does not stand in.
    let area = self::free(size, s.ui);
    let to_bar = dash::bar_free(&s.output, s.ui);
    // Off the edges it is a card: round all the way.
    let round = if margin() > 0.0 { ROUND } else { ROUND * m };
    if margin() > 0.0 {
        if again {
            crate::bar::paint_beside(ui, s.ui, full, to_bar);
            dash::paint_beside(&p, &s.output, s.ui, area, None, pics);
        }
        back_of(&mut || crate::glass::filled(&p, r, round, back));
    } else {
        let r = edge::snap(&p, r);
        // Flares go as soon as it leaves the edges.
        let k = corner * (1.0 - m * 4.0).max(0.0);
        // Flared, and nothing to flow into at that end: round instead.
        let (top, bottom) = crate::bar::joins(&s.output);
        let flared = |joined: bool| t.panel_corners == Corners::Out && joined;
        // The dock's own flare on this side gives way to the panel's: with
        // the panel still out, they are in the same place.
        let free = if s.left { r.right() + k..=f32::INFINITY } else { f32::NEG_INFINITY..=r.left() - k };
        let free = if t.panel_corners == Corners::Out { free } else if s.left { r.right()..=f32::INFINITY } else { f32::NEG_INFINITY..=r.left() };
        // The apps dock: the sheet stands on it (hangs from it), or goes to
        // the edge beside it.
        let on = foot.filter(|f| stands(size, s.ui, s.left, f));
        let off_bar = on.is_some_and(|f| (f.side == Side::Bottom) == (crate::bar::strip().1 > 0.0));
        let free: egui::Rangef = if m > 0.0 || off_bar { egui::Rangef::EVERYTHING } else { free.into() };
        let by = (m == 0.0).then_some(dash::Sheet { left: r.left(), right: r.right(), stands: on.is_some() });
        if again {
            crate::bar::paint_beside(ui, s.ui, full, free.intersection(to_bar));
            dash::paint_beside(&p, &s.output, s.ui, area, by, pics);
        } else {
            // They leave it its corners themselves.
            let flat = foot.is_some_and(|f| f.side.flat());
            let dock = by.filter(|_| flat).map(|b| (egui::Rangef::new(b.left * s.ui, b.right * s.ui), b.stands));
            crate::stick::sit("panel", &s.output, egui::Rangef::new(free.min * s.ui, free.max * s.ui), dock);
        }
        let j = Joint::of(foot.filter(|f| f.joins && f.side.flat()), on.is_some(), r, s.ui, screen.width(), s.left, k);
        // The end it is at is as the dock has it, the other as before.
        let above = foot.is_some_and(|f| f.side == Side::Top);
        let mine = |joined: bool| if on.is_some() { on.is_some_and(|f| f.joins) && j.inner > 0.0 } else { joined };
        let (top, bottom) = if above { (mine(top), bottom) } else { (top, mine(bottom)) };
        let (kt, kb) = if above { (j.inner, k) } else { (k, j.inner) };
        let outer = ROUND * t.round * m;
        let inner = |joined: bool| if t.panel_corners == Corners::Square || flared(joined) { outer } else { corner * (1.0 - m) + outer };
        let (mut a, mut b) = (inner(top), inner(bottom));
        if let Some(air) = j.air.filter(|_| m == 0.0) {
            let c = if above { &mut a } else { &mut b };
            *c = c.min(air);
        }
        back_of(&mut || edge::body(&p, r, if s.left { [outer, a, b, outer] } else { [a, outer, outer, b] }, back));
        let (x, dx) = if s.left { (r.right(), 1.0) } else { (r.left(), -1.0) };
        if flared(top) {
            back_of(&mut || edge::flare(&p, pos2(x, r.top()), vec2(dx, 1.0), kt, back));
        }
        if flared(bottom) {
            back_of(&mut || edge::flare(&p, pos2(x, r.bottom()), vec2(dx, -1.0), kb, back));
        }
        // The dock ends short of the screen's side: into that, past the sheet.
        if t.panel_corners == Corners::Out && j.outer > 0.0 {
            let (y, dy) = if above { (r.top(), -1.0) } else { (r.bottom(), 1.0) };
            back_of(&mut || edge::flare(&p, pos2(if s.left { screen.left() } else { screen.right() }, y), vec2(dx, dy), j.outer, back));
        }
    }
    crate::glass::put("panel", &s.output, s.ui, backs);
    let focus = s.pad.then(|| s.focus.clone());
    let mut d = Draw { p: p.with_clip_rect(r), hits: Vec::new(), focus: focus.as_ref(), hover: s.hover, clip: r, pics };
    // One fades into the other on the way, each laid out as it will stand.
    if m < 0.5 {
        d.p.multiply_opacity(1.0 - m * 2.0);
        let x = if s.left { r.left() } else { r.right() - a.width() };
        side(&mut d, s, all, Rect::from_min_size(pos2(x, r.top()), a.size()));
    } else {
        d.p.multiply_opacity(m * 2.0 - 1.0);
        big(&mut d, s, all, Rect::from_center_size(r.center(), b.size()));
    }
    if m > 0.0 || margin() > 0.0 {
        p.rect_stroke(r, round, Stroke::new(1.0, Color32::from_white_alpha((26.0 * m) as u8)), StrokeKind::Inside);
    }
    s.hits = std::mem::take(&mut d.hits);
    // Not while it moves: things are not where they will be.
    if k < 1.0 || (m > 0.0 && m < 1.0) {
        s.hits.clear();
    }
}

/// The dock's items being placed, over all else.
fn placing(ui: &mut egui::Ui, s: &mut Shown, size: (u32, u32), k: f32) {
    s.hits.clear();
    let mut free = free(size, s.ui);
    if let Some(f) = dash::foot(&s.output) {
        free = f.leave(free, s.ui);
    }
    // From the window it is as dim already.
    let Some(e) = &mut s.editor else { return };
    let k = if e.alone || s.closing.is_some() { k } else { 1.0 };
    ui.painter().rect_filled(ui.max_rect(), 0.0, Color32::from_black_alpha((BACKDROP_MOST as f32 * k) as u8));
    // The real one gives way: this is drawn in its place.
    crate::bar::cover(s.closing.is_none().then_some(s.output.as_str()));
    dash::cover(None);
    let mut show = || e.draw(ui, s.ui, &s.output, free, k);
    let backs = if crate::glass::panel() {
        crate::glass::record(show).1
    } else {
        show();
        Vec::new()
    };
    crate::glass::put("panel", &s.output, s.ui, backs);
}

/// What the buttons do, or what there is to say.
fn foot(p: &Painter, s: &Shown, c: Rect, words: &str) {
    let at = c.left_bottom();
    match &s.say {
        Some((text, bad, _)) => {
            let g = p.layout(text.clone(), FontId::proportional(12.5), if *bad { BAD } else { FG }, c.width());
            p.galley(at - vec2(0.0, g.size().y), g, FG);
        }
        None => {
            let words = if s.keys { for_keys(words) } else { words.to_owned() };
            line(p, at, Align2::LEFT_BOTTOM, &words, 12.0, DIM, c.width());
        }
    }
}

/// The hints' buttons as a keyboard's keys.
fn for_keys(words: &str) -> String {
    let one = |w: &str| {
        let (b, end) = w.strip_suffix(':').map_or((w, ""), |b| (b, ":"));
        let k = match b {
            "A" | "RT" => "Enter",
            "B" => "Esc",
            "X" => "Del",
            "Y" => "Shift+Enter",
            "LB/RB" | "R3" => "Tab",
            "Menu" => "F11",
            _ => return w.to_owned(),
        };
        format!("{k}{end}")
    };
    words.split(' ').map(one).collect::<Vec<_>>().join(" ")
}

/// What kind of line is chosen.
fn focused<'a>(s: &Shown, lines: &'a [Line]) -> Option<&'a Kind> {
    let W::Line(k) = &s.focus else { return None };
    lines.iter().find(|l| l.has(k)).map(|l| &l.kind)
}

/// The sheet at the side.
fn side(d: &mut Draw, s: &mut Shown, all: &All, r: Rect) {
    let p = d.p.clone();
    // Sections along the outer edge.
    let rail = if s.left {
        Rect::from_min_max(r.min, pos2(r.left() + RAIL, r.bottom()))
    } else {
        Rect::from_min_max(pos2(r.right() - RAIL, r.top()), r.max)
    };
    if margin() > 0.0 {
        // Its outer corners as round as the card's.
        let c = ROUND as u8;
        let corners = if s.left { egui::CornerRadius { nw: c, sw: c, ne: 0, se: 0 } } else { egui::CornerRadius { ne: c, se: c, nw: 0, sw: 0 } };
        p.rect_filled(rail, corners, panel_back(NAV_BACK.0, NAV_BACK.1, NAV_BACK.2, 255));
    } else {
        // An island around the icons: a strip would end at the dock in a seam.
        let tall = (AT_SIDE - 1) as f32 * 54.0 + 52.0;
        p.rect_filled(Rect::from_min_size(pos2(rail.center().x - 26.0, rail.top() + 14.0), vec2(52.0, tall)), 16.0, boxed());
    }
    for n in 0..AT_SIDE {
        let b = Rect::from_center_size(pos2(rail.center().x, rail.top() + 40.0 + n as f32 * 54.0), vec2(44.0, 44.0));
        let on = s.section == n;
        if on {
            p.rect_filled(b, 12.0, ACCENT);
        }
        let c = if on { Color32::WHITE } else { DIM };
        let page = n.checked_sub(SECTIONS).map_or("quick", |i| all.parts[i].page.as_str());
        part_icon(&p, b.center(), 22.0, c, page);
        let new = if page == notes::PAGE { notes::unread() } else { 0 };
        if new > 0 && !on {
            let at = b.right_top() + vec2(-9.0, 10.0);
            p.circle_filled(at, 8.5, BAD);
            line(&p, at, Align2::CENTER_CENTER, &new.min(99).to_string(), 10.0, Color32::from_rgb(30, 8, 8), 20.0);
        }
        d.hit(b, W::Section(n), 12.0);
    }
    line(&p, pos2(rail.center().x, rail.bottom() - 12.0), Align2::CENTER_BOTTOM, if s.keys { "Tab" } else { "LB / RB" }, 10.0, DIM, RAIL);
    let c = if s.left {
        Rect::from_min_max(pos2(rail.right(), r.top()), r.max)
    } else {
        Rect::from_min_max(r.min, pos2(rail.left(), r.bottom()))
    }
    .shrink2(vec2(pad(), 14.0));
    let title = match s.section.checked_sub(SECTIONS).and_then(|i| all.parts.get(i)) {
        None => OWN[0],
        Some(x) if s.stack.is_empty() => x.label.as_str(),
        Some(_) => all.title.as_str(),
    };
    line(&p, c.left_top(), Align2::LEFT_TOP, title, 19.0, FG, c.width() - 50.0);
    let b = Rect::from_center_size(pos2(c.right() - 17.0, c.top() + 11.0), vec2(34.0, 34.0));
    expand_icon(&p, b.center(), 17.0, DIM, true);
    d.hit(b, W::Expand, 10.0);
    let quick = tile_words(&s.focus);
    // There is no room for all of it.
    let quick = format!("{quick}{}    B закрыть", if quick.contains("X ") { "" } else { "    Menu в окно" });
    let words = match (s.section, s.open_list()) {
        (0, Some(List::Output)) => "A выбрать    B свернуть",
        (0, Some(_)) => "A подключить    B свернуть",
        (0, None) => quick.as_str(),
        _ => match focused(s, &all.lines) {
            Some(Kind::Note { .. } | Kind::Item { .. }) if !s.pad => BY_HAND,
            Some(Kind::Note { .. }) => "A открыть    X убрать    Y раскрыть    B закрыть",
            Some(Kind::Item { .. }) => "A открыть    Y меню    Menu в окно    B закрыть",
            Some(Kind::Act { .. }) => "A выбрать    B свернуть",
            Some(Kind::Player(_)) if s.keys => "A пауза    ◀ ▶ трек    B закрыть",
            Some(Kind::Player(_)) => "A пауза    ◀ ▶ трек    X Y ∓10 с    B закрыть",
            Some(Kind::Month(_)) => "◀ ▶ месяц    A сегодня    Menu в окно    B закрыть",
            Some(Kind::Weather(_)) => "◀ ▶ часы, неделя    A город    B закрыть",
            None if s.stack.is_empty() => "Menu в окно    B закрыть",
            Some(Kind::Button { .. } | Kind::Link { .. }) => "A выбрать    Menu в окно    B закрыть",
            _ if !s.stack.is_empty() => "A выбрать    ◀ ▶ изменить    B назад",
            _ => "A выбрать    ◀ ▶ изменить    Menu в окно    B закрыть",
        },
    };
    foot(&p, s, c, words);
    let body = Rect::from_min_max(pos2(c.left(), c.top() + 38.0), pos2(c.right(), c.bottom() - 40.0));
    if let Some(e) = s.edit.as_ref().filter(|e| e.id != FIND) {
        // Alone: the page would show through.
        d.hits.clear();
        field(d, e, body, s.keys);
    } else if s.section == 0 {
        quick_section(d, s, all.levels, all.net, body);
    } else {
        // Room for the bar of the page's length.
        page_section(d, s, &all.lines, body.with_max_x(body.right() + 6.0));
    }
}

/// A value pair's place on a graph.
fn graph_at(g: Rect, lo: [f64; 2], hi: [f64; 2], p: [f64; 2]) -> Pos2 {
    let k = |i: usize| ((p[i] - lo[i]) / (hi[i] - lo[i]).max(1e-6)).clamp(0.0, 1.0) as f32;
    pos2(g.left() + g.width() * k(0), g.bottom() - g.height() * k(1))
}

/// Point `i` put at `p` (within the bounds); the others give way so the
/// line never goes down.
fn push_point(points: &[[f64; 2]], i: usize, p: [f64; 2], lo: [f64; 2], hi: [f64; 2]) -> Vec<[f64; 2]> {
    let mut v = points.to_vec();
    let Some(c) = v.get_mut(i) else { return v };
    *c = [p[0].clamp(lo[0], hi[0]), p[1].clamp(lo[1], hi[1])];
    let c = *c;
    for q in &mut v[i + 1..] {
        *q = [q[0].max(c[0]), q[1].max(c[1])];
    }
    for q in &mut v[..i] {
        *q = [q[0].min(c[0]), q[1].min(c[1])];
    }
    v
}

/// A graph line: its name, the grid, the curve, now, the points.
#[allow(clippy::too_many_arguments)]
fn curve(p: &Painter, r: Rect, g: Rect, l: &Line, (points, lo, hi, unit, now): (&[[f64; 2]], [f64; 2], [f64; 2], &[String; 2], Option<f64>), chosen: Option<usize>, grab: bool, fade: f32) {
    let (fg, dim) = (FG.gamma_multiply(fade), DIM.gamma_multiply(fade));
    p.rect_filled(r, 12.0, boxed().gamma_multiply(fade));
    line(p, pos2(r.left() + 14.0, r.top() + 20.0), Align2::LEFT_CENTER, &l.label, 14.5, fg, r.width() * 0.5);
    let at = |v: [f64; 2]| graph_at(g, lo, hi, v);
    let num = |v: f64, u: &str| format!("{v:.0} {u}");
    // The chosen point's values, else what the line says.
    let top = match chosen.and_then(|i| points.get(i)) {
        Some(c) => format!("{}:  {}", num(c[0], &unit[0]), num(c[1], &unit[1])),
        None => l.hint.clone(),
    };
    line(p, pos2(r.right() - 16.0, r.top() + 20.0), Align2::RIGHT_CENTER, &top, 12.5, if chosen.is_some() { fg } else { dim }, r.width() * 0.48);
    let faint = Stroke::new(1.0, Color32::from_white_alpha(14));
    for k in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let y = g.bottom() - g.height() * k;
        p.hline(g.left()..=g.right(), y, faint);
        if k == 0.0 || k == 0.5 || k == 1.0 {
            let v = lo[1] + (hi[1] - lo[1]) * k as f64;
            line(p, pos2(g.left() - 8.0, y), Align2::RIGHT_CENTER, &num(v, &unit[1]), 10.5, dim, 40.0);
        }
    }
    let mut t = (lo[0] / 10.0).ceil() * 10.0;
    while t <= hi[0] {
        let x = at([t, lo[1]]).x;
        p.vline(x, g.top()..=g.bottom(), faint);
        line(p, pos2(x, g.bottom() + 12.0), Align2::CENTER_CENTER, &format!("{t:.0}"), 10.5, dim, 30.0);
        t += 10.0;
    }
    line(p, pos2(g.right(), g.bottom() + 12.0), Align2::RIGHT_CENTER, "", 10.5, dim, 30.0);
    if points.is_empty() {
        return;
    }
    // Flat before the first point and after the last.
    let mut path = vec![at([lo[0], points[0][1]])];
    path.extend(points.iter().map(|v| at(*v)));
    path.push(at([hi[0], points[points.len() - 1][1]]));
    let mut m = egui::Mesh::default();
    let fill = ACCENT.gamma_multiply(0.22 * fade);
    for (n, q) in path.iter().enumerate() {
        m.colored_vertex(*q, fill);
        m.colored_vertex(pos2(q.x, g.bottom()), ACCENT.gamma_multiply(0.04 * fade));
        if n > 0 {
            let b = (n as u32) * 2;
            m.add_triangle(b - 2, b - 1, b);
            m.add_triangle(b - 1, b, b + 1);
        }
    }
    p.add(m);
    p.add(egui::Shape::line(path, Stroke::new(2.5, ACCENT.gamma_multiply(fade))));
    if let Some(t) = now.filter(|t| (lo[0]..=hi[0]).contains(t)) {
        let x = at([t, lo[1]]).x;
        let mut y = g.top();
        while y < g.bottom() {
            p.vline(x, y..=(y + 4.0).min(g.bottom()), Stroke::new(1.2, BAD.gamma_multiply(0.8 * fade)));
            y += 8.0;
        }
        let v = {
            let k = points.partition_point(|q| q[0] < t);
            match (k.checked_sub(1).and_then(|i| points.get(i)), points.get(k)) {
                (Some(a), Some(b)) if b[0] > a[0] => a[1] + (b[1] - a[1]) * (t - a[0]) / (b[0] - a[0]),
                (Some(a), _) => a[1],
                (None, Some(b)) => b[1],
                _ => 0.0,
            }
        };
        p.circle_filled(at([t, v]), 4.5, BAD.gamma_multiply(fade));
        line(p, pos2(x, g.top() - 9.0), Align2::CENTER_CENTER, &num(t, &unit[0]), 10.5, BAD.gamma_multiply(fade), 60.0);
    }
    for (i, v) in points.iter().enumerate() {
        let c = at(*v);
        if chosen == Some(i) {
            p.circle_filled(c, 10.0, if grab { FOCUS } else { Color32::WHITE });
            p.circle_stroke(c, 13.0, Stroke::new(2.0, FOCUS));
        } else {
            p.circle_filled(c, 6.5, Color32::WHITE.gamma_multiply(fade));
            p.circle_stroke(c, 6.5, Stroke::new(2.0, ACCENT.gamma_multiply(fade)));
        }
    }
}

/// Where the list of sections is to be for this one to be seen, and its
/// neighbours with it.
fn in_sight(now: f32, top: f32, h: f32) -> f32 {
    let (least, most) = (top + NAV_H * 2.0 + NAV_PAD - h, top - NAV_H - NAV_PAD);
    now.max(least).min(most.max(0.0))
}

/// From the colour at one height to nothing at the other.
fn shade(p: &Painter, r: Rect, from: f32, to: f32, c: Color32) {
    let mut m = egui::Mesh::default();
    for (y, c) in [(from, c), (to, Color32::TRANSPARENT)] {
        m.colored_vertex(pos2(r.left(), y), c);
        m.colored_vertex(pos2(r.right(), y), c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 2, 3);
    p.add(m);
}

/// The window: sections by name, the chosen one beside them.
/// The search field over the window's sections: its words, a magnifier
/// after them.
fn find_field(d: &mut Draw, s: &Shown, r: Rect) {
    let p = d.p.clone();
    p.rect_filled(r, 11.0, boxed());
    let typing = s.edit.as_ref().filter(|e| e.id == FIND);
    if typing.is_some() {
        p.rect_stroke(r, 11.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
    }
    let x = r.left() + 14.0;
    let most = r.width() - 14.0 - 34.0;
    let mid = r.center().y;
    // The magnifier keeps to the right end.
    match typing {
        Some(e) => {
            let font = FontId::proportional(14.5);
            let before: String = e.text.chars().take(e.at).collect();
            let caret = p.layout_no_wrap(before, font.clone(), FG).size().x;
            let shift = (caret - most + 4.0).max(0.0);
            let q = p.with_clip_rect(Rect::from_min_max(pos2(x, r.top()), pos2(x + most, r.bottom())).intersect(p.clip_rect()));
            let g = p.layout_no_wrap(e.text.clone(), font, FG);
            q.galley(pos2(x - shift, mid - g.size().y / 2.0), g, FG);
            q.rect_filled(Rect::from_center_size(pos2(x - shift + caret + 1.0, mid), vec2(2.0, 20.0)), 1.0, FOCUS);
        }
        None if !s.query.is_empty() => {
            line(&p, pos2(x, mid), Align2::LEFT_CENTER, &s.query, 14.5, FG, most);
        }
        None => {
            line(&p, pos2(x, mid), Align2::LEFT_CENTER, "Поиск", 14.5, DIM, most);
        }
    }
    magnifier_icon(&p, pos2(r.right() - 22.0, mid), 17.0, DIM);
    d.hit(r, W::Search, 11.0);
}

/// A magnifier: a ring and its handle.
pub fn magnifier_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let o = c - vec2(s * 0.08, s * 0.08);
    p.circle_stroke(o, s * 0.32, pen(s, col));
    let d = vec2(1.0, 1.0).normalized();
    p.line_segment([o + d * s * 0.32, o + d * s * 0.62], pen(s * 1.15, col));
}

fn big(d: &mut Draw, s: &mut Shown, all: &All, r: Rect) {
    let p = d.p.clone();
    let side = Rect::from_min_max(r.min, pos2(r.left() + NAV, r.bottom()));
    let t = crate::theme::get();
    let back = panel_back(NAV_BACK.0, NAV_BACK.1, NAV_BACK.2, 255);
    let side = edge::snap(&p, side);
    let outer = ROUND * t.round;
    let inner = if t.panel_corners == Corners::In { t.edge_round } else { 0.0 };
    edge::body(&p, side, [outer, inner, inner, outer], back);
    if t.panel_corners == Corners::Out {
        edge::flare(&p, side.right_top(), vec2(1.0, 1.0), t.edge_round, back);
        edge::flare(&p, side.right_bottom(), vec2(1.0, -1.0), t.edge_round, back);
    }
    // Search, over the sections.
    let search = Rect::from_min_size(side.min + vec2(12.0, NAV_PAD), vec2(NAV - 24.0, FIND_H));
    find_field(d, s, search);
    // Down to where the window's round corner leaves the list its width.
    let cut = outer - (outer * outer - (outer - 8.0).max(0.0).powi(2)).sqrt();
    let nav = Rect::from_min_max(pos2(side.left(), search.bottom() + 2.0), side.max - vec2(0.0, cut));
    let finding = !s.query.is_empty();
    let n = if finding { s.found.len() } else { SECTIONS + all.parts.len() };
    let top_of = |i: usize| if finding { NAV_PAD + i as f32 * FOUND_H } else { nav_top(&all.parts, i) };
    let row = if finding { FOUND_H } else { NAV_H };
    let new = Some(notes::unread()).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
    let tall = if n == 0 { 0.0 } else { top_of(n - 1) + row - 5.0 + NAV_PAD };
    let at = if finding { s.found_at } else { s.section };
    let on_it = s.pad && matches!(s.focus, W::Section(_) | W::Found(_));
    if s.nav_at.is_none_or(|(i, pad)| i != at || (on_it && !pad)) {
        s.nav_to = in_sight(if s.nav_at.is_none() && finding { 0.0 } else { s.nav_to }, top_of(at), nav.height());
        if s.nav_at.is_none() {
            s.nav = s.nav_to;
        }
    }
    s.nav_at = Some((at, on_it));
    let most = (tall - nav.height()).max(0.0);
    s.nav_to = s.nav_to.clamp(0.0, most);
    s.nav = s.nav.clamp(0.0, most);
    s.nav_view = Some((nav, tall));
    let (whole, clip) = (d.p.clone(), d.clip);
    d.p = whole.with_clip_rect(nav.intersect(whole.clip_rect()));
    d.clip = nav.intersect(clip);
    let p = d.p.clone();
    if finding && n == 0 {
        line(&p, pos2(nav.left() + 24.0, nav.top() + NAV_PAD + 14.0), Align2::LEFT_CENTER, "Ничего не нашлось", 13.5, DIM, NAV - 48.0);
    }
    for i in 0..n {
        let top = nav.top() + top_of(i) - s.nav;
        let b = Rect::from_min_size(pos2(nav.left() + 12.0, top), vec2(NAV - 24.0, row - 5.0));
        if finding {
            if !b.expand(6.0).intersects(nav) {
                continue;
            }
            let f = &s.found[i];
            let on = s.found_at == i && matches!(s.focus, W::Found(_));
            if on {
                p.rect_filled(b, 11.0, ACCENT);
            }
            let (c, dim) = if on { (Color32::WHITE, Color32::from_rgb(215, 226, 250)) } else { (FG, DIM) };
            part_icon(&p, pos2(b.left() + 21.0, b.center().y), 20.0, if on { c } else { dim }, &f.section);
            let x = b.left() + 42.0;
            let w = b.right() - x - 8.0;
            line(&p, pos2(x, b.top() + 15.0), Align2::LEFT_CENTER, &f.label, 14.0, c, w);
            let place = if f.key.is_empty() {
                "Раздел".to_owned()
            } else {
                [f.title.as_str(), f.head.as_str()].iter().filter(|t| !t.is_empty() && **t != f.label).copied().collect::<Vec<_>>().join(" · ")
            };
            line(&p, pos2(x, b.bottom() - 13.0), Align2::LEFT_CENTER, &place, 11.0, dim, w);
            d.hit(b, W::Found(i), 11.0);
            continue;
        }
        // A group's name over its first.
        if let Some(j) = i.checked_sub(SECTIONS).filter(|&j| group_starts(&all.parts, j)) {
            let at = pos2(nav.left() + 22.0, top - NAV_HEAD / 2.0 - 3.0);
            line(&p, at, Align2::LEFT_CENTER, &all.parts[j].group.to_uppercase(), 11.0, Color32::from_rgb(140, 175, 245), NAV - 40.0);
        }
        if !b.expand(6.0).intersects(nav) {
            continue;
        }
        let on = s.section == i;
        if on {
            p.rect_filled(b, 11.0, ACCENT);
        }
        let (c, dim) = if on { (Color32::WHITE, Color32::from_rgb(215, 226, 250)) } else { (FG, DIM) };
        let (page, name, value) = match i.checked_sub(SECTIONS).map(|i| &all.parts[i]) {
            Some(x) if x.page == notes::PAGE => (x.page.as_str(), x.label.as_str(), new.as_str()),
            Some(x) => (x.page.as_str(), x.label.as_str(), x.value.as_str()),
            None => ("quick", OWN[i], ""),
        };
        part_icon(&p, pos2(b.left() + 21.0, b.center().y), 20.0, if on { c } else { dim }, page);
        let x = b.left() + 42.0;
        let w = line(&p, pos2(x, b.center().y), Align2::LEFT_CENTER, name, 14.5, c, b.right() - x - 8.0).right();
        if b.right() - w > 40.0 && !value.is_empty() {
            line(&p, pos2(b.right() - 10.0, b.center().y), Align2::RIGHT_CENTER, value, 11.0, dim, b.right() - w - 20.0);
        }
        d.hit(b, W::Section(i), 11.0);
    }
    // There is more that way.
    let inner = nav.shrink2(vec2(8.0, 0.0));
    let fade = Color32::from_rgb(NAV_BACK.0, NAV_BACK.1, NAV_BACK.2);
    for (edge, dir, left) in [(nav.top(), 1.0, s.nav), (nav.bottom(), -1.0, most - s.nav)] {
        let k = (left / 24.0).clamp(0.0, 1.0);
        if k > 0.0 {
            shade(&p, inner, edge, edge + dir * 30.0, fade.gamma_multiply(k * back.a() as f32 / 255.0));
            let c = pos2(inner.center().x, edge + dir * 8.0);
            let tip = [(-6.0, 2.5), (0.0, -2.5), (6.0, 2.5)].map(|(x, y)| c + vec2(x, y * dir));
            p.add(egui::Shape::line(tip.to_vec(), Stroke::new(1.8, DIM.gamma_multiply(k))));
        }
    }
    (d.p, d.clip) = (whole.clone(), clip);
    let p = whole;
    let c = Rect::from_min_max(pos2(nav.right(), r.top()), r.max).shrink2(vec2(22.0, 16.0));
    // Title, back, to the side, close.
    let mid = c.top() + 12.0;
    let mut x = c.left();
    if !s.stack.is_empty() {
        let b = Rect::from_center_size(pos2(x + 14.0, mid), vec2(34.0, 34.0));
        p.add(egui::Shape::line([(4.0, -7.0), (-3.0, 0.0), (4.0, 7.0)].map(|(x, y)| b.center() + vec2(x, y)).to_vec(), Stroke::new(2.0, FG)));
        d.hit(b, W::Back, 10.0);
        x += 38.0;
    }
    let title = match s.section.checked_sub(SECTIONS).and_then(|i| all.parts.get(i)) {
        None => OWN[0],
        Some(x) if s.stack.is_empty() => x.label.as_str(),
        Some(_) => all.title.as_str(),
    };
    line(&p, pos2(x, mid), Align2::LEFT_CENTER, title, 20.0, FG, c.right() - x - 96.0);
    let b = Rect::from_center_size(pos2(c.right() - 14.0, mid), vec2(34.0, 34.0));
    for k in [1.0, -1.0] {
        p.line_segment([b.center() + vec2(-6.0, -6.0 * k), b.center() + vec2(6.0, 6.0 * k)], Stroke::new(1.8, DIM));
    }
    d.hit(b, W::Shut, 10.0);
    let b = b.translate(vec2(-42.0, 0.0));
    expand_icon(&p, b.center(), 17.0, DIM, false);
    d.hit(b, W::Expand, 10.0);
    let quick = format!("{}    B к разделам", tile_words(&s.focus));
    let words = match &s.focus {
        W::Section(_) => "A открыть    LB/RB разделы    B или Menu сбоку",
        W::Search => "A искать    B или Menu сбоку",
        W::Found(_) => "A перейти    B сбросить поиск",
        W::Line(_) if !s.pad && matches!(focused(s, &all.lines), Some(Kind::Note { .. } | Kind::Item { .. })) => BY_HAND,
        W::Line(_) if matches!(focused(s, &all.lines), Some(Kind::Note { .. })) => "A открыть    X убрать    Y раскрыть    держать X: убрать все    B к разделам",
        W::Line(_) if matches!(focused(s, &all.lines), Some(Kind::Item { .. })) => "A открыть    Y меню    B к разделам",
        W::Line(_) if s.choice.is_some() => "A выбрать    B назад",
        W::Line(k) => match all.lines.iter().find(|l| l.has(k)).map(|l| &l.kind) {
            Some(Kind::Pictures { .. }) => "A поставить    B к разделам",
            Some(Kind::Tiles { .. }) => "◀ ▶ выбор    A включить    B к разделам",
            Some(Kind::Board { .. }) if s.catch.is_some() => "Нажмите кнопку на геймпаде: она найдётся на картинке",
            Some(Kind::Board { look: Drawn::Keys, .. }) => "A назначить    B к разделам",
            Some(Kind::Board { look: Drawn::Grid(..), .. }) => "A выбрать действие    B к разделам",
            Some(Kind::Board { spots, .. }) if spots.iter().any(|s| !s.page.is_empty()) => "A настроить    X найти нажатием    B к разделам",
            Some(Kind::Board { .. }) => "A назначить    X найти нажатием    B к разделам",
            Some(Kind::Screens { .. }) => "◀ ▶ экран    ▼ его настройки    B к разделам",
            Some(Kind::Slider { .. }) => "◀ ▶ изменить    B к разделам",
            Some(Kind::Choice { .. }) => "A список    ◀ ▶ изменить    B к разделам",
            Some(Kind::Toggle(_)) => "A вкл/выкл    B к разделам",
            Some(Kind::Player(_)) if s.keys => "A пауза    ◀ ▶ трек    B к разделам",
            Some(Kind::Player(_)) => "A пауза    ◀ ▶ трек    X Y ∓10 с    B к разделам",
            Some(Kind::Month(_)) => "◀ ▶ месяц    A сегодня    B к разделам",
            Some(Kind::Weather(_)) => "◀ ▶ часы, неделя    A город    B к разделам",
            Some(Kind::Curve { .. }) if s.grab => "◀ ▶ температура    вверх, вниз: скорость    A или B отпустить",
            Some(Kind::Curve { .. }) => "◀ ▶ точка    A взять её    B к разделам",
            Some(_) => "A открыть    B назад",
            None => "B к разделам",
        },
        _ if s.list.is_some() => "A выбрать    B свернуть",
        _ => quick.as_str(),
    };
    // B goes a page back first, and to what was found while searching.
    let back = match () {
        _ if !s.stack.is_empty() => "B назад",
        _ if !s.query.is_empty() && !s.found.is_empty() => "B к найденному",
        _ => "B к разделам",
    };
    let words = words.replace("B к разделам", back);
    foot(&p, s, c, &words);
    let body = Rect::from_min_max(pos2(c.left(), c.top() + 42.0), pos2(c.right(), c.bottom() - 30.0));
    match s.section {
        0 => {
            let w = body.width().min(680.0);
            quick_section(d, s, all.levels, all.net, Rect::from_min_size(body.min, vec2(w, body.height())));
        }
        _ => page_section(d, s, &all.lines, body),
    }
    if let Some(e) = s.edit.as_ref().filter(|e| e.id != FIND) {
        d.hits.clear();
        p.rect_filled(Rect::from_min_max(c.left_top() + vec2(-8.0, 36.0), c.max + vec2(8.0, 0.0)), 0.0, panel_back(18, 20, 27, 235));
        field(d, e, body, s.keys);
    }
}

/// A notification or a program of the tray: picture, name, words. How tall.
fn card(d: &mut Draw, l: &Line, at: Pos2, w: f32, view: Rect) -> f32 {
    let (pic, when, open) = match &l.kind {
        Kind::Note { pic, when, open, .. } => (pic, when.as_str(), *open),
        Kind::Item { pic, open, .. } => (pic, "", *open),
        _ => return 0.0,
    };
    let x = at.x + 60.0;
    let inner = w - 60.0 - 14.0;
    let when_w = if when.is_empty() { 34.0 } else { 62.0 };
    let title = d.p.layout_job(cut(&l.label, 14.5, FG, inner - when_w, if open { 4 } else { 1 }));
    let body = (!l.hint.is_empty()).then(|| d.p.layout_job(cut(&l.hint, 12.5, DIM, inner - 18.0, if open { 20 } else { 2 })));
    let words = title.size().y + body.as_ref().map_or(0.0, |b| b.size().y + 3.0);
    let h = (words + 22.0).max(58.0);
    let r = Rect::from_min_size(at, vec2(w, h));
    if !r.intersects(view) {
        return h;
    }
    d.p.rect_filled(r, 12.0, if open { Color32::from_rgb(44, 49, 64) } else { boxed() });
    let c = pos2(at.x + 31.0, if h > 90.0 { at.y + 32.0 } else { r.center().y });
    picture(d, pic.as_ref(), c, 36.0, &l.label);
    let ty = r.center().y - words / 2.0;
    let th = title.size().y;
    d.p.galley(pos2(x, ty), title, FG);
    if let Some(b) = body {
        d.p.galley(pos2(x, ty + th + 3.0), b, DIM);
    }
    let right = r.right() - 14.0;
    match &l.kind {
        Kind::Note { fresh, urgent, more, .. } => {
            line(&d.p, pos2(right, ty + th / 2.0), Align2::RIGHT_CENTER, when, 11.5, DIM, 60.0);
            if *urgent {
                d.p.rect_filled(Rect::from_min_max(pos2(r.left(), r.top() + 12.0), pos2(r.left() + 4.0, r.bottom() - 12.0)), 2.0, BAD);
            }
            if *fresh {
                d.p.circle_filled(c + vec2(17.0, -17.0), 5.5, ACCENT);
            }
            if *more > 0 {
                chevron(&d.p, pos2(right - 5.0, r.bottom() - 14.0), if open { FOCUS } else { DIM });
            }
        }
        Kind::Item { alert, menu, .. } => {
            if *alert {
                d.p.circle_filled(c + vec2(17.0, -17.0), 5.5, BAD);
            }
            if *menu {
                chevron(&d.p, pos2(right - 5.0, r.center().y), if open { FOCUS } else { DIM });
            }
        }
        _ => {}
    }
    d.hit(r, W::Line(l.key.clone()), 12.0);
    h
}

/// The monitors in `r`, as big to one another as they are.
fn screens(d: &mut Draw, l: &Line, value: &str, options: &[settings::Screen], r: Rect) {
    d.p.rect_filled(r, 14.0, boxed().gamma_multiply(0.6));
    let rect = |o: &settings::Screen| Rect::from_min_size(pos2(o.at[0], o.at[1]), vec2(o.at[2].max(1.0), o.at[3].max(1.0)));
    let Some(all) = options.iter().map(rect).reduce(|a, b| a.union(b)) else { return };
    let room = r.shrink2(vec2(26.0, 22.0));
    // One alone is not to fill it all.
    let k = (room.width() / all.width()).min(room.height() / all.height()).min(1.1);
    for (i, o) in options.iter().enumerate() {
        let m = rect(o);
        let b = Rect::from_center_size(r.center() + (m.center() - all.center()) * k, m.size() * k);
        let on = o.id == value;
        let fill = if o.off { Color32::from_rgb(26, 29, 38) } else if on { ACCENT } else { Color32::from_rgb(56, 62, 80) };
        let fg = if o.off { DIM } else if on { Color32::WHITE } else { FG };
        d.p.rect_filled(b, 8.0, fill);
        let edge = if on && o.off { ACCENT } else { Color32::from_white_alpha(45) };
        d.p.rect_stroke(b, 8.0, Stroke::new(if on { 2.0 } else { 1.0 }, edge), egui::StrokeKind::Inside);
        let c = b.center();
        let number = (i + 1).to_string();
        if b.width() > 130.0 && b.height() > 76.0 {
            line(&d.p, c - vec2(0.0, 24.0), Align2::CENTER_CENTER, &number, 24.0, fg, 40.0);
            line(&d.p, c + vec2(0.0, 4.0), Align2::CENTER_CENTER, &o.name, 13.5, fg, b.width() - 16.0);
            line(&d.p, c + vec2(0.0, 22.0), Align2::CENTER_CENTER, &o.note, 11.5, if on && !o.off { Color32::from_rgb(215, 226, 250) } else { DIM }, b.width() - 16.0);
        } else {
            line(&d.p, c, Align2::CENTER_CENTER, &number, (b.height() * 0.5).clamp(11.0, 24.0), fg, b.width());
        }
        // Small ones are no smaller to a finger.
        let touch = Rect::from_center_size(c, b.size().max(vec2(44.0, 44.0)));
        d.hit(touch, W::Line(format!("{}={}", l.key, o.id)), 10.0);
    }
}

/// How tall a picture of a pad or a keyboard is, so wide and at most so tall.
fn board_h(look: Drawn, w: f32, most: f32) -> f32 {
    let size = look.size();
    ((w - 20.0) * size.y / size.x + BOARD_HEAD).min(most)
}

/// Over the picture: whose it is, what is chosen, the search by a press.
const BOARD_HEAD: f32 = 38.0;

fn board(d: &mut Draw, s: &mut Shown, l: &Line, r: Rect, clip: Rect) {
    let Kind::Board { look, value, with, spots } = &l.kind else { return };
    d.p.rect_filled(r, 14.0, boxed().gamma_multiply(0.6));
    let size = look.size();
    let k = ((r.width() - 20.0) / size.x).min((r.height() - BOARD_HEAD) / size.y);
    let o = pos2(r.center().x - size.x * k / 2.0, r.top() + BOARD_HEAD - 6.0);
    let at = match &s.focus {
        W::Line(k) => l.spot(k),
        _ => None,
    };
    let near = match &s.focus {
        W::Line(k) => k.strip_prefix("link:").and_then(|p| spots.iter().find(|s| s.page == p)),
        _ => None,
    };
    let pic = crate::dummy::Picture { look: *look, o, k, spots, value, with, near: near.map(|s| crate::dummy::bare(&s.id)) };
    pic.draw(&d.p, &crate::dummy::Paint { fg: FG, dim: DIM, accent: ACCENT, focus: FOCUS });
    let y = r.top() + 17.0;
    let mut right = r.right() - 12.0;
    if matches!(look, Drawn::Pad(_)) {
        let on = s.catch.as_ref().is_some_and(|c| c.id.strip_prefix(SEEK) == Some(l.key.as_str()));
        let words = if on { "Нажмите кнопку…" } else { "Найти нажатием" };
        let b = Rect::from_min_max(pos2(right - 134.0, y - 12.0), pos2(right, y + 12.0));
        d.p.rect_filled(b, 8.0, if on { ACCENT } else { Color32::from_rgb(56, 62, 80) });
        line(&d.p, b.center(), Align2::CENTER_CENTER, words, 12.0, if on { Color32::WHITE } else { FG }, b.width() - 10.0);
        d.hit(b, W::Bit("seek", l.key.clone()), 8.0);
        right = b.left() - 12.0;
    }
    // The button the pad is at; else whose all this is, or what is chosen.
    let words = match at.or(near) {
        Some(x) if !x.now.is_empty() => format!("{}  \u{2192}  {}", x.name, x.now),
        Some(x) => x.name.clone(),
        None => l.label.clone(),
    };
    let x = r.left() + 14.0;
    let end = line(&d.p, pos2(x, y), Align2::LEFT_CENTER, &words, 14.0, FG, (right - x) * 0.6).right();
    if at.or(near).is_some() && !l.label.is_empty() {
        let whose = if spots.iter().any(|s| !s.page.is_empty()) { l.label.clone() } else { format!("Сейчас: {}", l.label) };
        line(&d.p, pos2(right, y), Align2::RIGHT_CENTER, &whose, 12.0, DIM, right - end - 16.0);
    }
    for (i, at, round, outline) in pic.spots() {
        let key = format!("{}={}", l.key, spots[i].id);
        s.spots.push((key.clone(), at));
        if at.intersects(clip) {
            let w = W::Line(key);
            match outline {
                // A ring of its own shape.
                Some(line) => {
                    if d.focus == Some(&w) {
                        d.p.add(egui::Shape::closed_line(line, Stroke::new(2.5, FOCUS)));
                    }
                    let focus = d.focus.take();
                    d.hit(at, w, round);
                    d.focus = focus;
                }
                None => d.hit(at, w, round),
            }
        }
    }
    if matches!(look, Drawn::Pad(_)) {
        s.pads.insert(l.key.clone());
    }
}

/// A program's picture, or its first letter.
fn picture(d: &mut Draw, pic: Option<&Pic>, c: Pos2, s: f32, name: &str) {
    let r = Rect::from_center_size(c, vec2(s, s));
    match pic {
        Some(p) => d.pics.paint(&d.p, p, r),
        None => {
            d.p.circle_filled(c, s * 0.5, Color32::from_rgb(62, 70, 94));
            let l: String = name.chars().find(|c| c.is_alphanumeric()).map_or("•".into(), |c| c.to_uppercase().collect());
            line(&d.p, c, Align2::CENTER_CENTER, &l, s * 0.5, FG, s);
        }
    }
}

/// The player, the month, a graph of the load. Gives the height it took.
fn widget(d: &mut Draw, l: &Line, at: Pos2, w: f32, view: Rect) -> f32 {
    let w = if matches!(l.kind, Kind::Graph { .. }) { w } else { w.min(520.0) };
    let h = match &l.kind {
        Kind::Player(p) if p.len > 0 => 182.0,
        Kind::Player(_) => 158.0,
        Kind::Month(_) => 362.0,
        Kind::Weather(_) => crate::weather::high((w / 400.0).max(1.0)) + 16.0,
        _ => 72.0,
    };
    let r = Rect::from_min_size(at, vec2(w, h));
    if !r.intersects(view) {
        return h;
    }
    let p = d.p.clone();
    p.rect_filled(r, 12.0, boxed());
    if l.live() {
        d.hit(r, W::Line(l.key.clone()), 12.0);
    }
    match &l.kind {
        Kind::Player(m) => {
            let pic = Rect::from_min_size(r.min + vec2(14.0, 14.0), vec2(84.0, 84.0));
            match &m.pic {
                Some(i) => d.pics.paint(&p, i, pic),
                None => {
                    p.rect_filled(pic, 10.0, Color32::from_rgb(52, 60, 82));
                    note_icon(&p, pic.center(), 34.0, DIM);
                }
            }
            let x = pic.right() + 14.0;
            let room = r.right() - 14.0 - x;
            let name = if m.title.is_empty() { "Без названия" } else { &m.title };
            let title = p.layout_job(cut(name, 15.5, FG, room, 2));
            let artist = (!m.artist.is_empty()).then(|| p.layout_job(cut(&m.artist, 13.0, DIM, room, 1)));
            let mut y = pic.top() + 2.0;
            for g in [Some(title), artist].into_iter().flatten() {
                let gh = g.size().y;
                p.galley(pos2(x, y), g, FG);
                y += gh + 3.0;
            }
            line(&p, pos2(x, pic.bottom() - 2.0), Align2::LEFT_BOTTOM, &m.app, 11.5, Color32::from_rgb(140, 175, 245), room);
            if m.len > 0 {
                let (now, all) = (m.now(), m.len as f32 / 1e6);
                let t = Rect::from_min_max(pos2(r.left() + 14.0, pic.bottom() + 12.0), pos2(r.right() - 14.0, pic.bottom() + 16.0));
                p.rect_filled(t, 2.0, Color32::from_white_alpha(30));
                p.rect_filled(t.with_max_x(t.left() + t.width() * (now / all).clamp(0.0, 1.0)), 2.0, ACCENT);
                let time = |s: f32| {
                    let s = s as u32;
                    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
                };
                line(&p, t.left_bottom() + vec2(0.0, 5.0), Align2::LEFT_TOP, &time(now), 11.0, DIM, 70.0);
                line(&p, t.right_bottom() + vec2(0.0, 5.0), Align2::RIGHT_TOP, &time(all), 11.0, DIM, 70.0);
            }
            let c = pos2(r.center().x, r.bottom() - 30.0);
            for (dx, what, can) in [(-58.0, "prev", m.prev), (0.0, "play", true), (58.0, "next", m.next)] {
                let c = c + vec2(dx, 0.0);
                let big = what == "play";
                let col = if can { Color32::WHITE } else { DIM.gamma_multiply(0.5) };
                let size = if big { 42.0 } else { 36.0 };
                p.circle_filled(c, size / 2.0, if big { ACCENT } else { Color32::from_white_alpha(16) });
                let tri = |x: f32, s: f32| egui::Shape::convex_polygon(vec![c + vec2(x - 5.0 * s, -7.0), c + vec2(x + 6.0 * s, 0.0), c + vec2(x - 5.0 * s, 7.0)], col, Stroke::NONE);
                let bar = |x: f32| egui::Shape::rect_filled(Rect::from_center_size(c + vec2(x, 0.0), vec2(3.5, 14.0)), 1.0, col);
                match what {
                    "play" if m.playing => p.extend([bar(-4.0), bar(4.0)]),
                    "play" => p.extend([tri(1.0, 1.1)]),
                    "next" => p.extend([tri(-1.0, 0.9), bar(6.5)]),
                    _ => p.extend([tri(1.0, -0.9), bar(-6.5)]),
                };
                if can {
                    d.hit(Rect::from_center_size(c, vec2(size, size)), W::Bit(what, m.bus.clone()), size / 2.0);
                }
            }
        }
        Kind::Month(m) => {
            line(&p, r.min + vec2(16.0, 10.0), Align2::LEFT_TOP, &m.clock, 38.0, FG, w * 0.5);
            line(&p, r.min + vec2(17.0, 58.0), Align2::LEFT_TOP, &m.date, 13.5, DIM, w - 34.0);
            let mid = r.top() + 102.0;
            line(&p, pos2(r.center().x, mid), Align2::CENTER_CENTER, &m.title, 15.0, FG, w - 120.0);
            for (x, s, what) in [(r.left() + 30.0, -1.0, "before"), (r.right() - 30.0, 1.0, "after")] {
                let c = pos2(x, mid);
                p.add(egui::Shape::line(vec![c + vec2(-3.5 * s, -7.0), c + vec2(3.5 * s, 0.0), c + vec2(-3.5 * s, 7.0)], Stroke::new(2.2, FG)));
                d.hit(Rect::from_center_size(c, vec2(40.0, 34.0)), W::Bit(what, String::new()), 10.0);
            }
            let one = (w - 28.0) / 7.0;
            let cell = |i: u32, y: f32| pos2(r.left() + 14.0 + (i as f32 + 0.5) * one, y);
            let top = mid + 38.0;
            for (i, n) in ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"].iter().enumerate() {
                line(&p, cell(i as u32, top), Align2::CENTER_CENTER, n, 11.5, DIM, one);
            }
            for day in 1..=m.days {
                let i = m.skip + day - 1;
                let c = cell(i % 7, top + 28.0 + (i / 7) as f32 * 32.0);
                let now = m.today == Some(day);
                if now {
                    p.circle_filled(c, 15.0, ACCENT);
                }
                let col = if now { Color32::WHITE } else if i % 7 > 4 { Color32::from_rgb(240, 160, 150) } else { FG };
                line(&p, c, Align2::CENTER_CENTER, &day.to_string(), 14.0, col, one);
            }
        }
        Kind::Weather(v) => {
            for (b, what) in crate::weather::draw(&p, r.shrink2(vec2(4.0, 8.0)), v, (w / 400.0).max(1.0), ACCENT, None) {
                d.hit(b.intersect(view), W::Bit(what, String::new()), 10.0);
            }
        }
        Kind::Graph { value, points } => {
            line(&p, r.min + vec2(14.0, 16.0), Align2::LEFT_CENTER, &l.label, 13.5, FG, w * 0.4);
            line(&p, pos2(r.right() - 14.0, r.top() + 16.0), Align2::RIGHT_CENTER, value, 12.5, DIM, w * 0.58);
            let g = Rect::from_min_max(r.min + vec2(14.0, 30.0), r.max - vec2(14.0, 10.0));
            p.hline(g.left()..=g.right(), g.bottom(), Stroke::new(1.0, Color32::from_white_alpha(18)));
            // The newest at the right edge.
            let step = g.width() / (load::KEPT - 1) as f32;
            let n = points.len();
            let path: Vec<Pos2> = points.iter().enumerate().map(|(i, v)| pos2(g.right() - (n - 1 - i) as f32 * step, g.bottom() - g.height() * v)).collect();
            let mut m = egui::Mesh::default();
            for (i, q) in path.iter().enumerate() {
                m.colored_vertex(*q, ACCENT.gamma_multiply(0.3));
                m.colored_vertex(pos2(q.x, g.bottom()), ACCENT.gamma_multiply(0.04));
                if i > 0 {
                    let b = i as u32 * 2;
                    m.add_triangle(b - 2, b - 1, b);
                    m.add_triangle(b - 1, b, b + 1);
                }
            }
            p.add(m);
            match path[..] {
                [q] => _ = p.circle_filled(q, 2.0, ACCENT),
                _ => _ = p.add(egui::Shape::line(path, Stroke::new(2.0, ACCENT))),
            }
        }
        _ => {}
    }
    h
}

/// Two notes joined.
fn note_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let at = |x: f32, y: f32| c + vec2(x, y) * s;
    for x in [-0.28, 0.28] {
        p.circle_filled(at(x - 0.1, 0.32), s * 0.14, col);
        p.line_segment([at(x + 0.02, 0.32), at(x + 0.02, -0.38)], pen(s, col));
    }
    p.line_segment([at(-0.26, -0.36), at(0.3, -0.36)], pen(s * 1.8, col));
}

/// So many lines at most, the last cut with "…".
fn cut(text: &str, size: f32, c: Color32, width: f32, rows: usize) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(FontId::proportional(size), c));
    job.wrap = egui::text::TextWrapping { max_width: width.max(10.0), max_rows: rows, break_anywhere: false, overflow_character: Some('…') };
    job
}

/// A menu entry's tick.
fn tick(p: &Painter, c: Pos2, on: bool, fade: f32) {
    let r = Rect::from_center_size(c, vec2(16.0, 16.0));
    if on {
        p.rect_filled(r, 4.0, ACCENT.gamma_multiply(fade));
        p.add(egui::Shape::line(vec![c + vec2(-4.0, 0.0), c + vec2(-1.0, 3.5), c + vec2(4.5, -3.5)], Stroke::new(2.0, Color32::WHITE)));
    } else {
        p.rect_stroke(r, 4.0, Stroke::new(1.5, DIM.gamma_multiply(fade)), StrokeKind::Inside);
    }
}

/// What is being typed, at the top, clear of the keyboard.
fn field(d: &mut Draw, e: &Edit, body: Rect, keys: bool) {
    let p = d.p.clone();
    line(&p, body.min + vec2(4.0, 2.0), Align2::LEFT_TOP, &e.label, 13.0, Color32::from_rgb(140, 175, 245), body.width());
    let r = Rect::from_min_size(body.min + vec2(0.0, 24.0), vec2(body.width(), 52.0));
    p.rect_filled(r, 12.0, boxed());
    p.rect_stroke(r, 12.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
    let inner = Rect::from_min_max(r.min + vec2(14.0, 4.0), r.max - vec2(if e.secret { 60.0 } else { 14.0 }, 4.0));
    let text = e.shown();
    let font = FontId::proportional(20.0);
    let before: String = text.chars().take(e.at).collect();
    let caret = p.layout_no_wrap(before, font.clone(), FG).size().x;
    let g = p.layout_no_wrap(text, font, FG);
    // The caret stays in sight.
    let shift = (caret - inner.width() + 6.0).max(0.0);
    let q = p.with_clip_rect(inner.intersect(p.clip_rect()));
    let x = inner.left() - shift;
    q.galley(pos2(x, inner.center().y - g.size().y / 2.0), g, FG);
    q.rect_filled(Rect::from_center_size(pos2(x + caret + 1.0, inner.center().y), vec2(2.0, 26.0)), 1.0, FOCUS);
    if e.secret {
        let b = Rect::from_center_size(pos2(r.right() - 32.0, r.center().y), vec2(44.0, 44.0));
        eye_icon(&p, b.center(), 24.0, if e.peek { FOCUS } else { DIM }, !e.peek);
        d.hit(b, W::Peek, 10.0);
    }
    let words = if e.secret { "RT готово    R3 показать    B отмена" } else { "RT готово    B отмена" };
    let words = if keys { for_keys(words) } else { words.to_owned() };
    line(&p, pos2(r.left() + 4.0, r.bottom() + 10.0), Align2::LEFT_TOP, &words, 12.0, DIM, r.width());
}

/// 0: put away, 1: at the side, 2: a window.
static WHERE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The monitor it opened on, whether at the left, how wide it is (logical px).
static SIDE: std::sync::Mutex<Option<(String, bool, f32)>> = std::sync::Mutex::new(None);

/// How much of this side of the monitor it takes now, logical px.
pub fn takes(output: &str, left: bool) -> f32 {
    let side = SIDE.lock().unwrap_or_else(|e| e.into_inner());
    side.as_ref().filter(|s| where_open() == Some(false) && s.0 == output && s.1 == left).map_or(0.0, |s| s.2)
}

/// Is it open, and as a window?
pub fn where_open() -> Option<bool> {
    match WHERE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        w => Some(w == 2),
    }
}

const LOG_ROW: f32 = 14.0;
const LOG_BAR: f32 = 24.0;

fn log_h(rows: usize) -> f32 {
    LOG_BAR + rows.max(3) as f32 * LOG_ROW + 12.0
}

/// A terminal's window, with the lines of it that are in sight.
fn terminal(p: &Painter, lines: &[String], r: Rect, view: Rect) {
    p.rect_filled(r, 12.0, Color32::from_rgb(9, 11, 16));
    for (i, c) in [Color32::from_rgb(236, 106, 94), Color32::from_rgb(244, 191, 79), Color32::from_rgb(98, 197, 84)].into_iter().enumerate() {
        p.circle_filled(r.min + vec2(16.0 + 14.0 * i as f32, 13.0), 4.0, c.gamma_multiply(0.8));
    }
    let q = p.with_clip_rect(r.shrink2(vec2(12.0, 0.0)).intersect(p.clip_rect()));
    let top = r.top() + LOG_BAR;
    let first = ((view.top() - top) / LOG_ROW).floor().max(0.0) as usize;
    for (i, l) in lines.iter().enumerate().skip(first) {
        let y = top + i as f32 * LOG_ROW;
        if y > view.bottom() {
            break;
        }
        let c = if l.starts_with("error") || l.starts_with("==> ERROR") {
            Color32::from_rgb(255, 120, 110)
        } else if l.starts_with("warning") || l.starts_with("==> WARNING") {
            Color32::from_rgb(244, 200, 110)
        } else if l.starts_with("::") || l.starts_with("==>") {
            Color32::from_rgb(140, 175, 245)
        } else {
            Color32::from_rgb(196, 202, 214)
        };
        q.text(pos2(r.left() + 14.0, y), Align2::LEFT_TOP, l, FontId::monospace(10.5), c);
    }
}

/// A page of settings.
fn page_section(d: &mut Draw, s: &mut Shown, lines: &[Line], view: Rect) {
    s.tops.clear();
    s.tracks.clear();
    s.curves.clear();
    s.spots.clear();
    s.pads.clear();
    let (whole, clip) = (d.p.clone(), d.clip);
    // A picture the list below is about stays while that goes by.
    let mut view = view;
    let mut lines = lines;
    let mut pinned = false;
    let mut linked = None;
    if let Some((l, rest)) = lines.split_first()
        && let Kind::Board { look, spots, .. } = &l.kind
        && spots.iter().any(|s| !s.page.is_empty())
    {
        let h = board_h(*look, view.width() - 10.0, view.height() * 0.6);
        let r = Rect::from_min_size(view.min, vec2(view.width() - 10.0, h));
        d.p = whole.with_clip_rect(view.expand2(vec2(6.0, 5.0)).intersect(whole.clip_rect()));
        d.clip = view;
        board(d, s, l, r, view);
        s.tops.extend(spots.iter().map(|x| (format!("{}={}", l.key, x.id), -h, h, true)));
        view.min.y += h + LINE_GAP + 4.0;
        (lines, pinned) = (rest, true);
        if let W::Line(k) = &s.focus {
            linked = l.spot(k).map(|x| format!("link:{}", x.page));
        }
    }
    d.p = whole.with_clip_rect(view.expand2(vec2(6.0, 5.0)).intersect(whole.clip_rect()));
    d.clip = view;
    if lines.is_empty() && !pinned {
        line(&d.p, view.min + vec2(2.0, 4.0), Align2::LEFT_TOP, "Читаю…", 14.0, DIM, view.width());
    }
    let w = view.width() - 10.0;
    let mut y = 0.0;
    for l in lines {
        let fade = if l.off { 0.45 } else { 1.0 };
        let (fg, dim) = (FG.gamma_multiply(fade), DIM.gamma_multiply(fade));
        let top = view.top() + y - s.scroll;
        let text = |t: &str, size: f32, c: Color32, w: f32| d.p.layout(t.to_owned(), FontId::proportional(size), c, w.max(20.0));
        // Words that stand alone.
        if matches!(l.kind, Kind::Header | Kind::Text) {
            let head = l.kind == Kind::Header;
            let g = if head { text(&l.label, 13.0, Color32::from_rgb(140, 175, 245), w) } else { text(&l.label, 13.0, DIM, w) };
            let above = if head && y > 0.0 { 10.0 } else { 2.0 };
            let h = if l.label.is_empty() { 8.0 } else { above + g.size().y + 8.0 };
            d.p.galley(pos2(view.left() + 4.0, top + above), g, DIM);
            s.tops.push((l.key.clone(), y, h, false));
            y += h;
            continue;
        }
        if let Kind::Tiles { value, options } = &l.kind {
            let h = 78.0;
            let gap = 8.0;
            let wide = |n: usize| (w - gap * (n as f32 - 1.0)) / n.max(1) as f32;
            // Too narrow to read: in rows.
            let cols = if wide(options.len()) >= 76.0 { options.len().max(1) } else { (((w + gap) / (100.0 + gap)) as usize).clamp(1, options.len()) };
            let one = wide(cols).min(170.0);
            for (i, (v, name, note)) in options.iter().enumerate() {
                let row = (i / cols) as f32 * (h + gap);
                let r = Rect::from_min_size(pos2(view.left() + (i % cols) as f32 * (one + gap), top + row), vec2(one, h));
                let key = format!("{}={v}", l.key);
                s.tops.push((key.clone(), y + row, h, l.live()));
                if !r.intersects(view) {
                    continue;
                }
                let on = v == value;
                let (fg, dim) = if on { (Color32::WHITE, Color32::from_rgb(215, 226, 250)) } else { (fg, dim) };
                d.p.rect_filled(r, 14.0, if on { ACCENT } else { boxed().gamma_multiply(fade) });
                profile_icon(&d.p, pos2(r.center().x, r.top() + 22.0), 20.0, fg, v);
                line(&d.p, pos2(r.center().x, r.top() + 46.0), Align2::CENTER_CENTER, name, 12.5, fg, one - 8.0);
                line(&d.p, pos2(r.center().x, r.top() + 63.0), Align2::CENTER_CENTER, note, 11.0, dim, one - 8.0);
                if l.live() {
                    d.hit(r, W::Line(key), 14.0);
                }
            }
            y += options.len().div_ceil(cols) as f32 * (h + gap) - gap + LINE_GAP + 2.0;
            continue;
        }
        if let Kind::Pictures { value, options } = &l.kind {
            let gap = 10.0;
            let cols = ((w + gap) / (150.0 + gap)).floor().max(2.0) as usize;
            let one = (w - gap * (cols as f32 - 1.0)) / cols as f32;
            let (tall, h) = (one * 9.0 / 16.0, one * 9.0 / 16.0 + 22.0);
            for (i, o) in options.iter().enumerate() {
                let (col, row) = (i % cols, (i / cols) as f32 * (h + gap));
                let key = format!("{}={}", l.key, o.path);
                s.tops.push((key.clone(), y + row, h, l.live()));
                let r = Rect::from_min_size(pos2(view.left() + col as f32 * (one + gap), top + row), vec2(one, h));
                if !r.intersects(view) {
                    continue;
                }
                let p = Rect::from_min_size(r.min, vec2(one, tall));
                let on = o.path == *value;
                d.p.rect_filled(p, 10.0, boxed());
                if o.path.is_empty() {
                    let c = p.center();
                    d.p.circle_stroke(c, 13.0, Stroke::new(2.0, dim));
                    d.p.line_segment([c + vec2(-9.0, 9.0), c + vec2(9.0, -9.0)], Stroke::new(2.0, dim));
                } else if let Some(pic) = crate::wall::thumb(&o.path) {
                    d.pics.paint_round(&d.p, &pic, p, 10.0);
                }
                if !o.note.is_empty() {
                    let g = d.p.layout_no_wrap(o.note.clone(), FontId::proportional(10.5), Color32::WHITE);
                    let b = Rect::from_min_size(p.right_top() + vec2(-g.size().x - 16.0, 6.0), g.size() + vec2(10.0, 4.0));
                    d.p.rect_filled(b, 6.0, Color32::from_black_alpha(170));
                    d.p.galley(b.min + vec2(5.0, 2.0), g, FG);
                }
                if on {
                    d.p.rect_stroke(p, 10.0, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
                    let c = p.left_top() + vec2(16.0, 16.0);
                    d.p.circle_filled(c, 9.0, ACCENT);
                    d.p.add(egui::Shape::line(vec![c + vec2(-4.0, 0.0), c + vec2(-1.0, 3.5), c + vec2(4.5, -3.5)], Stroke::new(2.0, Color32::WHITE)));
                }
                line(&d.p, pos2(p.center().x, p.bottom() + 11.0), Align2::CENTER_CENTER, &o.name, 11.5, if on { fg } else { dim }, one - 4.0);
                if l.live() {
                    d.hit(p, W::Line(key), 10.0);
                }
            }
            y += options.len().div_ceil(cols) as f32 * (h + gap) + LINE_GAP;
            continue;
        }
        if let Kind::Screens { value, options } = &l.kind {
            let h = if w < 440.0 { 150.0 } else { 220.0 };
            let r = Rect::from_min_size(pos2(view.left(), top), vec2(w, h));
            for o in options {
                s.tops.push((format!("{}={}", l.key, o.id), y, h, true));
            }
            y += h + LINE_GAP + 2.0;
            if r.intersects(view) {
                screens(d, l, value, options, r);
            }
            continue;
        }
        if let Kind::Board { look, spots, .. } = &l.kind {
            let h = board_h(*look, w, 400.0);
            s.tops.extend(spots.iter().map(|x| (format!("{}={}", l.key, x.id), y, h, true)));
            y += h + LINE_GAP + 2.0;
            // Drawn or not, the pad may walk over it.
            board(d, s, l, Rect::from_min_size(pos2(view.left(), top), vec2(w, h)), view);
            continue;
        }
        if let Kind::Log(lines) = &l.kind {
            let h = log_h(lines.len());
            let r = Rect::from_min_size(pos2(view.left(), top), vec2(w, h));
            s.tops.push((l.key.clone(), y, h, false));
            y += h + LINE_GAP;
            if r.intersects(view) {
                terminal(&d.p, lines, r, view);
            }
            continue;
        }
        if l.kind == Kind::Rule {
            d.p.hline(view.left() + 40.0..=view.left() + w - 14.0, top + 4.0, Stroke::new(1.0, Color32::from_white_alpha(26)));
            s.tops.push((l.key.clone(), y, 9.0, false));
            y += 9.0 + LINE_GAP;
            continue;
        }
        if let Kind::Player(_) | Kind::Month(_) | Kind::Weather(_) | Kind::Graph { .. } = &l.kind {
            let h = widget(d, l, pos2(view.left(), top), w, view);
            s.tops.push((l.key.clone(), y, h, l.live()));
            y += h + LINE_GAP;
            continue;
        }
        if let Kind::Note { .. } | Kind::Item { .. } = &l.kind {
            let h = card(d, l, pos2(view.left(), top), w, view);
            s.tops.push((l.key.clone(), y, h, true));
            y += h + LINE_GAP;
            continue;
        }
        if let Kind::Curve { points, lo, hi, unit, now } = &l.kind {
            let h = 250.0;
            let r = Rect::from_min_size(pos2(view.left(), top), vec2(w, h));
            s.tops.push((l.key.clone(), y, h, l.live()));
            y += h + LINE_GAP;
            let here = d.focus == Some(&W::Line(l.key.clone()));
            let g = Rect::from_min_max(pos2(r.left() + 46.0, r.top() + 48.0), pos2(r.right() - 18.0, r.bottom() - 30.0));
            s.tracks.insert(l.key.clone(), g);
            s.curves.insert(l.key.clone());
            if r.intersects(view) {
                let chosen = here.then(|| s.point.min(points.len().saturating_sub(1)));
                curve(&d.p, r, g, l, (points, *lo, *hi, unit, *now), chosen, here && s.grab, fade);
            }
            if l.live() {
                d.hit(r, W::Line(l.key.clone()), 12.0);
                d.hit(g.expand(14.0), W::Track(l.key.clone()), 10.0);
            }
            continue;
        }
        if let Kind::Act { depth, mark, more } = &l.kind {
            let indent = 22.0 * (*depth).min(5) as f32;
            let r = Rect::from_min_size(pos2(view.left() + indent, top), vec2(w - indent, 40.0));
            s.tops.push((l.key.clone(), y, 40.0, l.live()));
            y += 40.0 + LINE_GAP - 2.0;
            if r.intersects(view) {
                d.p.rect_filled(r, 10.0, crate::theme::get().back(30, 34, 45, 255));
                let (x, mid) = (r.left() + 14.0, r.center().y);
                let x = if let Some(on) = mark { tick(&d.p, pos2(x + 7.0, mid), *on, fade); x + 24.0 } else { x };
                line(&d.p, pos2(x, mid), Align2::LEFT_CENTER, &l.label, 14.0, fg, r.right() - x - 30.0);
                if let Some(open) = more {
                    chevron(&d.p, pos2(r.right() - 18.0, mid), if *open { FOCUS } else { dim });
                }
                if l.live() {
                    d.hit(r, W::Line(l.key.clone()), 10.0);
                }
            }
            continue;
        }
        let opt = matches!(l.kind, Kind::Opt { .. });
        let indent = if opt { 26.0 } else { 0.0 };
        // At the side a slider has a line of its own under its name.
        let narrow = w < 440.0;
        let under = if narrow && matches!(l.kind, Kind::Slider { .. }) { 26.0 } else { 0.0 };
        // How much of the line is the name's.
        let share = match &l.kind {
            Kind::Toggle(_) | Kind::Opt { .. } => w - indent - 90.0,
            Kind::Button { .. } => w - 200.0,
            Kind::Link { .. } => w * 0.6,
            Kind::Info(_) => w * 0.36,
            Kind::Slider { .. } if narrow => w - 110.0,
            Kind::Hotkey(_) => w * 0.34,
            _ => w * 0.42,
        };
        let name = text(&l.label, 14.5, fg, share);
        let hint = (!l.hint.is_empty()).then(|| text(&l.hint, 11.5, dim, share));
        let value = match &l.kind {
            Kind::Info(v) => Some(text(v, 13.5, dim, w * 0.58)),
            _ => None,
        };
        let words = name.size().y + hint.as_ref().map_or(0.0, |h| h.size().y + 3.0);
        let h = (words.max(value.as_ref().map_or(0.0, |v| v.size().y)) + 20.0).max(if opt { 40.0 } else { 46.0 }) + under;
        let r = Rect::from_min_size(pos2(view.left() + indent, top), vec2(w - indent, h));
        s.tops.push((l.key.clone(), y, h, l.live()));
        y += h + LINE_GAP;
        if !r.intersects(view) {
            continue;
        }
        if linked.as_ref() == Some(&l.key) {
            d.p.rect_stroke(r, 12.0, Stroke::new(1.6, FOCUS.gamma_multiply(0.75)), StrokeKind::Inside);
        }
        let on = matches!(l.kind, Kind::Opt { on: true, .. });
        d.p.rect_filled(r, 12.0, if on { Color32::from_rgb(36, 56, 98) } else { boxed().gamma_multiply(fade) });
        let x = r.left() + 14.0;
        let name_h = name.size().y;
        let ty = r.center().y - (words + under) / 2.0;
        d.p.galley(pos2(x, ty), name, fg);
        if let Some(g) = hint {
            d.p.galley(pos2(x, ty + name_h + 3.0), g, dim);
        }
        let (right, mid) = (r.right() - 14.0, r.center().y);
        match &l.kind {
            Kind::Info(_) => {
                if let Some(g) = value {
                    let at = pos2(right - g.size().x, mid - g.size().y / 2.0);
                    d.p.galley(at, g, dim);
                }
            }
            Kind::Toggle(v) => {
                let p = d.p.clone();
                d.p.multiply_opacity(fade);
                switch(&d.p, pos2(right - 22.0, mid), *v);
                d.p = p;
            }
            Kind::Slider { v, min, max, unit, .. } => {
                let t = if narrow {
                    Rect::from_min_max(pos2(x + 4.0, r.bottom() - 24.0), pos2(right - 4.0, r.bottom() - 14.0))
                } else {
                    Rect::from_min_max(pos2(x + share + 14.0, mid - 5.0), pos2(right - 76.0, mid + 5.0))
                };
                let k = if max > min { ((v - min) / (max - min)).clamp(0.0, 1.0) as f32 } else { 0.0 };
                let at = t.left() + t.width() * k;
                d.p.rect_filled(t, 5.0, Color32::from_rgb(52, 57, 72).gamma_multiply(fade));
                d.p.rect_filled(Rect::from_min_max(t.min, pos2(at, t.bottom())), 5.0, ACCENT.gamma_multiply(fade));
                d.p.circle_filled(pos2(at, t.center().y), 10.0, if l.off { Color32::from_rgb(110, 114, 126) } else { Color32::WHITE });
                let y = if narrow { ty + name_h / 2.0 } else { mid };
                line(&d.p, pos2(right, y), Align2::RIGHT_CENTER, &settings::number(*v, unit), 12.5, dim, 70.0);
                s.tracks.insert(l.key.clone(), t);
            }
            Kind::Choice { words, open, .. } => {
                chevron(&d.p, pos2(right - 8.0, mid), if *open { FOCUS } else { dim });
                line(&d.p, pos2(right - 24.0, mid), Align2::RIGHT_CENTER, words, 13.5, fg, w - share - 70.0);
            }
            Kind::Opt { on, .. } => {
                d.p.circle_stroke(pos2(right - 10.0, mid), 8.0, Stroke::new(1.6, if *on { FOCUS } else { DIM }));
                if *on {
                    d.p.circle_filled(pos2(right - 10.0, mid), 4.5, FOCUS);
                }
            }
            Kind::Button { text, danger } => {
                let busy = s.busy.as_deref() == Some(l.key.as_str());
                let sure = s.armed.as_ref().is_some_and(|a| a.0 == l.key);
                let t = if busy { "Подождите…" } else if sure { "Точно? Ещё раз" } else { text.as_str() };
                let c = if *danger { BAD } else { FG };
                let b = Rect::from_min_max(pos2(right - 156.0, mid - 15.0), pos2(right, mid + 15.0));
                d.p.rect_filled(b, 9.0, if sure { Color32::from_rgb(110, 40, 40) } else { Color32::from_rgb(56, 62, 80) });
                line(&d.p, b.center(), Align2::CENTER_CENTER, t, 13.0, if sure { FG } else { c }, b.width() - 12.0);
            }
            Kind::Link { value, .. } => {
                let at = pos2(right - 6.0, mid);
                d.p.add(egui::Shape::line(vec![at + vec2(-2.5, -5.0), at + vec2(2.5, 0.0), at + vec2(-2.5, 5.0)], Stroke::new(1.8, dim)));
                line(&d.p, pos2(right - 20.0, mid), Align2::RIGHT_CENTER, value, 12.5, dim, w - share - 50.0);
            }
            Kind::Progress(v) => {
                let t = Rect::from_min_max(pos2(x + share + 14.0, mid - 4.0), pos2(right, mid + 4.0));
                d.p.rect_filled(t, 4.0, Color32::from_rgb(52, 57, 72));
                d.p.rect_filled(Rect::from_min_max(t.min, pos2(t.left() + t.width() * v.clamp(0.0, 1.0), t.bottom())), 4.0, ACCENT);
            }
            Kind::Input { value, secret } => {
                pencil_icon(&d.p, pos2(right - 10.0, mid), 18.0, dim);
                let busy = s.busy.as_deref() == Some(l.key.as_str());
                let t = if busy { "Подождите…" } else if *secret { "" } else { value.as_str() };
                line(&d.p, pos2(right - 30.0, mid), Align2::RIGHT_CENTER, t, 13.0, dim, w - share - 60.0);
            }
            Kind::Hotkey(v) => {
                let on = s.catch.as_ref().is_some_and(|c| c.id == l.key);
                let t = match (on, l.key == "key") {
                    (true, true) => "Нажмите клавиши…  (Esc — отмена)",
                    (true, false) => "Нажмите Xbox + кнопку…  (B — отмена)",
                    _ => v.as_str(),
                };
                line(&d.p, pos2(right, mid), Align2::RIGHT_CENTER, t, 13.0, if on { FOCUS } else { dim }, w - share - 30.0);
            }
            // Drawn above.
            Kind::Header | Kind::Text | Kind::Tiles { .. } | Kind::Pictures { .. } | Kind::Screens { .. } | Kind::Board { .. } | Kind::Note { .. } | Kind::Item { .. } | Kind::Act { .. } | Kind::Rule | Kind::Curve { .. } | Kind::Player(_) | Kind::Month(_) | Kind::Weather(_) | Kind::Desk(_) | Kind::Graph { .. } | Kind::Log(_) => {}
        }
        if l.live() {
            d.hit(r, W::Line(l.key.clone()), 12.0);
            if let Some(t) = s.tracks.get(&l.key) {
                let top = if narrow { t.top() - 12.0 } else { r.top() };
                d.hit(Rect::from_min_max(pos2(t.left() - 12.0, top), pos2(t.right() + 12.0, r.bottom())), W::Track(l.key.clone()), 10.0);
            }
        }
    }
    d.p = whole;
    d.clip = clip;
    s.view = Some((view, y));
    let most = (y - view.height()).max(0.0);
    if s.chase && !s.tops.is_empty() {
        s.chase = false;
        // Over the picture the list goes to the line of the same button.
        let of = std::mem::take(&mut s.along).then_some(linked).flatten();
        if let W::Line(k) = &s.focus
            && let Some((_, top, h, _)) = s.tops.iter().find(|t| t.0 == *of.as_ref().unwrap_or(k))
        {
            // With a bit of what is next to it.
            let hi = (top - 34.0).max(0.0);
            s.scroll_to = s.scroll_to.clamp((top + h + 34.0 - view.height()).min(hi), hi);
        }
    }
    s.scroll_to = s.scroll_to.clamp(0.0, most);
    if most > 0.0 {
        let h = (view.height() * view.height() / y).max(24.0);
        let at = view.top() + (view.height() - h) * (s.scroll / most).clamp(0.0, 1.0);
        d.p.rect_filled(Rect::from_min_size(pos2(view.right() + 4.0, at), vec2(3.0, h)), 1.5, Color32::from_white_alpha(50));
    }
}

fn quick_section(d: &mut Draw, s: &mut Shown, levels: &Levels, net: &Net, body: Rect) {
    let t = s.list.map(|(_, t, closing)| {
        let e = ease(t.elapsed().as_secs_f32() / UNFOLD);
        if closing { 1.0 - e } else { e }
    });
    let unfold = t.unwrap_or(0.0);
    // Everything else fades as a list takes the place.
    let base = d.p.clone();
    d.p.multiply_opacity(1.0 - unfold);
    let live = s.list.is_none();
    let top = body.top();
    let half = (body.width() - gap()) / 2.0;
    // The window is a little lower than the sheet: the big tiles give way.
    // The window is wide: all the small ones in one line.
    let wide = body.width() > 560.0;
    let (first, second) = small_tiles(levels);
    // Rows and lines not there give their room to the big tiles.
    let rows = |n: usize, cols: usize| n.div_ceil(cols);
    let missing_rows = (if wide { 1 } else { 2 } + 1) as f32 - (rows(first.len(), if wide { 8 } else { 4 }) + rows(second.len(), 4)) as f32;
    let missing_lines = [levels.brightness.is_none(), levels.speaker.is_none(), levels.mic.is_none(), levels.outputs.is_empty()].iter().filter(|m| **m).count() as f32;
    let rest = if wide { 366.0 } else { 434.0 } - missing_rows.max(0.0) * (SMALL_H + 10.0) - missing_lines * LINE_H;
    // On a small screen everything is a little lower.
    let k = ((rest + 84.0 - body.height()) / 66.0).clamp(0.0, 1.0);
    let (small_h, line_h, between) = (SMALL_H - 10.0 * k, LINE_H - 6.0 * k, 10.0 - 2.0 * k);
    let tile_h = TILE_H.min(body.height() - rest).max(84.0 - 8.0 * k);
    let wifi = Rect::from_min_size(body.min, vec2(half, tile_h));
    let bt = wifi.translate(vec2(half + gap(), 0.0));
    let kept = d.hits.len();
    tile(d, wifi, W::Wifi, "Wi-Fi", net.wifi, &net.wifi_to, wifi_icon_full);
    tile(d, bt, W::Bluetooth, "Bluetooth", net.bluetooth, &net.bluetooth_to, bluetooth_icon);
    let mut y = top + tile_h + 14.0;
    for (l, v) in [
        (Level::Brightness, levels.brightness.map(|b| (b, false))),
        (Level::Speaker, levels.speaker),
        (Level::Mic, levels.mic),
    ] {
        let Some((v, muted)) = v else { continue };
        let r = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), line_h - 8.0));
        slider(d, r, l, v, muted);
        y += line_h;
    }
    let out = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), line_h - 6.0));
    if !levels.outputs.is_empty() {
        d.p.rect_filled(out, 12.0, boxed());
        headphones_icon(&d.p, pos2(out.left() + 24.0, out.center().y), 18.0, DIM);
        let name = levels.outputs.iter().find(|r| r.on).map_or("Выбрать выход", |r| r.name.as_str());
        line(&d.p, pos2(out.left() + 46.0, out.center().y), Align2::LEFT_CENTER, name, 14.0, FG, out.width() - 80.0);
        chevron(&d.p, pos2(out.right() - 20.0, out.center().y), DIM);
        d.hit(out, W::Output, 12.0);
        y += line_h + 6.0;
    }
    // In rows, without holes where a tile is not there; a row not full
    // shares its width among those in it.
    let flow = |d: &mut Draw, tiles: &[Small], cols: usize, mut y: f32| -> f32 {
        // As many in each as can be: five go three and two, not four and one.
        let cols = tiles.len().div_ceil(tiles.len().div_ceil(cols.max(1)).max(1)).max(1);
        for row in tiles.chunks(cols) {
            let n = row.len();
            let w = (body.width() - gap() * (n as f32 - 1.0)) / n as f32;
            for (i, t) in row.iter().enumerate() {
                let r = Rect::from_min_size(pos2(body.left() + i as f32 * (w + gap()), y), vec2(w, small_h));
                small_tile(d, r, t.what.clone(), &t.name, t.on, t.icon);
                if matches!(t.what, W::Jump(_)) {
                    let at = pos2(r.right() - 12.0, r.top() + 13.0);
                    d.p.add(egui::Shape::line(vec![at + vec2(-2.0, -4.0), at + vec2(2.0, 0.0), at + vec2(-2.0, 4.0)], Stroke::new(1.6, DIM)));
                }
            }
            y += small_h + between;
        }
        y
    };
    let y = flow(d, &first, if wide { 8 } else { 4 }, y);
    flow(d, &second, 4, y);
    d.p = base;
    if !live {
        d.hits.truncate(kept);
    }
    if let Some((l, _, _)) = s.list {
        let from = match l {
            List::Wifi => wifi,
            List::Bluetooth => bt,
            List::Output => out,
        };
        let lerp = |a: Pos2, b: Pos2| a + (b - a) * unfold;
        let r = Rect::from_min_max(lerp(from.min, body.min), lerp(from.max, body.max));
        list(d, s, l, levels, net, r, unfold);
    } else {
        s.view = None;
    }
}

/// A list unfolded out of its tile: an outlined box.
fn list(d: &mut Draw, s: &mut Shown, l: List, levels: &Levels, net: &Net, r: Rect, k: f32) {
    let whole = d.p.clone();
    d.p.rect_filled(r, 18.0, crate::theme::get().back(24, 27, 36, 255));
    d.p.rect_stroke(r, 18.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
    let clip = r.shrink(2.0);
    d.p = whole.with_clip_rect(clip);
    d.p.multiply_opacity(k);
    let (name, on) = match l {
        List::Wifi => ("Wi-Fi", net.wifi),
        List::Bluetooth => ("Bluetooth", net.bluetooth),
        List::Output => ("Куда выводить звук", None),
    };
    let head = Rect::from_min_size(r.min + vec2(8.0, 8.0), vec2(r.width() - 16.0, 44.0));
    line(&d.p, pos2(head.left() + 10.0, head.center().y), Align2::LEFT_CENTER, name, 16.0, FG, head.width() - 80.0);
    if let Some(on) = on {
        switch(&d.p, pos2(head.right() - 32.0, head.center().y), on);
        d.hit(head, W::Switch(l), 12.0);
    }
    let view = Rect::from_min_max(pos2(r.left() + 8.0, head.bottom() + 6.0), pos2(r.right() - 8.0, r.bottom() - 8.0));
    let rows = rows(l, levels, net);
    s.view = Some((view, rows.len() as f32 * ROW_H));
    if rows.is_empty() {
        let t = match (l, on) {
            (_, Some(false)) => "Выключено",
            (List::Wifi, _) => "Ищу сети…",
            (List::Bluetooth, _) => "Нет сопряжённых устройств. Сопрячь новое: Menu откроет окно, раздел Bluetooth",
            _ => "Ничего не найдено",
        };
        let g = d.p.layout(t.to_owned(), FontId::proportional(14.0), DIM, view.width() - 20.0);
        d.p.galley(view.min + vec2(10.0, 8.0), g, DIM);
    }
    let (p, outer) = (d.p.clone(), d.clip);
    d.p = p.with_clip_rect(view.expand2(vec2(5.0, 4.0)).intersect(clip));
    d.clip = view;
    for (i, row) in rows.iter().enumerate() {
        let rr = Rect::from_min_size(pos2(view.left(), view.top() + i as f32 * ROW_H - s.scroll), vec2(view.width(), ROW_H - 6.0));
        if !rr.intersects(view) {
            continue;
        }
        d.p.rect_filled(rr, 10.0, if row.on { Color32::from_rgb(36, 56, 98) } else { boxed() });
        let mid = rr.center().y;
        let x = rr.left() + 22.0;
        match l {
            List::Wifi => wifi_icon(&d.p, pos2(x, mid), 18.0, FG, row.signal.unwrap_or(0)),
            List::Bluetooth => bluetooth_icon(&d.p, pos2(x, mid), 18.0, if row.on { FG } else { DIM }),
            List::Output => speaker_icon(&d.p, pos2(x, mid), 18.0, if row.on { FG } else { DIM }, false),
        }
        let busy = s.busy.as_deref() == Some(row.id.as_str());
        let note = if busy { "Подождите…" } else { row.note.as_str() };
        let used = if note.is_empty() {
            0.0
        } else {
            let c = if row.on || busy { FG } else { DIM };
            line(&d.p, pos2(rr.right() - 12.0, mid), Align2::RIGHT_CENTER, note, 11.5, c, 150.0).width() + 12.0
        };
        line(&d.p, pos2(rr.left() + 42.0, mid), Align2::LEFT_CENTER, &row.name, 14.0, FG, rr.width() - 60.0 - used);
        d.hit(rr, W::Row(row.id.clone()), 10.0);
    }
    d.clip = outer;
    d.p = whole;
    if k < 1.0 {
        d.hits.retain(|h| matches!(h.1, W::Section(_)));
    }
}

fn tile(d: &mut Draw, r: Rect, w: W, name: &str, on: Option<bool>, to: &str, icon: fn(&Painter, Pos2, f32, Color32)) {
    let lit = on == Some(true);
    let (fill, fg, dim) = if lit { (ACCENT, Color32::WHITE, Color32::from_rgb(215, 226, 250)) } else { (boxed(), FG, DIM) };
    d.p.rect_filled(r, 18.0, fill);
    // A low one has its words beside the picture, not under it.
    let low = r.height() < 112.0;
    let (at, size) = if low { (pos2(r.left() + 30.0, r.center().y), 26.0) } else { (r.min + vec2(32.0, 34.0), 28.0) };
    icon(&d.p, at, size, if on.is_some() { fg } else { DIM });
    chevron(&d.p, pos2(r.right() - 20.0, r.top() + 22.0), dim);
    let (x, up) = if low { (r.left() + 56.0, r.height() / 2.0 - 19.0) } else { (r.left() + 14.0, 13.0) };
    let room = r.right() - 12.0 - x;
    line(&d.p, pos2(x, r.bottom() - up - 19.0), Align2::LEFT_BOTTOM, name, 16.0, fg, room - if low { 18.0 } else { 0.0 });
    let note = match on {
        None => "Недоступен",
        Some(false) => "Выключен",
        Some(true) if to.is_empty() => "Включён",
        Some(true) => to,
    };
    line(&d.p, pos2(x, r.bottom() - up), Align2::LEFT_BOTTOM, note, 12.0, dim, room);
    d.hit(r, w, 18.0);
}

/// A small tile of the quick section.
struct Small {
    what: W,
    name: String,
    on: bool,
    icon: fn(&Painter, Pos2, f32, Color32),
}

/// The small tiles there are here: the modes and switches, then those of
/// control. Without a gamepad (or touchscreen) theirs are left out.
fn small_tiles(levels: &Levels) -> (Vec<Small>, Vec<Small>) {
    let (pad, touch) = (crate::devices::pad(), crate::devices::touchscreen());
    let t = |what: W, name: &str, on: bool, icon: fn(&Painter, Pos2, f32, Color32)| Small { what, name: name.to_owned(), on, icon };
    let (mode, console) = bar::state();
    let mut first = Vec::new();
    if pad {
        first.push(t(W::Do(Action::PointerMode), "Стики", mode == PadMode::Sticks, target_icon));
        first.push(t(W::Do(Action::Desk), "Режим ПК", mode == PadMode::Desk, mouse_icon));
    }
    first.push(t(W::Do(Action::ProfileToggle), if console { "Консоль" } else { "ПК" }, false, if console { screen_icon } else { windows_icon }));
    first.push(t(W::Do(Action::Screenshot), "Снимок", false, camera_icon));
    let rec = crate::record::state();
    first.push(t(W::Do(Action::Record), &rec.map_or("Запись".to_owned(), |r| crate::record::words(r.0)), rec.is_some(), record_icon));
    let f = levels.flips;
    if let Some((hz, on)) = f.hz {
        first.push(t(W::Flip(Flip::Hz), &format!("{hz} Гц"), on, rate_icon));
    }
    if let Some(on) = f.vrr {
        first.push(t(W::Flip(Flip::Vrr), "VRR", on, vrr_icon));
    }
    if let Some(on) = f.lights {
        first.push(t(W::Flip(Flip::Lights), "Подсветка", on, ring_icon));
    }
    first.push(t(W::Flip(Flip::Saver), "Экономия", f.saver, leaf_icon));
    // Two lines of them at most: VRR has its place in the settings too.
    if first.len() > 8 {
        first.retain(|s| s.what != W::Flip(Flip::Vrr));
    }
    let mut second = Vec::new();
    if pad {
        second.push(t(W::Jump(crate::remap::PAGE), "Геймпад", false, crate::bar::pad_icon));
    }
    // In a game its switches take the hotkeys' place: they are for programs.
    if let Some((on, n)) = f.frames {
        second.push(t(W::Flip(Flip::Frames), &format!("Кадры {n}×"), on, frames_icon));
    }
    if let Some(on) = f.hud {
        second.push(t(W::Flip(Flip::Hud), "Показатели", on, hud_icon));
    }
    if f.frames.is_none() && f.hud.is_none() {
        second.push(t(W::Jump(crate::hotkeys::PAGE), "Клавиши", false, |p, c, s, col| part_icon(p, c, s, col, crate::hotkeys::PAGE)));
    }
    second.push(t(W::Flip(Flip::Keyboard), "Клавиатура", f.keyboard, |p, c, s, col| part_icon(p, c, s, col, "keyboard")));
    if touch {
        second.push(t(W::Flip(Flip::Gestures), "Жесты", f.gestures, |p, c, s, col| part_icon(p, c, s, col, "touch")));
    }
    // One line of them: with all there are the keyboard's is the least needed.
    if second.len() > 4 {
        second.retain(|s| s.what != W::Flip(Flip::Keyboard));
    }
    (first, second)
}

fn small_tile(d: &mut Draw, r: Rect, w: W, name: &str, on: bool, icon: fn(&Painter, Pos2, f32, Color32)) {
    d.p.rect_filled(r, 14.0, if on { ACCENT } else { boxed() });
    icon(&d.p, pos2(r.center().x, r.top() + r.height() * 0.37), 20.0, if on { Color32::WHITE } else { FG });
    line(&d.p, pos2(r.center().x, r.bottom() - 7.0), Align2::CENTER_BOTTOM, name, 11.5, if on { Color32::WHITE } else { DIM }, r.width() - 6.0);
    d.hit(r, w, 14.0);
}

/// A level in a chip (`popup`): its sign, how far, in percent.
pub fn level(p: &Painter, r: Rect, l: Level, v: f32, muted: bool) {
    let at = pos2(r.left() + 24.0, r.center().y);
    let c = if muted { BAD } else { FG };
    match l {
        Level::Brightness => sun_icon(p, at, 20.0, c),
        Level::Speaker => speaker_icon(p, at, 20.0, c, muted),
        Level::Mic => mic_icon(p, at, 20.0, c, muted),
    }
    let t = Rect::from_min_max(pos2(r.left() + 46.0, r.center().y - 3.0), pos2(r.right() - 62.0, r.center().y + 3.0));
    p.rect_filled(t, 3.0, Color32::from_rgb(52, 57, 72));
    let x = t.left() + t.width() * v.clamp(0.0, 1.0);
    if x > t.left() + 1.0 {
        p.rect_filled(Rect::from_min_max(t.min, pos2(x, t.bottom())), 3.0, if muted { Color32::from_rgb(92, 97, 112) } else { ACCENT });
    }
    let words = if muted { "выкл".to_owned() } else { format!("{:.0} %", v * 100.0) };
    p.text(pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER, words, FontId::proportional(14.0), if muted { BAD } else { FG });
}

fn slider(d: &mut Draw, r: Rect, l: Level, v: f32, muted: bool) {
    let t = track(r);
    let at = pos2(r.left() + 20.0, r.center().y);
    let c = if muted { BAD } else { FG };
    match l {
        Level::Brightness => sun_icon(&d.p, at, 20.0, c),
        Level::Speaker => speaker_icon(&d.p, at, 20.0, c, muted),
        Level::Mic => mic_icon(&d.p, at, 20.0, c, muted),
    }
    d.p.rect_filled(t, 5.0, Color32::from_rgb(52, 57, 72));
    let x = t.left() + t.width() * v.clamp(0.0, 1.0);
    let fill = if muted { Color32::from_rgb(92, 97, 112) } else { ACCENT };
    d.p.rect_filled(Rect::from_min_max(t.min, pos2(x, t.bottom())), 5.0, fill);
    d.p.circle_filled(pos2(x, t.center().y), 10.0, if muted { DIM } else { Color32::WHITE });
    let words = if muted { "выкл".to_owned() } else { format!("{:.0} %", v * 100.0) };
    line(&d.p, pos2(r.right() - 4.0, r.center().y), Align2::RIGHT_CENTER, &words, 12.5, if muted { BAD } else { DIM }, 46.0);
    d.hit(r, W::Slider(l), 12.0);
    if l != Level::Brightness {
        d.hit(Rect::from_center_size(at, vec2(40.0, r.height())), W::Mute(l), 10.0);
    }
}

// ------------------------------------------------------------ pictures

/// A section of the window, by its page.
pub fn part_icon(p: &Painter, c: Pos2, s: f32, col: Color32, page: &str) {
    match page {
        "quick" => sliders_icon(p, c, s, col),
        "power" => bolt_icon(p, c, s * 1.1, col),
        "main" | "windows" | "start" => windows_icon(p, c, s, col),
        "touch" => {
            // A tap: a dot and its rings.
            p.circle_filled(c + vec2(0.0, s * 0.1), s * 0.1, col);
            for (r, k) in [(0.26, 1.0), (0.42, 0.6)] {
                arc(p, c + vec2(0.0, s * 0.1), s * r, std::f32::consts::PI * 1.1, std::f32::consts::PI * 1.9, pen(s, col.gamma_multiply(k)));
            }
        }
        "panel_look" => {
            let r = Rect::from_center_size(c, vec2(s * 0.94, s * 0.7));
            p.rect_stroke(r, s * 0.1, pen(s, col), StrokeKind::Inside);
            p.rect_filled(Rect::from_min_max(pos2(r.right() - s * 0.36, r.top()), r.max), s * 0.1, col);
        }
        crate::wall::PAGE => {
            // A picture: hills and the sun.
            let r = Rect::from_center_size(c, vec2(s * 0.94, s * 0.72));
            p.rect_stroke(r, s * 0.1, pen(s, col), StrokeKind::Inside);
            p.circle_filled(c + vec2(s * 0.2, -s * 0.12), s * 0.08, col);
            let hills = [(-0.4, 0.24), (-0.16, -0.06), (0.04, 0.16), (0.16, 0.04), (0.4, 0.24)];
            p.add(egui::Shape::line(hills.iter().map(|(x, y)| c + vec2(*x, *y) * s).collect(), pen(s, col)));
        }
        "theme" => {
            // A palette's dabs round a ring.
            p.circle_stroke(c, s * 0.42, pen(s, col));
            for i in 0..4 {
                let a = std::f32::consts::PI * (1.05 + i as f32 * 0.3);
                p.circle_filled(c + Vec2::angled(a) * s * 0.22, s * 0.075, col);
            }
        }
        "off" => {
            let up = std::f32::consts::FRAC_PI_2 * 3.0;
            arc(p, c + vec2(0.0, s * 0.04), s * 0.4, up + 0.6, up + std::f32::consts::TAU - 0.6, pen(s, col));
            p.line_segment([c - vec2(0.0, s * 0.46), c - vec2(0.0, s * 0.02)], pen(s, col));
        }
        "notes" => bell_icon(p, c, s, col),
        media::PAGE => note_icon(p, c, s, col),
        today::PAGE => {
            let r = Rect::from_center_size(c + vec2(0.0, s * 0.04), vec2(s * 0.86, s * 0.78));
            p.rect_stroke(r, s * 0.12, pen(s, col), StrokeKind::Inside);
            p.hline(r.left()..=r.right(), r.top() + s * 0.24, pen(s, col));
            for x in [-0.2, 0.2] {
                p.line_segment([c + vec2(x * s, -s * 0.46), c + vec2(x * s, -s * 0.28)], pen(s, col));
                p.circle_filled(c + vec2(x * s, s * 0.18), s * 0.06, col);
            }
        }
        load::PAGE => {
            let pts = [(-0.48, 0.06), (-0.24, 0.06), (-0.1, -0.36), (0.1, 0.38), (0.24, 0.06), (0.48, 0.06)];
            p.add(egui::Shape::line(pts.iter().map(|(x, y)| c + vec2(*x, *y) * s).collect(), pen(s, col)));
        }
        crate::saver::PAGE => leaf_icon(p, c, s, col),
        crate::fans::PAGE => fan_icon(p, c, s, col),
        crate::lights::PAGE => ring_icon(p, c, s, col),
        sfx::PAGE => speaker_icon(p, c, s, col, false),
        "tray" => tray_icon(p, c, s, col),
        "wifi" => wifi_icon_full(p, c, s, col),
        "bluetooth" => bluetooth_icon(p, c, s, col),
        "keyboard" => {
            p.rect_stroke(Rect::from_center_size(c, vec2(s, s * 0.66)), s * 0.12, pen(s, col), StrokeKind::Inside);
            for x in [-0.24, 0.0, 0.24] {
                p.circle_filled(c + vec2(x * s, -s * 0.1), s * 0.06, col);
            }
            p.line_segment([c + vec2(-s * 0.22, s * 0.13), c + vec2(s * 0.22, s * 0.13)], pen(s, col));
        }
        "finger" => target_icon(p, c, s, col),
        crate::remap::PAGE => crate::bar::pad_icon(p, c, s, col),
        crate::storage::PAGE => {
            // A chip with its legs.
            p.rect_stroke(Rect::from_center_size(c, vec2(s * 0.58, s * 0.58)), s * 0.1, pen(s, col), StrokeKind::Inside);
            for k in [-0.16, 0.16] {
                for side in [-1.0, 1.0] {
                    p.line_segment([c + vec2(k * s, side * s * 0.3), c + vec2(k * s, side * s * 0.46)], pen(s, col));
                    p.line_segment([c + vec2(side * s * 0.3, k * s), c + vec2(side * s * 0.46, k * s)], pen(s, col));
                }
            }
        }
        "code" => {
            // A padlock.
            let body = Rect::from_center_size(c + vec2(0.0, s * 0.14), vec2(s * 0.72, s * 0.5));
            p.rect_filled(body, s * 0.08, col);
            arc(p, c - vec2(0.0, s * 0.11), s * 0.22, std::f32::consts::PI, std::f32::consts::TAU, pen(s, col));
            for x in [-0.22, 0.22] {
                p.line_segment([c + vec2(x * s, -s * 0.12), c + vec2(x * s, -s * 0.1)], pen(s, col));
            }
        }
        "hotkeys" => {
            // A keyboard: its edge, keys and the space bar.
            p.rect_stroke(Rect::from_center_size(c, vec2(s * 0.98, s * 0.66)), s * 0.1, pen(s, col), StrokeKind::Inside);
            for i in 0..4 {
                p.circle_filled(c + vec2((i as f32 - 1.5) * s * 0.19, -s * 0.1), s * 0.05, col);
            }
            p.line_segment([c + vec2(-s * 0.2, s * 0.12), c + vec2(s * 0.2, s * 0.12)], pen(s, col));
        }
        off::SHELLS => {
            // One behind another.
            p.rect_stroke(Rect::from_center_size(c + vec2(-s * 0.1, s * 0.1), vec2(s * 0.68, s * 0.56)), s * 0.1, pen(s, col), StrokeKind::Inside);
            p.add(egui::Shape::line(vec![c + vec2(-s * 0.2, -s * 0.36), c + vec2(s * 0.42, -s * 0.36), c + vec2(s * 0.42, s * 0.16)], pen(s, col)));
        }
        "paddles" => {
            for x in [-1.0, 1.0] {
                let b = Rect::from_center_size(c + vec2(x * s * 0.22, 0.0), vec2(s * 0.28, s * 0.8));
                p.rect_stroke(b, s * 0.13, pen(s, col), StrokeKind::Inside);
            }
        }
        "screen" => {
            p.rect_stroke(Rect::from_center_size(c - vec2(0.0, s * 0.1), vec2(s * 0.94, s * 0.64)), s * 0.1, pen(s, col), StrokeKind::Inside);
            p.line_segment([c + vec2(0.0, s * 0.22), c + vec2(0.0, s * 0.42)], pen(s, col));
            p.line_segment([c + vec2(-s * 0.22, s * 0.42), c + vec2(s * 0.22, s * 0.42)], pen(s, col));
        }
        "dash" => {
            // A bar with programs on it.
            p.rect_stroke(Rect::from_center_size(c, vec2(s * 0.95, s * 0.5)), s * 0.14, pen(s, col), StrokeKind::Middle);
            for dx in [-0.25, 0.0, 0.25] {
                p.circle_filled(c + vec2(dx * s, 0.0), s * 0.075, col);
            }
        }
        "bar" => {
            p.rect_stroke(Rect::from_center_size(c, vec2(s * 0.94, s * 0.7)), s * 0.1, pen(s, col), StrokeKind::Inside);
            p.rect_filled(Rect::from_min_size(c - vec2(s * 0.47, s * 0.35), vec2(s * 0.94, s * 0.22)), s * 0.1, col);
        }
        _ => {
            p.circle_stroke(c, s * 0.42, pen(s, col));
            p.circle_filled(c - vec2(0.0, s * 0.18), s * 0.065, col);
            p.line_segment([c - vec2(0.0, s * 0.02), c + vec2(0.0, s * 0.2)], pen(s * 1.2, col));
        }
    }
}

pub fn bell_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let at = |x: f32, y: f32| c + vec2(x, y) * s;
    let mut pts = vec![at(-0.4, 0.24), at(-0.29, 0.1), at(-0.29, -0.1)];
    pts.extend((1..12).map(|i| c + vec2(0.0, -s * 0.1) + Vec2::angled(std::f32::consts::PI * (1.0 + i as f32 / 12.0)) * s * 0.29));
    pts.extend([at(0.29, -0.1), at(0.29, 0.1), at(0.4, 0.24)]);
    p.add(egui::Shape::closed_line(pts, pen(s, col)));
    arc(p, at(0.0, 0.3), s * 0.12, 0.2, std::f32::consts::PI - 0.2, pen(s, col));
}

/// A tray with something lying in it.
pub fn tray_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let at = |x: f32, y: f32| c + vec2(x, y) * s;
    p.add(egui::Shape::line(vec![at(-0.44, 0.02), at(-0.44, 0.38), at(0.44, 0.38), at(0.44, 0.02)], pen(s, col)));
    for x in [-0.2, 0.2] {
        p.rect_filled(Rect::from_center_size(at(x, 0.08), vec2(s * 0.26, s * 0.26)), s * 0.06, col);
    }
    p.circle_filled(at(0.0, -0.26), s * 0.13, col);
}

/// A power profile's: a moon, scales, a bolt, sliders.
fn profile_icon(p: &Painter, c: Pos2, s: f32, col: Color32, id: &str) {
    match id {
        "quiet" => {
            // The moon: an arc, and a flatter one back.
            let (r, k) = (s * 0.44, 0.9_f32);
            let mut pts: Vec<Pos2> = (0..=20).map(|i| c + Vec2::angled(k + (std::f32::consts::TAU - 2.0 * k) * i as f32 / 20.0) * r).collect();
            let (a, b) = (pts[20], pts[0]);
            let m = a + (b - a) / 2.0 - vec2(r * 0.62, 0.0);
            pts.extend((1..12).map(|i| {
                let t = i as f32 / 12.0;
                let q = |a: Pos2, b: Pos2| a + (b - a) * t;
                q(q(a, m), q(m, b))
            }));
            p.add(egui::Shape::closed_line(pts, pen(s, col)));
        }
        "balanced" => {
            arc(p, c + vec2(0.0, s * 0.16), s * 0.44, -std::f32::consts::PI, 0.0, pen(s, col));
            p.line_segment([c + vec2(0.0, s * 0.16), c + vec2(0.0, -s * 0.12)], pen(s * 1.2, col));
            p.circle_filled(c + vec2(0.0, s * 0.16), s * 0.09, col);
        }
        "fast" => bolt_icon(p, c, s * 1.05, col),
        "same" | "xbox" | "ps" | "steam" => crate::bar::pad_icon(p, c, s, col),
        "wasd" | "arrows" => crate::start::keyboard_icon(p, c, s, col),
        "mouse" => mouse_icon(p, c, s, col),
        "finger" => {
            p.circle_stroke(c, s * 0.42, pen(s, col));
            p.circle_filled(c, s * 0.16, col);
        }
        "scroll" => {
            for d in [-1.0, 1.0] {
                let tip = c + vec2(0.0, 0.46 * d) * s;
                p.add(egui::Shape::line(vec![tip + vec2(-0.2, -0.2 * d) * s, tip, tip + vec2(0.2, -0.2 * d) * s], pen(s, col)));
            }
            p.circle_filled(c, s * 0.1, col);
        }
        "cross" => {
            for d in [vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(-1.0, 0.0), vec2(0.0, -1.0)] {
                p.rect_stroke(Rect::from_center_size(c + d * s * 0.3, Vec2::splat(s * 0.26)), 2.0, pen(s, col), StrokeKind::Middle);
            }
        }
        "other" => {
            for (y, d) in [(-0.16, 1.0), (0.16, -1.0)] {
                let (a, b) = (c + vec2(-0.4 * d, y) * s, c + vec2(0.4 * d, y) * s);
                p.line_segment([a, b], pen(s, col));
                p.add(egui::Shape::line(vec![b + vec2(-0.16 * d, -0.13) * s, b, b + vec2(-0.16 * d, 0.13) * s], pen(s, col)));
            }
        }
        "stickl" | "stickr" => {
            let d = if id == "stickl" { -1.0 } else { 1.0 };
            p.circle_stroke(c, s * 0.44, pen(s, col));
            p.circle_filled(c + vec2(d * s * 0.13, 0.0), s * 0.2, col);
        }
        "ring" => {
            for i in 0..8 {
                p.circle_filled(c + Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4) * s * 0.4, s * 0.085, col);
            }
        }
        "grid" => {
            for d in [vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0)] {
                p.rect_stroke(Rect::from_center_size(c + d * s * 0.23, Vec2::splat(s * 0.34)), 2.0, pen(s, col), StrokeKind::Middle);
            }
        }
        "weak" | "medium" | "strong" => {
            p.circle_filled(c, s * 0.11, col);
            let n = ["weak", "medium", "strong"].iter().position(|x| *x == id).unwrap_or(0);
            for r in [0.24, 0.38, 0.52].iter().take(n + 1) {
                for from in [-0.7, std::f32::consts::PI - 0.7] {
                    arc(p, c, s * r, from, from + 1.4, pen(s, col));
                }
            }
        }
        "own" => sliders_icon(p, c, s, col),
        "none" | "off" => {
            p.circle_stroke(c, s * 0.4, pen(s, col));
            p.line_segment([c + vec2(-s, s) * 0.28, c + vec2(s, -s) * 0.28], pen(s, col));
        }
        _ => sliders_icon(p, c, s, col),
    }
}

/// Two corners, pulled apart (to the window) or together (to the side).
fn expand_icon(p: &Painter, c: Pos2, s: f32, col: Color32, out: bool) {
    for k in [1.0, -1.0] {
        let at = |x: f32, y: f32| c + vec2(x, -y) * s * k;
        let (tip, a, b) = if out { ((0.45, 0.45), (0.1, 0.45), (0.45, 0.1)) } else { ((0.1, 0.1), (0.1, 0.45), (0.45, 0.1)) };
        p.add(egui::Shape::line(vec![at(a.0, a.1), at(tip.0, tip.1), at(b.0, b.1)], Stroke::new(1.8, col)));
    }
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

fn pencil_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.line_segment([c + vec2(-s * 0.3, s * 0.3), c + vec2(s * 0.3, -s * 0.3)], Stroke::new(s * 0.2, col));
    p.line_segment([c + vec2(-s * 0.4, s * 0.46), c + vec2(s * 0.4, s * 0.46)], pen(s, col));
}

fn pen(s: f32, c: Color32) -> Stroke {
    Stroke::new((s * 0.09).max(1.2), c)
}

fn arc(p: &Painter, c: Pos2, r: f32, a0: f32, a1: f32, st: Stroke) {
    let pts = (0..=14).map(|i| c + Vec2::angled(a0 + (a1 - a0) * i as f32 / 14.0) * r).collect();
    p.add(egui::Shape::line(pts, st));
}

pub fn wifi_icon(p: &Painter, c: Pos2, s: f32, col: Color32, signal: u8) {
    use std::f32::consts::FRAC_PI_4;
    let base = c + vec2(0.0, s * 0.36);
    p.circle_filled(base, s * 0.09, col);
    for (i, r) in [0.32, 0.58, 0.84].into_iter().enumerate() {
        let lit = signal as usize > [15, 45, 70][i];
        let col = if lit { col } else { col.gamma_multiply(0.3) };
        arc(p, base, s * r, -3.0 * FRAC_PI_4, -FRAC_PI_4, Stroke::new((s * 0.11).max(1.3), col));
    }
}

fn wifi_icon_full(p: &Painter, c: Pos2, s: f32, col: Color32) {
    wifi_icon(p, c, s, col, 100);
}

/// Frames one after another.
fn rate_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    for (i, k) in [0.35, 0.65, 1.0].into_iter().enumerate() {
        let r = Rect::from_center_size(c + vec2((i as f32 - 1.0) * s * 0.24, 0.0), vec2(s * 0.46, s * 0.72));
        p.rect_stroke(r, s * 0.1, pen(s, col.gamma_multiply(k)), StrokeKind::Inside);
    }
}

/// Frames one behind another, the last the brightest.
fn frames_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    for (at, k) in [(-0.2, 0.4), (0.0, 0.65), (0.2, 1.0)] {
        let r = Rect::from_center_size(c + vec2(at * s, at * s * 0.8), vec2(s * 0.56, s * 0.46));
        p.rect_stroke(r, s * 0.1, pen(s, col.gamma_multiply(k)), StrokeKind::Middle);
    }
}

/// A screen with a line of frame times in its corner.
fn hud_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.rect_stroke(Rect::from_center_size(c, vec2(s * 1.05, s * 0.8)), s * 0.14, pen(s, col), StrokeKind::Middle);
    let line = [(-0.34, 0.08), (-0.16, 0.08), (-0.04, -0.18), (0.08, 0.16), (0.18, 0.02), (0.34, 0.02)];
    p.add(egui::Shape::line(line.iter().map(|(x, y)| c + vec2(x * s, y * s)).collect(), pen(s, col)));
}

/// Steps of different widths.
fn vrr_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    for x in [-0.46, -0.3, -0.04, 0.2, 0.46] {
        p.line_segment([c + vec2(x * s, -s * 0.34), c + vec2(x * s, s * 0.34)], pen(s, col));
    }
}

/// A stick and the light round it.
fn ring_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.circle_filled(c, s * 0.17, col);
    p.circle_stroke(c, s * 0.34, pen(s, col));
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let v = vec2(a.cos(), a.sin());
        p.line_segment([c + v * s * 0.46, c + v * s * 0.54], pen(s, col));
    }
}

fn leaf_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    // Between two arcs from the stem's end to the tip.
    let (a, b) = (c + vec2(-0.34, 0.34) * s, c + vec2(0.42, -0.42) * s);
    let bow = |k: f32| (0..=12).map(move |i| {
        let t = i as f32 / 12.0;
        let m = a + (b - a) * t;
        m + vec2(0.707, 0.707) * (k * s * (t * std::f32::consts::PI).sin())
    });
    let mut pts: Vec<Pos2> = bow(0.32).collect();
    pts.extend(bow(-0.32).collect::<Vec<_>>().into_iter().rev());
    p.add(egui::Shape::closed_line(pts, pen(s, col)));
    p.line_segment([c + vec2(-0.48, 0.48) * s, c + vec2(0.12, -0.12) * s], pen(s, col));
}

fn bluetooth_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let (w, h) = (s * 0.26, s * 0.46);
    let pts = [(-w, -h * 0.5), (w, h * 0.5), (0.0, h), (0.0, -h), (w, -h * 0.5), (-w, h * 0.5)];
    p.add(egui::Shape::line(pts.iter().map(|&(x, y)| c + vec2(x, y)).collect(), pen(s, col)));
}

fn sun_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.circle_stroke(c, s * 0.2, pen(s, col));
    for i in 0..8 {
        let d = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
        p.line_segment([c + d * s * 0.34, c + d * s * 0.48], pen(s, col));
    }
}

fn crossed(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.line_segment([c + vec2(-s, -s) * 0.42, c + vec2(s, s) * 0.42], pen(s * 1.2, col));
}

fn speaker_icon(p: &Painter, c: Pos2, s: f32, col: Color32, muted: bool) {
    let x = c.x - s * 0.12;
    p.rect_filled(Rect::from_min_max(pos2(x - s * 0.32, c.y - s * 0.15), pos2(x - s * 0.1, c.y + s * 0.15)), 1.0, col);
    let cone = [(-0.16, -0.15), (0.12, -0.38), (0.12, 0.38), (-0.16, 0.15)];
    p.add(egui::Shape::convex_polygon(cone.iter().map(|&(a, b)| pos2(x + a * s, c.y + b * s)).collect(), col, Stroke::NONE));
    if muted {
        crossed(p, c, s, col);
    } else {
        arc(p, pos2(x + s * 0.12, c.y), s * 0.2, -0.9, 0.9, pen(s, col));
        arc(p, pos2(x + s * 0.12, c.y), s * 0.38, -0.9, 0.9, pen(s, col));
    }
}

fn mic_icon(p: &Painter, c: Pos2, s: f32, col: Color32, muted: bool) {
    p.rect_filled(Rect::from_center_size(c - vec2(0.0, s * 0.14), vec2(s * 0.28, s * 0.56)), s * 0.14, col);
    arc(p, c - vec2(0.0, s * 0.06), s * 0.3, 0.0, std::f32::consts::PI, pen(s, col));
    p.line_segment([c + vec2(0.0, s * 0.24), c + vec2(0.0, s * 0.46)], pen(s, col));
    if muted {
        crossed(p, c, s, col);
    }
}

fn headphones_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    arc(p, c + vec2(0.0, s * 0.1), s * 0.42, -std::f32::consts::PI, 0.0, pen(s, col));
    for x in [-0.42, 0.42] {
        p.rect_filled(Rect::from_center_size(c + vec2(x * s, s * 0.24), vec2(s * 0.2, s * 0.34)), s * 0.06, col);
    }
}

fn chevron(p: &Painter, c: Pos2, col: Color32) {
    p.add(egui::Shape::line(vec![c + vec2(-5.0, -2.5), c + vec2(0.0, 2.5), c + vec2(5.0, -2.5)], Stroke::new(1.8, col)));
}

fn switch(p: &Painter, c: Pos2, on: bool) {
    let r = Rect::from_center_size(c, vec2(44.0, 24.0));
    p.rect_filled(r, 12.0, if on { ACCENT } else { Color32::from_rgb(62, 67, 82) });
    p.circle_filled(c + vec2(if on { 10.0 } else { -10.0 }, 0.0), 9.0, Color32::WHITE);
}

/// Three blades round a hub.
fn fan_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.circle_stroke(c, s * 0.46, pen(s, col));
    for i in 0..3 {
        let a = i as f32 * std::f32::consts::TAU / 3.0;
        let dir = |a: f32| vec2(a.cos(), a.sin());
        let blade: Vec<Pos2> = (0..=8)
            .map(|k| {
                let t = k as f32 / 8.0;
                c + dir(a + t * 1.1) * s * (0.1 + 0.28 * t)
            })
            .chain((0..=8).rev().map(|k| {
                let t = k as f32 / 8.0;
                c + dir(a + 0.5 + t * 0.6) * s * (0.1 + 0.28 * t)
            }))
            .collect();
        p.add(egui::Shape::convex_polygon(blade, col, Stroke::NONE));
    }
    p.circle_filled(c, s * 0.08, col);
}

pub fn sliders_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    for (i, x) in [0.18, -0.2, 0.06].into_iter().enumerate() {
        let y = c.y + (i as f32 - 1.0) * s * 0.34;
        p.line_segment([pos2(c.x - s * 0.45, y), pos2(c.x + s * 0.45, y)], pen(s, col));
        p.circle_filled(pos2(c.x + x * s, y), s * 0.13, col);
    }
}

pub fn bolt_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    for pts in [[(0.12, -0.48), (-0.28, 0.08), (0.04, 0.08)], [(-0.12, 0.48), (0.28, -0.08), (-0.04, -0.08)]] {
        p.add(egui::Shape::convex_polygon(pts.iter().map(|&(x, y)| c + vec2(x, y) * s).collect(), col, Stroke::NONE));
    }
}

fn target_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.circle_stroke(c, s * 0.4, pen(s, col));
    p.circle_filled(c, s * 0.15, col);
}

fn mouse_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.rect_stroke(Rect::from_center_size(c, vec2(s * 0.56, s * 0.86)), s * 0.28, pen(s, col), StrokeKind::Inside);
    p.line_segment([c - vec2(0.0, s * 0.26), c - vec2(0.0, s * 0.06)], pen(s, col));
}

fn screen_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.rect_stroke(Rect::from_center_size(c - vec2(0.0, s * 0.06), vec2(s * 0.92, s * 0.6)), s * 0.1, pen(s, col), StrokeKind::Inside);
    p.line_segment([c + vec2(-s * 0.2, s * 0.42), c + vec2(s * 0.2, s * 0.42)], pen(s, col));
}

pub fn windows_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    for (x, y) in [(-0.22, -0.2), (0.22, -0.2), (-0.22, 0.2), (0.22, 0.2)] {
        p.rect_filled(Rect::from_center_size(c + vec2(x, y) * s, vec2(s * 0.36, s * 0.32)), s * 0.06, col);
    }
}

pub fn record_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.circle_stroke(c, s * 0.42, pen(s, col));
    p.circle_filled(c, s * 0.22, col);
}

fn camera_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.rect_filled(Rect::from_center_size(c - vec2(0.0, s * 0.3), vec2(s * 0.3, s * 0.14)), s * 0.04, col);
    p.rect_stroke(Rect::from_center_size(c + vec2(0.0, s * 0.04), vec2(s * 0.92, s * 0.62)), s * 0.12, pen(s, col), StrokeKind::Inside);
    p.circle_stroke(c + vec2(0.0, s * 0.04), s * 0.16, pen(s, col));
}

// ------------------------------------------------------------ Wayland

impl CompositorHandler for Panel {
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

impl OutputHandler for Panel {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Panel {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        if self.shown.is_some() {
            self.gone();
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        self.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if let Some(s) = &mut self.shown {
            // All of it fits beside the dock and off the edges.
            let (top, bottom) = crate::bar::strip();
            let under = dash::foot(&s.output).filter(|f| stands(self.size, s.zoom, s.left, f)).map_or(0.0, |f| f.high + f.gap);
            let room = self.size.1 as f32 - top - bottom - under;
            s.ui = s.zoom.min(room / (HEIGHT + margin() * 2.0)).max(0.1);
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

impl TouchHandler for Panel {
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
            s.touch = None;
            if let Some(e) = &mut s.editor {
                e.cancel();
                self.dirty = true;
            }
        }
    }
}

impl PointerHandler for Panel {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        self.pointed(events);
    }
}

impl Panel {
    /// The virtual finger's hover (src/hover.rs), as the mouse's motion.
    fn hovered(&mut self, h: crate::hover::Hover) {
        if let Some(surface) = self.layer.as_ref().map(|l| l.wl_surface().clone()) {
            self.pointed(&[h.event(&surface)]);
        }
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        const BTN_LEFT: u32 = 0x110;
        for e in events {
            if self.layer.as_ref().is_none_or(|l| *l.wl_surface() != e.surface) {
                continue;
            }
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Press { button: BTN_LEFT, .. } => self.touch_down(MOUSE, x, y),
                PointerEventKind::Motion { .. } => {
                    if let Some(s) = &mut self.shown {
                        s.hover = Some(pos2(x / s.ui, y / s.ui));
                        if let Some(e) = &mut s.editor {
                            e.hover(s.hover);
                        }
                        self.dirty = true;
                    }
                    self.touch_move(MOUSE, x, y);
                }
                PointerEventKind::Leave { .. } => {
                    if let Some(s) = &mut self.shown {
                        s.hover = None;
                        if let Some(e) = &mut s.editor {
                            e.hover(None);
                        }
                        self.dirty = true;
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    let Some(s) = self.shown.as_mut().filter(|s| s.editor.is_none()) else { continue };
                    let by = vertical.absolute as f32 * 2.0 / s.ui;
                    let at = pos2(x / s.ui, y / s.ui);
                    let (to, view) = match s.nav_view.filter(|v| v.0.contains(at)) {
                        Some(v) => (&mut s.nav_to, Some(v)),
                        None => (&mut s.scroll_to, s.view),
                    };
                    if let Some((view, all)) = view {
                        *to = (*to + by).clamp(0.0, (all - view.height()).max(0.0));
                        self.dirty = true;
                    }
                }
                PointerEventKind::Release { button: BTN_LEFT, .. } => self.touch_up(MOUSE),
                _ => {}
            }
        }
    }
}

/// Only while a chord is chosen (`grab_keys`).
impl KeyboardHandler for Panel {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        if self.shown.as_ref().is_some_and(|s| s.catch.is_some()) {
            self.key(e.raw_code, true);
        } else {
            self.keyed(&e, true, false);
        }
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        if self.shown.as_ref().is_some_and(|s| s.catch.is_none()) {
            self.keyed(&e, true, true);
        }
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        if self.shown.as_ref().is_some_and(|s| s.catch.is_some()) {
            self.key(e.raw_code, false);
        } else {
            self.keyed(&e, false, false);
        }
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        self.mods = m;
    }
}

impl SeatHandler for Panel {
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

impl ProvidesRegistryState for Panel {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Panel {
    fn event(
        p: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            p.scale = scale as f64 / 120.0;
            p.resize();
        }
    }
}

delegate_noop!(Panel: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Panel: ignore wp_viewporter::WpViewporter);
delegate_noop!(Panel: ignore wp_viewport::WpViewport);
delegate_seat!(Panel);
delegate_touch!(Panel);
delegate_pointer!(Panel);
delegate_keyboard!(Panel);
delegate_compositor!(Panel);
delegate_output!(Panel);
delegate_layer!(Panel);
delegate_registry!(Panel);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulled_and_spread() {
        let still = |mut p: Pulled| {
            p.last = Instant::now() - Duration::from_millis(200);
            p.stays()
        };
        assert!(still(Pulled::new(0.0, 0.4)) && !still(Pulled::new(0.0, 0.2)));
        assert!(still(Pulled::new(1.0, -0.2)) && !still(Pulled::new(1.0, -0.4)));
        let mut p = Pulled::new(1.0, 0.0);
        p.go(3.0);
        p.go(-0.5);
        assert!((p.at() - 0.5).abs() < 0.001);
        assert_eq!((spread(0.0, 1.0), spread(0.0, 0.5), spread(0.0, 2.0)), (0.0, 0.0, 1.0));
        assert_eq!((spread(1.0, 1.0), spread(1.0, 1.5), spread(1.0, 0.5)), (1.0, 1.0, 0.0));
    }


    #[test]
    fn the_sheet_meets_the_apps_dock() {
        let foot = |left, right| Some(Foot { side: Side::Bottom, from: left, to: right, high: 60.0, gap: 0.0, zone: true, joins: true });
        let r = Rect::from_min_max(pos2(600.0, 0.0), pos2(1000.0, 500.0));
        let of = |f, stands| Joint::of(f, stands, r, 1.0, 1000.0, false, 16.0);
        // Along all of the edge: a full flare.
        assert_eq!(of(foot(0.0, 1000.0), true), Joint { inner: 16.0, air: None, outer: 0.0 });
        // Its own corner is near: each has half.
        assert_eq!(of(foot(580.0, 1000.0), true).inner, 10.0);
        // Narrower than the sheet, and short of the screen's side.
        assert_eq!(of(foot(620.0, 1000.0), true), Joint { inner: 0.0, air: Some(10.0), outer: 0.0 });
        assert_eq!(of(foot(300.0, 900.0), true).outer, 16.0);
        // Beside it.
        assert_eq!(of(foot(300.0, 588.0), false).inner, 6.0);
        assert_eq!(of(None, false).inner, 16.0);
    }

    #[test]
    fn points_give_way() {
        let (lo, hi) = ([30.0, 0.0], [100.0, 100.0]);
        let c = [[40.0, 0.0], [60.0, 40.0], [80.0, 100.0]];
        assert_eq!(push_point(&c, 1, [85.0, 20.0], lo, hi), [[40.0, 0.0], [85.0, 20.0], [85.0, 100.0]]);
        assert_eq!(push_point(&c, 1, [20.0, 120.0], lo, hi), [[30.0, 0.0], [30.0, 100.0], [80.0, 100.0]]);
        assert_eq!(push_point(&c, 5, [0.0, 0.0], lo, hi), c);
        let g = Rect::from_min_max(pos2(0.0, 0.0), pos2(70.0, 100.0));
        assert_eq!(graph_at(g, lo, hi, [65.0, 25.0]), pos2(35.0, 75.0));
    }

    #[test]
    fn section_in_sight() {
        // Eleven of them fit.
        let h = 517.0;
        let top = |i: usize, at: f32| NAV_PAD + i as f32 * NAV_H - at;
        let at = |i: usize| top(i, 0.0);
        assert_eq!((in_sight(0.0, at(0), h), in_sight(0.0, at(5), h)), (0.0, 0.0));
        let low = in_sight(0.0, at(14), h);
        assert!(low > 0.0 && top(13, low) >= 0.0 && top(15, low) + NAV_H <= h);
        // Back up: the one above shows as well.
        assert!(top(2, in_sight(low, at(3), h)) >= 0.0);
        assert_eq!(in_sight(low, at(0), h), 0.0);
    }
}
