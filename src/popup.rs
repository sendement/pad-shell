//! What comes up by itself: new notifications, as cards at the top for a
//! moment; and the lists that unfold from the dock under the mouse (the
//! tray, the notifications). Both take touches and clicks only where they
//! are drawn, never the keyboard, so a game under them is left alone.

use crate::thumbs::{self, Mode, Thumbs};
use crate::config::Config;
use crate::icons::{Pic, Textures};
use crate::notes::{self, Heard, Note};
use crate::settings::{Kind, Line};
use crate::switcher::{Gl, init_egl};
use crate::tray;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
use khronos_egl as egl;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use crate::edge::Corners;
use crate::stick::{Around, At, Seat};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_touch, registry_handlers,
};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Which {
    Tray,
    Notes,
    /// One program of the tray (`tray::tag`), its menu unfolded.
    App(u64),
    /// The clock's, the battery's, a workspace's (src/cards.rs).
    Card(crate::cards::Card),
}

/// A card waits so long under the mouse before it shows: one only passed
/// over shows nothing.
const CARD_WAIT: Duration = Duration::from_millis(400);

/// Where on the dock it is.
#[derive(Debug, Clone)]
pub struct Place {
    pub output: String,
    /// The dock's zoom, and that of what it opens.
    pub ui: f32,
    pub card: f32,
    /// The middle of the icon, logical px.
    pub x: f32,
    /// The dock is at the bottom.
    pub bottom: bool,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    /// The virtual finger hovers over it.
    Hover(crate::hover::Hover),
    /// The mouse is on its icon, or the icon was tapped.
    Dock { which: Which, at: Place, tap: bool },
    /// The mouse left the icon.
    Leave,
    Note(u32),
    Changed,
    /// Drawn again (the magnifier wants its picture).
    Redraw,
    /// A chip for a moment: under the dock's item, or at the bottom of the
    /// screen in focus without one.
    Hint { what: Said, at: Option<Place> },
    /// The glass under the docks changed (src/glass.rs).
    Glass,
    /// The list or card out goes (the apps menu comes).
    Hide,
}

/// What a chip says.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    /// Caps Lock and such: on or off.
    Lock(String, bool),
    /// The layout: from, to.
    Layout(String, String),
    /// Sound or brightness, of the whole; muted.
    Level(crate::quick::Level, f32, bool),
}

/// How long a chip stays.
const FLASH: Duration = Duration::from_millis(1500);

struct Hint {
    what: Said,
    /// It came; last told anew (the levels), and from what.
    since: Instant,
    told: Instant,
    from: f32,
    output: String,
    /// Its scale; the dock's (for the corners' size).
    ui: f32,
    dock_ui: f32,
    /// Its middle, logical px (None: the screen's), and at the bottom.
    mid: Option<f32>,
    bottom: bool,
}

impl Hint {
    fn over(&self) -> bool {
        self.told.elapsed() >= FLASH + HINT_FADE
    }

    /// The level as drawn: it runs to the new one.
    fn level(&self) -> f32 {
        let Said::Level(_, to, _) = self.what else { return 0.0 };
        self.from + (to - self.from) * ease(self.told.elapsed().as_secs_f32() / 0.12)
    }

    /// The same level goes on: the chip stays where it is.
    fn goes_on(&self, what: &Said, at: &Option<Place>) -> bool {
        matches!((&self.what, what), (Said::Level(a, ..), Said::Level(b, ..)) if a == b)
            && self.told.elapsed() < FLASH
            && at.as_ref().is_none_or(|a| a.output == self.output)
    }
}

static TO: Mutex<Option<channel::Sender<Cmd>>> = Mutex::new(None);

pub fn send(c: Cmd) {
    if let Some(t) = &*TO.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = t.send(c);
    }
}

pub fn spawn() -> anyhow::Result<()> {
    let (tx, rx) = channel::channel::<Cmd>();
    {
        let tx = tx.clone();
        crate::hover::sink(&["pad-shell-note", "pad-shell-list"], move |h| {
            let _ = tx.send(Cmd::Hover(h));
        });
    }
    std::thread::Builder::new().name("popup".into()).spawn(move || {
        if let Err(e) = run(rx) {
            log::error!("popups: {e:#}");
            *TO.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    })?;
    *TO.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    notes::hear(|h| {
        send(match h {
            Heard::New(id) => Cmd::Note(id),
            Heard::Changed => Cmd::Changed,
        })
    });
    tray::hear(|| send(Cmd::Changed));
    crate::peek::register(|| send(Cmd::Redraw));
    Ok(())
}

const SLIDE: f32 = 0.22;
/// Cards at once, when they do not lie in a stack.
const MOST: usize = 3;
/// In a stack: kept, spread out, and how far each looks out from under the
/// one above.
const STACK: usize = 20;
const SPREAD: usize = 5;
const PEEK: f32 = 9.0;
const CARD: Vec2 = Vec2::new(400.0, 78.0);
const CARD_GAP: f32 = 8.0;
const LIST_W: f32 = 340.0;
/// The weather beside the month.
const WEATHER_W: f32 = 320.0;
/// The clock's month: where its first row of days is, and the rows' step.
const MONTH_TOP: f32 = 142.0;
const MONTH_ROW: f32 = 28.0;
/// The mouse may be off the icon and the list for so long.
const GRACE: Duration = Duration::from_millis(350);
const TAP: f32 = 12.0;
const LONG: Duration = Duration::from_millis(450);
/// Touch id the mouse plays.
const MOUSE: i32 = i32::MIN;

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);
/// Cards and lists, see-through as the theme sets it.
fn back() -> Color32 {
    crate::theme::get().back(17, 19, 26, 248)
}
const BOX: Color32 = Color32::from_rgb(38, 42, 54);
const ACCENT: Color32 = Color32::from_rgb(70, 120, 220);
const BLUE: Color32 = Color32::from_rgb(140, 175, 245);
const BAD: Color32 = Color32::from_rgb(255, 120, 110);

/// How long a chip slides or fades.
const HINT_FADE: Duration = Duration::from_millis(220);

/// A chip: stuck to the dock (or the edge) as the lists are set, or a card
/// of its own off it.
fn hint(p: &Painter, h: &Hint, size: Vec2) {
    let t = h.since.elapsed().as_secs_f32();
    let fade = HINT_FADE.as_secs_f32();
    let k = ease((t / fade).min(((FLASH + HINT_FADE).as_secs_f32() - h.told.elapsed().as_secs_f32()) / fade).clamp(0.0, 1.0));
    let theme = crate::theme::get();
    let font = FontId::proportional(17.0);
    let parts: Vec<(String, Color32)> = match &h.what {
        Said::Lock(name, on) => vec![(name.clone(), if *on { FG } else { DIM })],
        Said::Layout(from, to) => vec![(from.clone(), DIM), ("  →  ".into(), DIM), (to.clone(), FG)],
        Said::Level(..) => Vec::new(),
    };
    let galleys: Vec<_> = parts.into_iter().map(|(t, c)| p.layout_no_wrap(t, font.clone(), c)).collect();
    let text_w: f32 = galleys.iter().map(|g| g.size().x).sum();
    let dot = matches!(h.what, Said::Lock(..));
    let w = if matches!(h.what, Said::Level(..)) { 270.0 } else { text_w + 36.0 + if dot { 22.0 } else { 0.0 } };
    let high = 40.0;
    let mid = h.mid.map_or(size.x / 2.0, |m| m / h.ui);
    let around = Around::of(&h.output, size * h.ui, h.ui);
    let round = theme.edge_round * h.dock_ui / h.ui;
    let corners = theme.lists.unwrap_or(Corners::In);
    let seat = around.seat(vec2(w, high), At::Mid(mid), h.bottom, corners, round, theme.margin.max(8.0));
    let mut p = p.clone();
    let r = match theme.lists {
        Some(_) if seat.on => {
            let out = seat.grown(high * k);
            seat.paint(&p, out, theme.dock());
            seat.sit("hint", &h.output);
            p.set_clip_rect(out);
            seat.slid(k)
        }
        // Off the edge: out from under it (the dock, or the screen's).
        stuck => {
            let edge = if h.bottom { around.area.bottom() } else { around.area.top() };
            let r = seat.rect;
            let far = if h.bottom { edge - r.top() } else { r.bottom() - edge };
            let r = r.translate(vec2(0.0, (1.0 - k) * if h.bottom { far } else { -far }));
            p.set_clip_rect(if h.bottom { Rect::everything_above(edge) } else { Rect::everything_below(edge) }.intersect(p.clip_rect()));
            let rr = 12.0 * theme.round;
            if stuck.is_some() {
                seat.paint(&p, r, theme.dock());
            } else {
                p.rect_filled(r, rr, back());
                p.rect_stroke(r, rr, Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
            }
            r
        }
    };
    if let Said::Level(l, _, muted) = h.what {
        return crate::panel::level(&p, r, l, h.level(), muted);
    }
    let mut x = r.center().x - (w - 36.0) / 2.0;
    if let Said::Lock(_, on) = h.what {
        let c = pos2(x + 6.0, r.center().y);
        if on {
            p.circle_filled(c, 5.5, BLUE);
        } else {
            p.circle_stroke(c, 5.5, Stroke::new(1.5, DIM));
        }
        x += 22.0;
    }
    for g in galleys {
        let gw = g.size().x;
        p.galley(pos2(x, r.center().y - g.size().y / 2.0), g, FG);
        x += gw;
    }
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

struct Toast {
    note: Note,
    /// The same program's earlier ones, in its place now.
    also: Vec<u32>,
    since: Instant,
    until: Instant,
    closing: Option<Instant>,
    /// How far from the edge it is now, sliding to its place, and how deep
    /// in the stack.
    y: Option<f32>,
    deep: f32,
    /// When a newer one of the program took its place.
    bumped: Option<Instant>,
}

/// Where the cards are and how big.
#[derive(Debug, Clone, PartialEq)]
struct Look {
    output: String,
    ui: f32,
    /// -1 left, 0 middle, 1 right.
    side: i8,
    bottom: bool,
    /// This many fit one by one.
    rows: usize,
    stuck: Option<Stuck>,
}

/// The cards as one sheet that sticks to the edges.
#[derive(Debug, Clone, PartialEq)]
struct Stuck {
    /// On the surface, points.
    seat: Seat,
    /// The surface on the monitor, logical px.
    at: (i32, i32),
    size: (u32, u32),
}

impl Stuck {
    /// `z`: the cards' zoom, `base` without their own size; the monitor's
    /// size and scale.
    fn new(around: &Around, side: i8, bottom: bool, rows: usize, corners: Corners, base: f32, (w, h): (f32, f32), scale: f32) -> Stuck {
        let z = around.z;
        let t = crate::theme::get();
        let round = t.edge_round * base / z;
        let at = match side {
            -1 => At::Left,
            1 => At::Right,
            _ => At::Mid(w / z / 2.0),
        };
        let mut seat = around.seat(vec2(CARD.x, CARD.y * rows as f32), at, bottom, corners, round, t.margin.max(8.0));
        // Its corners are to fit on the surface.
        let r = seat.rect.expand(round + 1.0) * z;
        // Whole pixels, or it would lie between them.
        let whole = |v: f32| crate::edge::fit(v.max(0.0) as u32, scale, false) as f32;
        let (x, y) = (whole(r.left()), whole(r.top()));
        let whole = |v: f32| crate::edge::fit(v.ceil() as u32, scale, true);
        let size = (whole(r.right().min(w) - x), whole(r.bottom().min(h) - y));
        seat.rect = seat.rect.translate(-vec2(x, y) / z);
        Stuck { seat, at: (x as i32, y as i32), size }
    }
}

impl Look {
    /// `pos` as in the config; the monitor's zoom and size, logical px.
    fn new(output: String, pos: &str, size: f32, ui: f32, (w, h): (f32, f32)) -> Look {
        let ui = (ui * size.clamp(0.3, 3.0)).min(w / (CARD.x + 24.0)).max(0.1);
        let fit = ((h / ui - 60.0) / (CARD.y + CARD_GAP)) as usize;
        Look {
            output,
            ui,
            side: if pos.ends_with("left") { -1 } else if pos.ends_with("right") { 1 } else { 0 },
            bottom: pos.starts_with("bottom"),
            rows: fit.clamp(1, SPREAD),
            stuck: None,
        }
    }

    /// The surface, points.
    fn size(&self) -> Vec2 {
        vec2(CARD.x + 24.0, (CARD.y + CARD_GAP) * self.rows as f32 + PEEK * 2.0 + 12.0)
    }

    fn rect(&self, y: f32, deep: f32) -> Rect {
        if let Some(s) = &self.stuck {
            let r = s.seat.rect;
            return Rect::from_min_size(pos2(r.left(), if self.bottom { r.bottom() - CARD.y - y } else { r.top() + y }), CARD);
        }
        let top = if self.bottom { self.size().y - 8.0 - CARD.y - y } else { 8.0 + y };
        Rect::from_min_size(pos2(12.0, top), CARD).shrink2(vec2(13.0 * deep, 0.0))
    }
}

/// The place of the card number `i`: its way from the edge and how deep it
/// lies (0: all of it seen).
/// `sheet`: they are one sheet, and nothing looks out from under another.
fn slot(i: usize, spread: bool, rows: usize, sheet: bool) -> (f32, f32) {
    let rows = if spread { rows } else { 1 };
    let row = i.min(rows - 1) as f32;
    let deep = (i + 1).saturating_sub(rows).min(3) as f32;
    if sheet {
        return (row * CARD.y, deep);
    }
    (row * (CARD.y + CARD_GAP) + deep.min(2.0) * PEEK, deep)
}

struct List {
    which: Which,
    at: Place,
    stuck: Option<Corners>,
    since: Instant,
    closing: Option<Instant>,
    /// Tapped open: stays till a tap elsewhere.
    sticky: bool,
    on_icon: bool,
    on_list: bool,
    /// Since when the mouse is on neither.
    left: Option<Instant>,
    /// What is unfolded, as in the panel.
    open: Option<String>,
    scroll: f32,
    /// As last drawn: the list, all its lines' height, the lines.
    rect: Rect,
    all: f32,
    hits: Vec<(Rect, String)>,
    /// The workspace drawn on it.
    map: Option<Rect>,
    hover: Option<Pos2>,
}

struct Press {
    id: i32,
    toast: bool,
    start: Pos2,
    at: Pos2,
    since: Instant,
    /// A card's note, or a line's key.
    note: Option<u32>,
    key: Option<String>,
    scroll0: f32,
    spent: bool,
}

/// A surface and what draws on it.
struct Surf {
    layer: LayerSurface,
    output: String,
    viewport: Option<wp_viewport::WpViewport>,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    win: Option<wayland_egl::WlEglSurface>,
    egl: Option<egl::Surface>,
    size: (u32, u32),
    scale: f64,
    ready: bool,
    pending: bool,
}

struct Brush {
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    pics: Textures,
}

struct Popup {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    arrow: crate::arrow::Arrow,
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    brushes: [Brush; 4],
    toasts: Vec<Toast>,
    look: Look,
    /// They lie in a stack, and it is spread out now.
    stack: bool,
    spread: bool,
    /// Where the mouse came onto them, and whether it moved there since: a
    /// pointer that just happened to lie there does not count.
    came: Option<Pos2>,
    hover: bool,
    /// How long they stay, s.
    time: f32,
    sliding: bool,
    list: Option<List>,
    /// 0: cards, 1: the list, 2: the hint; then the glass of each output
    /// that has some.
    surfs: Vec<Option<Surf>>,
    press: Option<Press>,
    dirty: bool,
    last: Instant,
    /// A card to show once the mouse has stayed on its item.
    waiting: Option<(Which, Place, Instant)>,
    hint: Option<Hint>,
    /// The windows of the workspace on the card out, and new ones came:
    /// nothing else on it changed.
    thumbs: Thumbs,
    fed: bool,
    wall: Option<Wall>,
}

/// The wallpaper of a monitor, small, for the workspaces drawn.
struct Wall {
    of: std::sync::Arc<crate::wall::Backdrop>,
    tex: egui::TextureHandle,
}

/// So wide at most.
const WALL: usize = 660;

fn small_wall(b: &crate::wall::Backdrop) -> egui::ColorImage {
    let k = b.w.div_ceil(WALL).max(1);
    let (w, h) = ((b.w / k).max(1), (b.h / k).max(1));
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 3];
            for yy in y * k..(y + 1) * k {
                for c in b.rgb[(yy * b.w + x * k) * 3..(yy * b.w + (x + 1) * k) * 3].chunks_exact(3) {
                    sum = [sum[0] + c[0] as u32, sum[1] + c[1] as u32, sum[2] + c[2] as u32];
                }
            }
            let [r, g, b] = sum.map(|c| (c / (k * k) as u32) as u8);
            px.push(Color32::from_rgb(r, g, b));
        }
    }
    egui::ColorImage::new([w, h], px)
}

fn run(rx: channel::Channel<Cmd>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Popup>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let brush = || Brush {
        painter: egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok(),
        ctx: crate::osk::fonted(),
        pics: Textures::default(),
    };
    let brushes = [brush(), brush(), brush(), brush()];
    let mut p = Popup {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        touch: None,
        pointer: None,
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        gl,
        brushes,
        toasts: Vec::new(),
        look: Look { output: String::new(), ui: 1.0, side: 0, bottom: false, rows: 1, stuck: None },
        stack: true,
        spread: false,
        came: None,
        hover: false,
        time: 5.0,
        sliding: false,
        list: None,
        surfs: vec![None, None, None],
        press: None,
        dirty: false,
        last: Instant::now(),
        waiting: None,
        hint: None,
        thumbs: Thumbs::default(),
        fed: false,
        wall: None,
    };
    let mut event_loop = EventLoop::<Popup>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, p: &mut Popup| {
            if let channel::Event::Msg(cmd) = ev {
                p.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut card_drawn = Instant::now();
    loop {
        let wait = if p.moving() {
            Some(Duration::from_millis(4))
        } else if p.thumbs.any() {
            Some(p.thumbs.wait().min(Duration::from_millis(50)))
        } else if p.hint.as_ref().is_some_and(|h| h.told.elapsed() < HINT_FADE || h.told.elapsed() > FLASH) {
            Some(Duration::from_millis(4))
        } else if !p.toasts.is_empty() || p.list.is_some() || p.waiting.is_some() || p.hint.is_some() {
            Some(Duration::from_millis(50))
        } else {
            None
        };
        event_loop.dispatch(wait, &mut p)?;
        // A card out is read anew each second (src/cards.rs keeps it that
        // long): the clock's minutes, the graphs, a charge.
        if p.list.as_ref().is_some_and(|l| matches!(l.which, Which::Card(_))) && card_drawn.elapsed() >= Duration::from_secs(1) {
            card_drawn = Instant::now();
            p.dirty = true;
        }
        // The power card's graphs go on only while it is out.
        crate::load::card(p.list.as_ref().is_some_and(|l| l.which == Which::Card(crate::cards::Card::Tdp) && l.closing.is_none()));
        if let Some((which, at, _)) = p.waiting.take_if(|w| w.2.elapsed() >= CARD_WAIT) {
            p.open(which, at, false, &qh);
        }
        if let Some(h) = &p.hint {
            p.dirty = true;
            if h.over() {
                p.hint = None;
                p.drop_surf(2);
            }
        }
        p.step();
        p.feed();
        p.render(&qh);
        let _ = conn.flush();
    }
}

/// Is this note to come up, with a full-screen program in front or not?
fn wanted(rule: &str, urgency: u8) -> bool {
    match rule {
        "none" => false,
        "important" => urgency >= 2,
        _ => true,
    }
}

/// The focused monitor, how cards look there, and whether something
/// full-screen that is not the launcher is in front.
fn screen(cfg: &Config) -> Option<(Look, bool)> {
    let get = |what: &str| -> Option<serde_json::Value> { serde_json::from_str(&crate::hypr::request_blocking(&format!("j/{what}")).ok()?).ok() };
    let all = get("monitors")?;
    let m = all.as_array()?.iter().find(|m| m["focused"] == true)?.clone();
    let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
    let (pos, part) = if crate::profile::current() == "pc" { (&cfg.notes_pc_pos, "notes_pc_size") } else { (&cfg.notes_game_pos, "notes_game_size") };
    let ui = crate::screen::ui(&m, cfg, part);
    let full = get("activewindow").is_some_and(|w| {
        w["fullscreen"].as_i64() == Some(2) && !crate::actions::is_launcher(w["class"].as_str().unwrap_or_default())
    });
    let scale = f("scale").max(0.1);
    let (w, h) = ((f("width") / scale) as f32, (f("height") / scale) as f32);
    let size = if m["transform"].as_i64().unwrap_or(0) % 2 == 1 { (h, w) } else { (w, h) };
    let mut look = Look::new(m["name"].as_str()?.to_owned(), pos, cfg.size_of(part), ui, size);
    if let Some(c) = crate::theme::get().notes {
        let around = Around::of(&look.output, vec2(size.0, size.1), look.ui);
        look.stuck = Some(Stuck::new(&around, look.side, look.bottom, look.rows, c, ui, size, scale as f32));
    }
    Some((look, full))
}

impl Popup {
    fn moving(&self) -> bool {
        self.sliding
            || self.toasts.iter().any(|t| {
                t.closing.is_some()
                    || t.since.elapsed().as_secs_f32() < SLIDE + 0.1
                    || t.bumped.is_some_and(|b| b.elapsed().as_secs_f32() < SLIDE + 0.1)
            })
            || self.list.as_ref().is_some_and(|l| l.closing.is_some() || l.since.elapsed().as_secs_f32() < SLIDE)
    }

    fn command(&mut self, c: Cmd, qh: &QueueHandle<Popup>) {
        self.dirty = true;
        match c {
            Cmd::Hover(h) => self.hovered(h),
            Cmd::Note(id) => self.note(id, qh),
            Cmd::Redraw => {}
            Cmd::Changed => {
                // Taken back by its program, or opened elsewhere.
                for t in &mut self.toasts {
                    if t.closing.is_none() && notes::get(t.note.id).is_none_or(|n| n.read) {
                        t.closing = Some(Instant::now());
                    }
                }
            }
            Cmd::Leave => {
                self.waiting = None;
                if let Some(l) = &mut self.list {
                    l.on_icon = false;
                }
            }
            Cmd::Hide => {
                self.waiting = None;
                if let Some(l) = self.list.as_mut().filter(|l| l.closing.is_none()) {
                    l.closing = Some(Instant::now());
                    self.dirty = true;
                }
            }
            Cmd::Glass => {
                let want = crate::glass::outputs();
                for i in (3..self.surfs.len()).rev() {
                    if self.surfs[i].as_ref().is_none_or(|s| !want.contains(&s.output)) {
                        self.drop_surf(i);
                        self.surfs.remove(i);
                    }
                }
                for o in want {
                    if !self.surfs[3..].iter().flatten().any(|s| s.output == o) {
                        let s = self.surface(&o, "pad-shell-glass", Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT, (0, 0), Some((0, 0)), qh);
                        self.surfs.push(s);
                    }
                }
                self.dirty = true;
            }
            Cmd::Hint { what, at } if self.hint.as_ref().is_some_and(|h| h.goes_on(&what, &at)) => {
                if let Some(h) = &mut self.hint {
                    h.from = h.level();
                    (h.what, h.told) = (what, Instant::now());
                }
            }
            Cmd::Hint { what, at } => {
                let from = if let Said::Level(_, v, _) = what { v } else { 0.0 };
                let cfg = crate::config::Config::load();
                let hint = match at {
                    Some(at) => Hint { what, since: Instant::now(), told: Instant::now(), from, output: at.output, ui: at.card, dock_ui: at.ui, mid: Some(at.x), bottom: at.bottom },
                    None => {
                        let Some((look, _)) = screen(&cfg) else { return };
                        let ui = crate::screen::named(&look.output).map_or(look.ui, |m| m.ui(&cfg, "card_zoom") * cfg.size_of("card_zoom"));
                        Hint { what, since: Instant::now(), told: Instant::now(), from, output: look.output, ui, dock_ui: look.ui, mid: None, bottom: true }
                    }
                };
                if self.surfs[2].as_ref().is_none_or(|s| s.output != hint.output) {
                    self.drop_surf(2);
                    self.surfs[2] = self.surface(&hint.output, "pad-shell-hint", Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT, (0, 0), Some((0, 0)), qh);
                }
                self.hint = Some(hint);
                self.dirty = true;
            }
            // The apps menu is out: the mouse passing by opens nothing, a
            // tap shuts the menu for the card.
            Cmd::Dock { tap: false, .. } if crate::start::open() => self.waiting = None,
            Cmd::Dock { which, at, tap } => {
                if tap {
                    crate::start::close();
                }
                self.waiting = None;
                if let Some(l) = self.list.as_mut().filter(|l| l.which == which && l.at.output == at.output && l.closing.is_none()) {
                    if tap && l.sticky {
                        l.closing = Some(Instant::now());
                    } else {
                        l.on_icon = !tap;
                        l.sticky |= tap;
                    }
                    self.region();
                    return;
                }
                // A card waits a moment, unless one is out already: then
                // the mouse goes from item to item.
                let shown = self.list.as_ref().is_some_and(|l| l.closing.is_none());
                if matches!(which, Which::Card(_)) && !tap && !shown {
                    self.waiting = Some((which, at, Instant::now()));
                    return;
                }
                self.open(which, at, tap, qh);
            }
        }
    }

    fn open(&mut self, which: Which, at: Place, tap: bool, qh: &QueueHandle<Popup>) {
        self.dirty = true;
        self.drop_surf(1);
        self.looked();
        if let Which::Card(c) = which {
            crate::cards::fresh(c);
        }
        if which == Which::Notes {
            // Their cards would be in the way, and say the same.
            self.toasts.iter_mut().filter(|t| t.closing.is_none()).for_each(|t| t.closing = Some(Instant::now()));
            notes::watch(true);
        }
        self.list = Some(List {
            which,
            stuck: crate::theme::get().lists,
            since: Instant::now(),
            closing: None,
            sticky: tap,
            on_icon: !tap,
            on_list: false,
            left: None,
            open: match which {
                Which::App(t) => tray::by_tag(t).map(|i| {
                    // The last one read is shown till this one is.
                    if i.menu_path.is_some() {
                        tray::act(tray::Do::Menu(i.svc.clone(), Vec::new()));
                    }
                    format!("t:{}", i.svc)
                }),
                _ => None,
            },
            scroll: 0.0,
            rect: Rect::NOTHING,
            all: 0.0,
            hits: Vec::new(),
            map: None,
            hover: None,
            at: at.clone(),
        });
        // All of the monitor but the dock: for a tap elsewhere.
        let stuck = self.list.as_ref().and_then(|l| l.stuck).map(|_| (0, 0));
        self.surfs[1] = self.surface(&at.output, "pad-shell-list", Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT, (0, 0), stuck, qh);
    }

    /// The list that was open till now: its notifications were seen.
    fn looked(&self) {
        if self.list.as_ref().is_some_and(|l| l.which == Which::Notes) {
            notes::watch(false);
            notes::seen();
        }
    }

    fn note(&mut self, id: u32, qh: &QueueHandle<Popup>) {
        let Some(note) = notes::get(id) else { return };
        let cfg = Config::load();
        let rule = |full| if full { &cfg.notes_full } else { &cfg.notes_toast };
        let quiet = |full: bool| note.urgency < 2 && crate::dnd::active(&cfg, full);
        let show = screen(&cfg).filter(|s| note.sample || (wanted(rule(s.1), note.urgency) && !notes::watched() && !quiet(s.1)));
        let Some((look, _)) = show else {
            notes::act(notes::Do::Shown(id));
            return;
        };
        let time = cfg.notes_time.clamp(1.0, 60.0) * if note.urgency >= 2 { 3.0 } else { 1.0 };
        let now = Instant::now();
        let until = now + Duration::from_secs_f32(time);
        self.time = time;
        self.stack = cfg.notes_stack;
        // Said anew: in the place it has.
        if let Some(t) = self.toasts.iter_mut().find(|t| t.note.id == id && t.closing.is_none()) {
            t.note = note;
            t.until = until;
            return;
        }
        if let Some(t) = self.toasts.iter_mut().find(|t| t.also.contains(&id) && t.closing.is_none()) {
            t.until = until;
            return;
        }
        if !note.quiet {
            crate::sfx::play(crate::sfx::Sound::Notice);
        }
        // Elsewhere now, or of another size.
        if self.surfs[0].is_none() || self.look != look {
            self.drop_surf(0);
            self.look = look;
            let size = self.look.size() * self.look.ui;
            let edge = if self.look.bottom { Anchor::BOTTOM } else { Anchor::TOP };
            let side = match self.look.side {
                -1 => Anchor::LEFT,
                1 => Anchor::RIGHT,
                _ => Anchor::empty(),
            };
            let output = self.look.output.clone();
            self.surfs[0] = match self.look.stuck.as_ref().map(|s| (s.at, s.size)) {
                Some((at, size)) => self.surface(&output, "pad-shell-note", Anchor::TOP | Anchor::LEFT, size, Some(at), qh),
                None => self.surface(&output, "pad-shell-note", edge | side, (size.x as u32, size.y as u32), None, qh),
            };
        }
        // A stack comes and goes as one.
        if self.stack {
            for t in self.toasts.iter_mut().filter(|t| t.closing.is_none()) {
                t.until = t.until.max(until);
            }
        }
        // The same program's card: this one in its place, on top.
        let same = (cfg.notes_by_app && !note.app.is_empty())
            .then(|| self.toasts.iter().position(|t| t.closing.is_none() && t.note.app == note.app))
            .flatten();
        if let Some(i) = same {
            let mut t = self.toasts.remove(i);
            let was = std::mem::replace(&mut t.note, note);
            t.also.push(was.id);
            t.until = until;
            t.bumped = Some(now);
            self.toasts.insert(0, t);
            self.dirty = true;
            return;
        }
        self.toasts.insert(0, Toast { note, also: Vec::new(), since: now, until, closing: None, y: None, deep: 0.0, bumped: None });
        let most = if self.stack { STACK } else { MOST.min(self.look.rows) };
        for t in self.toasts.iter_mut().filter(|t| t.closing.is_none()).skip(most) {
            t.closing = Some(now);
        }
    }

    /// `own`: it finds its way about the docks by itself, so far from the
    /// left and the top.
    fn surface(&mut self, output: &str, name: &str, anchor: Anchor, size: (u32, u32), own: Option<(i32, i32)>, qh: &QueueHandle<Popup>) -> Option<Surf> {
        let out = self.outputs.outputs().find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(output));
        // A monitor just plugged in, not told of here yet: the glass would
        // come up on another one. It is made when the monitor is (`new_output`).
        if out.is_none() && name == "pad-shell-glass" {
            return None;
        }
        let surface = self.compositor.create_surface(qh);
        // Nothing to touch till something is drawn.
        if let Ok(r) = Region::new(&self.compositor) {
            surface.set_input_region(Some(r.wl_region()));
        }
        // The glass is under the docks (and ordered under them on its level).
        let level = if name == "pad-shell-glass" { Layer::Top } else { Layer::Overlay };
        let layer = self.layer_shell.create_layer_surface(qh, surface.clone(), level, Some(name.to_owned()), out.as_ref());
        layer.set_anchor(anchor);
        layer.set_size(size.0, size.1);
        // Clear of the dock.
        layer.set_exclusive_zone(if own.is_some() { -1 } else { 0 });
        if let Some((x, y)) = own {
            layer.set_margin(y, 0, 0, x);
        }
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        let viewport = if frac.is_some() { self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ())) } else { None };
        layer.commit();
        Some(Surf { layer, output: output.to_owned(), viewport, frac, win: None, egl: None, size: (0, 0), scale: 1.0, ready: false, pending: false })
    }

    fn drop_surf(&mut self, i: usize) {
        if i == 1 {
            crate::peek::gone("pad-shell-list");
        }
        if let Some(who) = ["note", "list", "hint"].get(i) {
            crate::stick::leave(who);
            if let Some(s) = &self.surfs[i] {
                crate::glass::gone(who, &s.output);
            }
        }
        let Some(mut s) = self.surfs[i].take() else { return };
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
        if i < 2 && self.press.as_ref().is_some_and(|p| p.toast == (i == 0)) {
            self.press = None;
        }
    }

    /// Take touches where there is something, and only there.
    fn region(&self) {
        let set = |i: usize, rects: &[Rect], not: &[Rect], ui: f32| {
            let (Some(s), Ok(r)) = (&self.surfs[i], Region::new(&self.compositor)) else { return };
            let mut ops = Vec::new();
            for q in rects {
                let q = *q * ui;
                let q = [q.left() as i32, q.top() as i32, q.width().ceil() as i32, q.height().ceil() as i32];
                r.add(q[0], q[1], q[2], q[3]);
                ops.push((true, q));
            }
            for q in not {
                let q = [q.left().ceil() as i32, q.top().ceil() as i32, q.width() as i32, q.height() as i32];
                r.subtract(q[0], q[1], q[2], q[3]);
                ops.push((false, q));
            }
            s.layer.wl_surface().set_input_region(Some(r.wl_region()));
            crate::hover::region(if i == 0 { "pad-shell-note" } else { "pad-shell-list" }, &s.output, ops);
        };
        // All of them as one: no gaps for the mouse to fall into.
        let cards = self.toasts.iter().filter(|t| t.closing.is_none() && t.deep < 2.5);
        let cards = cards.map(|t| self.look.rect(t.y.unwrap_or(0.0), t.deep)).reduce(|a, b| a.union(b));
        set(0, cards.as_slice(), &[], self.look.ui);
        if let Some(l) = &self.list {
            let ui = list_ui(&l.at);
            let all = Rect::from_min_size(Pos2::ZERO, Vec2::splat(20000.0));
            // A little to spare towards the dock: no gap to fall into.
            let near = l.rect.expand(8.0);
            // Over the docks, where they are not to be in the way.
            let size = self.surfs[1].as_ref().map_or(Vec2::ZERO, |s| vec2(s.size.0 as f32, s.size.1 as f32));
            let docks = if l.stuck.is_some() { Around::of(&l.at.output, size, 1.0).taken(size) } else { Vec::new() };
            match (l.closing.is_some(), l.sticky) {
                (true, _) => set(1, &[], &[], ui),
                (false, true) => set(1, &[all], &docks, ui),
                (false, false) => set(1, &[near], &docks, ui),
            }
        }
    }

    fn step(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.05);
        self.last = now;
        if self.moving() {
            self.dirty = true;
        }
        // One held by a finger waits.
        let held = self.press.as_ref().is_some_and(|p| p.toast) || (self.hover && self.surfs[0].is_some());
        for t in &mut self.toasts {
            if t.closing.is_none() && now >= t.until && !held {
                t.closing = Some(now);
            }
        }
        let gone = |t: &Toast| t.closing.is_some_and(|c| c.elapsed().as_secs_f32() >= SLIDE);
        for t in self.toasts.iter().filter(|t| gone(t)) {
            notes::act(notes::Do::Shown(t.note.id));
            for &id in &t.also {
                notes::act(notes::Do::Shown(id));
            }
            self.dirty = true;
        }
        self.toasts.retain(|t| !gone(t));
        if self.toasts.is_empty() {
            if self.surfs[0].is_some() {
                self.drop_surf(0);
            }
            (self.spread, self.hover, self.came) = (false, false, None);
        }
        self.sliding = false;
        let (spread, rows, sheet) = (self.spread || !self.stack, self.look.rows, self.look.stuck.is_some());
        let k = 1.0 - (-dt * 16.0).exp();
        for (i, t) in self.toasts.iter_mut().filter(|t| t.closing.is_none()).enumerate() {
            let (to, deep) = slot(i, spread, rows, sheet);
            let y = t.y.get_or_insert(to);
            if (*y - to).abs() > 0.4 || (t.deep - deep).abs() > 0.02 {
                *y += (to - *y) * k;
                t.deep += (deep - t.deep) * k;
                self.sliding = true;
                self.dirty = true;
            } else {
                (*y, t.deep) = (to, deep);
            }
        }
        let Some(l) = &mut self.list else { return };
        if l.on_icon || l.on_list || l.sticky {
            l.left = None;
        } else if l.left.get_or_insert(now).elapsed() >= GRACE && l.closing.is_none() {
            l.closing = Some(now);
            self.dirty = true;
        }
        if l.closing.is_some_and(|c| c.elapsed().as_secs_f32() >= SLIDE * 0.7) {
            self.looked();
            self.list = None;
            self.drop_surf(1);
            return;
        }
        // A finger held on a line: what is behind it.
        if let Some(p) = &mut self.press
            && !p.spent
            && p.id != MOUSE
            && p.since.elapsed() >= LONG
            && let Some(k) = p.key.clone()
        {
            p.spent = true;
            self.second(&k);
        }
    }

    // -------------------------------------------------------- touching

    fn at(&self, surface: &wl_surface::WlSurface, p: (f64, f64)) -> Option<(usize, Pos2)> {
        let i = self.surfs.iter().position(|s| s.as_ref().is_some_and(|s| s.layer.wl_surface() == surface))?;
        let ui = if i == 0 { self.look.ui } else { list_ui(&self.list.as_ref()?.at) };
        Some((i, pos2(p.0 as f32 / ui, p.1 as f32 / ui)))
    }

    fn down(&mut self, i: usize, id: i32, at: Pos2) {
        if self.press.is_some() {
            return;
        }
        self.dirty = true;
        let mut p = Press { id, toast: i == 0, start: at, at, since: Instant::now(), note: None, key: None, scroll0: 0.0, spent: false };
        if i == 0 {
            p.note = self.card_at(at);
        } else if let Some(l) = &mut self.list {
            if !l.rect.contains(at) {
                l.closing = Some(Instant::now());
                return;
            }
            p.key = l.hits.iter().find(|h| h.0.contains(at)).map(|h| h.1.clone());
            p.scroll0 = l.scroll;
        }
        self.press = Some(p);
    }

    fn drag(&mut self, id: i32, at: Pos2) {
        let Some(p) = self.press.as_mut().filter(|p| p.id == id) else { return };
        p.at = at;
        p.spent |= at.distance(p.start) > TAP;
        self.dirty = true;
        if !p.toast
            && p.spent
            && let Some(l) = &mut self.list
        {
            l.scroll = (p.scroll0 - (at.y - p.start.y)).clamp(0.0, (l.all - l.rect.height()).max(0.0));
        }
    }

    fn up(&mut self, id: i32) {
        let Some(p) = self.press.take_if(|p| p.id == id) else { return };
        self.dirty = true;
        if let Some(n) = p.note {
            let d = p.at - p.start;
            let folded = self.folded();
            let away = if self.look.bottom { d.y } else { -d.y };
            if !p.spent && folded {
                self.spread = true;
                self.stay(1.0);
                return;
            }
            // Away with a stack means all of it; they wait in the panel.
            let swiped = p.spent && (away > 24.0 || d.x.abs() > 80.0);
            for t in self.toasts.iter_mut().filter(|t| t.closing.is_none()) {
                if (t.note.id == n && (!p.spent || swiped)) || (folded && swiped) {
                    t.closing = Some(Instant::now());
                }
            }
            if !p.spent {
                notes::act(notes::Do::Open(n));
            }
        } else if let (Some(k), false) = (p.key, p.spent) {
            self.first(&k);
        }
    }

    /// Do they lie one under another now?
    fn folded(&self) -> bool {
        self.stack && !self.spread && self.toasts.iter().filter(|t| t.closing.is_none()).count() > 1
    }

    /// They stay for this much of their time from now.
    fn stay(&mut self, part: f32) {
        let until = Instant::now() + Duration::from_secs_f32(self.time * part);
        for t in &mut self.toasts {
            t.until = t.until.max(until);
        }
        self.dirty = true;
    }

    fn card_at(&self, at: Pos2) -> Option<u32> {
        let all = self.toasts.iter().filter(|t| t.closing.is_none());
        all.map(|t| (t.note.id, self.look.rect(t.y.unwrap_or(0.0), t.deep))).find(|c| c.1.contains(at)).map(|c| c.0)
    }

    /// The mouse over the cards (`None`: gone).
    fn over(&mut self, at: Option<Pos2>) {
        match (at, self.came) {
            (None, _) => {
                if self.hover {
                    self.stay(0.5);
                    self.spread = false;
                }
                (self.hover, self.came) = (false, None);
            }
            (Some(at), None) => self.came = Some(at),
            (Some(at), Some(was)) if !self.hover && at.distance(was) > 2.0 => {
                (self.hover, self.spread) = (true, true);
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn lines(&self) -> Vec<Line> {
        self.list.as_ref().map(lines_of).unwrap_or_default()
    }

    /// A tap or a click on a line.
    fn first(&mut self, key: &str) {
        // The month on the clock's card.
        if let Some(by) = key.strip_prefix("m:").and_then(|b| b.parse().ok()) {
            crate::cards::turn(by);
            self.dirty = true;
            return;
        }
        if let Some(done) = crate::cards::go(key) {
            if let Some(l) = self.list.as_mut().filter(|_| done) {
                l.closing = Some(Instant::now());
            }
            self.dirty = true;
            return;
        }
        let Some(line) = self.lines().into_iter().find(|l| l.key == key && l.live()) else { return };
        let mut shut = true;
        match line.kind {
            Kind::Toggle(on) if key == "dnd" => {
                if let Err(e) = crate::config::set("dnd", toml_edit::value(!on)) {
                    log::warn!("do not disturb: {e:#}");
                }
                crate::bar::redraw();
                self.dirty = true;
                return;
            }
            Kind::Button { .. } => notes::act(notes::Do::Clear),
            Kind::Note { .. } => {
                if let Some((id, _)) = notes::parse(key) {
                    notes::act(notes::Do::Open(id));
                }
            }
            Kind::Item { menu, .. } => {
                let Some((svc, _)) = tray::parse(key) else { return };
                if menu && tray::list().iter().any(|i| i.svc == svc && i.only_menu) {
                    return self.second(key);
                }
                tray::act(tray::Do::Open(svc.to_owned()));
            }
            Kind::Act { more: Some(_), .. } => return self.second(key),
            Kind::Act { mark, .. } => {
                if let Some((id, act)) = notes::parse(key) {
                    shut = false;
                    notes::act(match act.filter(|a| !a.is_empty()) {
                        Some(a) => notes::Do::Act(id, a.to_owned()),
                        None => notes::Do::Drop(id),
                    });
                } else if let Some((svc, way)) = tray::parse(key).filter(|w| !w.1.is_empty()) {
                    shut = mark.is_none();
                    tray::act(tray::Do::Click(svc.to_owned(), way));
                }
            }
            _ => return,
        }
        if let Some(l) = self.list.as_mut().filter(|_| shut) {
            l.closing = Some(Instant::now());
        }
    }

    /// The right button, or a long press: unfold it or fold it back.
    fn second(&mut self, key: &str) {
        let open = match self.lines().into_iter().find(|l| l.key == key).map(|l| l.kind) {
            Some(Kind::Note { open, .. } | Kind::Item { menu: true, open, .. } | Kind::Act { more: Some(open), .. }) => open,
            _ => return,
        };
        if !open && let Some((svc, way)) = tray::parse(key) {
            tray::act(tray::Do::Menu(svc.to_owned(), way));
        }
        if let Some(l) = &mut self.list {
            l.open = if open { key.rsplit_once('|').map(|k| k.0.to_owned()) } else { Some(key.to_owned()) };
        }
        self.dirty = true;
    }

    // --------------------------------------------------------- drawing

    /// The pictures of the workspace's windows, while its card is out.
    fn feed(&mut self) {
        let map = match &self.list {
            Some(l) if matches!(l.which, Which::Card(crate::cards::Card::Desk(_))) => {
                lines_of(l).into_iter().find_map(|l| if let Kind::Desk(m) = l.kind { Some(m) } else { None })
            }
            _ => None,
        };
        let Some(m) = map else {
            if self.thumbs.any()
                && self.gl.bare()
                && let Some(p) = &mut self.brushes[1].painter
            {
                self.thumbs.clear(&self.gl, p);
            }
            return;
        };
        let Some(surf) = self.surfs[1].as_ref().filter(|s| s.ready).and_then(|s| s.egl) else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        let Some(p) = &mut self.brushes[1].painter else { return };
        let mode = Mode::of(&crate::config::Config::load().desk_thumbs);
        let ids: Vec<&str> = m.wins.iter().map(|w| w.id.as_str()).collect();
        self.thumbs.show(&self.gl, p, mode, &ids);
        self.fed |= self.thumbs.step(&self.gl, p);
        if let Some(b) = crate::wall::backdrop(&m.output)
            && self.wall.as_ref().is_none_or(|w| !std::sync::Arc::ptr_eq(&w.of, &b))
        {
            let tex = self.brushes[1].ctx.load_texture("desk", small_wall(&b), egui::TextureOptions::LINEAR);
            self.wall = Some(Wall { of: b, tex });
            self.dirty = true;
        }
    }

    fn list_frame(&mut self, only: bool, qh: &QueueHandle<Popup>) {
        let (Some(s), Some(l)) = (&mut self.surfs[1], &mut self.list) else { return };
        let ui = list_ui(&l.at);
        let size = vec2(s.size.0 as f32, s.size.1 as f32) / ui;
        let lines = lines_of(l);
        let output = l.at.output.clone();
        let changed = if only { thumbs::damage(l.map.into_iter(), s.scale as f32 * ui, (s.size.1 as f64 * s.scale).round() as u32) } else { None };
        let desk = Desk { thumbs: &self.thumbs, wall: self.wall.as_ref().map(|w| w.tex.id()) };
        let ((), backs) = crate::glass::record(|| {
            paint(&self.gl, &mut self.brushes[1], s, ui, qh, Some(("pad-shell-list", &output)), changed, |p, pics| list(p, pics, l, &lines, size, &desk))
        });
        crate::glass::put("list", &output, ui, backs);
    }

    fn render(&mut self, qh: &QueueHandle<Popup>) {
        // Only the windows' pictures: only they are drawn anew.
        if self.fed && !self.dirty {
            if self.surfs[1].as_ref().is_some_and(|s| s.ready && !s.pending) {
                self.fed = false;
                self.list_frame(true, qh);
            }
            return;
        }
        if !self.dirty || self.surfs.iter().flatten().any(|s| !s.ready || s.pending) {
            return;
        }
        (self.dirty, self.fed) = (false, false);
        if self.surfs[0].is_some() {
            let folded = self.folded();
            let (toasts, press, look) = (&self.toasts, &self.press, &self.look);
            let surf = self.surfs[0].as_mut().expect("there");
            let ((), backs) = crate::glass::record(|| paint(&self.gl, &mut self.brushes[0], surf, look.ui, qh, None, None, |p, pics| cards(p, pics, look, toasts, press, folded)));
            crate::glass::put("note", &surf.output, look.ui, backs);
        }
        self.list_frame(false, qh);
        if let (Some(s), Some(h)) = (&mut self.surfs[2], &self.hint) {
            let size = vec2(s.size.0 as f32, s.size.1 as f32) / h.ui;
            let ((), backs) = crate::glass::record(|| paint(&self.gl, &mut self.brushes[2], s, h.ui, qh, None, None, |p, _| hint(p, h, size)));
            crate::glass::put("hint", &s.output, h.ui, backs);
        }
        for s in self.surfs[3..].iter_mut().flatten() {
            let shapes = crate::glass::shapes(&s.output);
            paint(&self.gl, &mut self.brushes[3], s, 1.0, qh, None, None, |p, _| {
                for c in shapes {
                    p.with_clip_rect(c.clip_rect).add(c.shape);
                }
            });
        }
        // For the next frame, or at once if there is none to come.
        self.region();
        for s in self.surfs.iter().flatten() {
            s.layer.commit();
        }
    }

    fn resize(&mut self, i: usize) {
        let Some(s) = &self.surfs[i] else { return };
        let (w, h) = s.size;
        if w == 0 || h == 0 {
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

fn list_ui(at: &Place) -> f32 {
    at.card.max(0.1)
}

fn lines_of(l: &List) -> Vec<Line> {
    let mut all = match l.which {
        Which::Tray => tray::page(l.open.as_deref()),
        Which::Notes => notes::page(l.open.as_deref()),
        Which::App(t) => tray::page_one(t, l.open.as_deref()),
        Which::Card(c) => crate::cards::lines(c),
    };
    // The panel's own.
    all.retain(|l| !matches!(l.kind, Kind::Link { .. }));
    all
}

#[allow(clippy::too_many_arguments)]
fn paint(
    gl: &Gl,
    b: &mut Brush,
    s: &mut Surf,
    ui: f32,
    qh: &QueueHandle<Popup>,
    peek: Option<(&'static str, &str)>,
    // No more than this changed (`Gl::swap`).
    only: Option<[i32; 4]>,
    f: impl FnOnce(&Painter, &mut Textures),
) {
    let Some(surf) = s.egl else { return };
    if gl.egl.make_current(gl.display, Some(surf), Some(surf), Some(gl.context)).is_err() {
        return;
    }
    let (w, h) = s.size;
    let ppp = s.scale as f32 * ui;
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32 / ui, h as f32 / ui))),
        max_texture_side: b.painter.as_ref().map(|p| p.max_texture_side()),
        ..Default::default()
    };
    raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
    b.pics.turn();
    let (pics, mut f) = (&mut b.pics, Some(f));
    let mut out = b.ctx.run_ui(raw, |ui| {
        if let Some(f) = f.take() {
            f(ui.painter(), pics);
        }
    });
    crate::theme::reshape(&mut out.shapes);
    crate::emoji::dress(&b.ctx, &mut out);
    let mut prims = b.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
    crate::theme::recolor(&mut prims);
    let px = [(w as f64 * s.scale).round() as u32, (h as f64 * s.scale).round() as u32];
    if let Some(p) = &mut b.painter {
        egui_glow::painter::clear(&gl.gl, px, [0.0; 4]);
        p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
    }
    if let Some((ns, output)) = peek {
        crate::peek::publish(ns, output, &gl.gl, px, s.scale as f32);
    }
    let wl = s.layer.wl_surface().clone();
    wl.frame(qh, wl.clone());
    s.pending = true;
    gl.swap(surf, only);
}

fn cut(p: &Painter, text: &str, size: f32, c: Color32, width: f32, rows: usize) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(FontId::proportional(size), c));
    job.wrap = egui::text::TextWrapping { max_width: width.max(10.0), max_rows: rows, break_anywhere: rows == 1, overflow_character: Some('…') };
    p.layout_job(job)
}

/// A program's picture, or the first letter of what it says.
fn picture(p: &Painter, pics: &mut Textures, pic: Option<&Pic>, c: Pos2, s: f32, name: &str) {
    match pic {
        Some(x) => pics.paint(p, x, Rect::from_center_size(c, vec2(s, s))),
        None => {
            p.circle_filled(c, s * 0.5, Color32::from_rgb(62, 70, 94));
            let l: String = name.chars().find(|c| c.is_alphanumeric()).map_or("•".into(), |c| c.to_uppercase().collect());
            p.text(c, Align2::CENTER_CENTER, l, FontId::proportional(s * 0.5), FG);
        }
    }
}

fn cards(p: &Painter, pics: &mut Textures, look: &Look, toasts: &[Toast], press: &Option<Press>, folded: bool) {
    // How many lie under another, and the one they lie under.
    let live = || toasts.iter().filter(|t| t.closing.is_none());
    let under = live().filter(|t| t.deep > 0.5).count();
    let top = live().filter(|t| t.deep <= 0.5).last().map(|t| t.note.id);
    let shown = |t: &Toast| match t.closing {
        Some(c) => 1.0 - ease(c.elapsed().as_secs_f32() / SLIDE),
        None => ease(t.since.elapsed().as_secs_f32() / SLIDE),
    };
    // One sheet, as high as they need now: it comes out of its edge, and they
    // with it.
    let sheet = look.stuck.as_ref().map(|s| {
        let seat = &s.seat;
        seat.sit("note", &look.output);
        let most = |k: &dyn Fn(&Toast) -> f32| toasts.iter().map(|t| (t.y.unwrap_or(0.0) + CARD.y) * k(t)).fold(0.0, f32::max);
        let (h, faint) = if seat.on { (most(&shown), 1.0) } else { (most(&|_| 1.0), toasts.iter().map(shown).fold(0.0, f32::max)) };
        let r = seat.grown(h.min(seat.rect.height()));
        let mut p = p.clone();
        p.multiply_opacity(faint);
        seat.paint(&p, r, crate::theme::get().dock());
        let by = (h - CARD.y).min(0.0);
        (r, vec2(0.0, if look.bottom { -by } else { by }))
    });
    // The new one comes from under the edge, over the older ones.
    for t in toasts.iter().rev() {
        let k = shown(t);
        let mut p = sheet.map_or_else(|| p.clone(), |s| p.with_clip_rect(s.0));
        p.multiply_opacity(k);
        // All but gone at the depth where they are no longer told apart.
        p.multiply_opacity((3.0 - t.deep).clamp(0.0, 1.0));
        let drag = press.as_ref().filter(|x| x.note.is_some_and(|n| folded || n == t.note.id) && x.spent).map_or(Vec2::ZERO, |x| {
            let d = x.at - x.start;
            vec2(d.x, if look.bottom { d.y.max(0.0) } else { d.y.min(0.0) })
        });
        // In from the nearest edge.
        let from = match look.side {
            0 => vec2(0.0, if look.bottom { 40.0 } else { -40.0 }),
            s => vec2(60.0 * s as f32, 0.0),
        };
        let from = sheet.map_or(from * (1.0 - k), |s| s.1);
        let r = look.rect(t.y.unwrap_or(0.0), t.deep).translate(drag + from);
        let urgent = t.note.urgency >= 2;
        if sheet.is_some() {
            let y = t.y.unwrap_or(0.0);
            if y > 1.0 && t.deep < 1.0 {
                // Between it and the one before.
                let y = if look.bottom { r.bottom() } else { r.top() };
                p.hline(r.left() + 16.0..=r.right() - 16.0, y, Stroke::new(1.0, Color32::from_white_alpha((26.0 * (1.0 - t.deep)) as u8)));
            }
            if urgent && t.deep < 1.0 {
                p.rect_filled(Rect::from_center_size(pos2(r.left() + 7.0, r.center().y), vec2(3.0, 36.0)), 1.5, BAD);
            }
        }
        // Whole under the one above, so that nothing shows through it.
        else {
            p.rect_filled(r, 16.0, if t.deep > 0.0 { crate::theme::get().back(28, 31, 42, 255) } else { back() });
            p.rect_stroke(r, 16.0, if urgent { Stroke::new(1.5, BAD) } else { Stroke::new(1.0, Color32::from_white_alpha(30)) }, StrokeKind::Inside);
        }
        if t.deep >= 1.0 {
            continue;
        }
        p.multiply_opacity(1.0 - t.deep);
        picture(&p, pics, t.note.pic.as_ref(), pos2(r.left() + 36.0, r.center().y), 40.0, &t.note.title);
        let x = r.left() + 68.0;
        let w = r.right() - 16.0 - x;
        // How many of the program's this card holds.
        let app = match t.also.len() {
            0 => t.note.app.clone(),
            n => format!("{} · {}", t.note.app, n + 1),
        };
        let app = cut(&p, &app, 11.0, BLUE, 130.0, 1);
        // The new one's text comes up in place.
        if let Some(b) = t.bumped {
            let k = ease(b.elapsed().as_secs_f32() / SLIDE);
            p.multiply_opacity(0.35 + 0.65 * k);
        }
        let body = t.note.body.replace('\n', " ");
        let more = (under > 0 && top == Some(t.note.id)).then(|| cut(&p, &format!("+{under}"), 11.0, Color32::WHITE, 40.0, 1));
        let more_w = more.as_ref().map_or(0.0, |m| m.size().x + 18.0);
        let title = cut(&p, &t.note.title, 14.5, FG, w - app.size().x - more_w - 10.0, 1);
        let body = (!body.is_empty()).then(|| cut(&p, &body, 12.5, DIM, w, 2));
        let h = title.size().y + body.as_ref().map_or(0.0, |b| b.size().y + 2.0);
        let y = r.center().y - h / 2.0;
        let mid = y + title.size().y / 2.0;
        if let Some(m) = more {
            let b = Rect::from_min_max(pos2(r.right() - 16.0 - more_w + 6.0, mid - 9.0), pos2(r.right() - 16.0, mid + 9.0));
            p.rect_filled(b, 9.0, ACCENT);
            p.galley(b.center() - m.size() / 2.0, m, FG);
        }
        p.galley(pos2(r.right() - 16.0 - more_w - app.size().x, mid - app.size().y / 2.0), app, DIM);
        let th = title.size().y;
        p.galley(pos2(x, y), title, FG);
        if let Some(b) = body {
            p.galley(pos2(x, y + th + 2.0), b, DIM);
        }
    }
}

/// A workspace small: its wallpaper, its windows in their places.
#[allow(clippy::too_many_arguments)]
fn desk_map(p: &Painter, pics: &mut Textures, r: Rect, m: &crate::cards::Map, desk: &Desk, hover: Option<Pos2>, hits: &mut Vec<(Rect, String)>, view: Rect) {
    match desk.wall {
        Some(id) => thumbs::paint(p, r, 8.0, id),
        None => _ = p.rect_filled(r, 8.0, BOX),
    }
    let inside = p.with_clip_rect(p.clip_rect().intersect(r));
    let place = |w: &crate::cards::Spot| {
        let [x, y, wide, high] = w.at;
        Rect::from_min_size(r.min + vec2(x, y) * r.size(), vec2(wide, high) * r.size())
    };
    let over = hover.and_then(|h| m.wins.iter().rposition(|w| place(w).intersect(r).contains(h)));
    for (i, w) in m.wins.iter().enumerate() {
        let at = place(w);
        // All over the monitor: the corners are the picture's.
        let round = if at.width() > r.width() * 0.995 && at.height() > r.height() * 0.995 { 8.0 } else { 3.0 };
        match desk.thumbs.picture(&w.id) {
            Some((id, _)) => thumbs::paint(&inside, at, round, id),
            None => {
                inside.rect_filled(at, round, Color32::from_rgba_unmultiplied(38, 42, 54, 220));
                if let Some(pic) = w.pic.as_ref().filter(|_| desk.thumbs.hopeless(&w.id)) {
                    let s = (at.width().min(at.height()) * 0.4).min(32.0);
                    pics.paint(&inside, pic, Rect::from_center_size(at.center(), vec2(s, s)));
                }
            }
        }
        let on = over == Some(i);
        let c = if on { BLUE } else { Color32::from_white_alpha(28) };
        inside.rect_stroke(at.intersect(r), round, Stroke::new(if on { 2.0 } else { 1.0 }, c), StrokeKind::Inside);
    }
    p.rect_stroke(r, 8.0, Stroke::new(1.0, Color32::from_white_alpha(28)), StrokeKind::Inside);
    // The topmost first.
    hits.extend(m.wins.iter().rev().map(|w| (place(w).intersect(r).intersect(view), format!("w:{}", w.address))));
    hits.push((r.intersect(view), format!("d:{}", m.ws)));
}

fn chevron(p: &Painter, c: Pos2, open: bool) {
    let k = if open { -1.0 } else { 1.0 };
    p.add(egui::Shape::line(vec![c + vec2(-4.5, -2.2 * k), c + vec2(0.0, 2.2 * k), c + vec2(4.5, -2.2 * k)], Stroke::new(1.6, DIM)));
}

/// The list under (or over) the dock.
/// What a workspace is drawn with.
struct Desk<'a> {
    thumbs: &'a Thumbs,
    wall: Option<egui::TextureId>,
}

/// How high it is, points: as its monitor is, one on its side no higher than
/// this.
fn desk_high(m: &crate::cards::Map, inner: f32) -> f32 {
    ((inner - 16.0) / m.wide).min(260.0)
}

fn list(p: &Painter, pics: &mut Textures, l: &mut List, lines: &[Line], size: Vec2, desk: &Desk) {
    let k = match l.closing {
        Some(c) => 1.0 - ease(c.elapsed().as_secs_f32() / (SLIDE * 0.7)),
        None => ease(l.since.elapsed().as_secs_f32() / SLIDE),
    };
    const PAD: f32 = 6.0;
    let inner = LIST_W - PAD * 2.0;
    let wide = LIST_W + if lines.iter().any(|l| matches!(l.kind, Kind::Weather(_))) { WEATHER_W } else { 0.0 };
    // Laid out first: how tall it is says where it goes.
    let mut rows = Vec::new();
    let mut all = 0.0;
    for line in lines {
        let (title, body) = match &line.kind {
            Kind::Header => (cut(p, &line.label, 11.5, BLUE, inner - 20.0, 1), None),
            Kind::Text => (cut(p, &line.label, 13.0, DIM, inner - 20.0, 5), None),
            Kind::Note { open, .. } => (
                cut(p, &line.label, 13.5, FG, inner - 106.0, if *open { 3 } else { 1 }),
                (!line.hint.is_empty()).then(|| cut(p, &line.hint, 12.0, DIM, inner - 60.0, if *open { 12 } else { 2 })),
            ),
            Kind::Item { .. } => {
                (cut(p, &line.label, 13.5, FG, inner - 80.0, 1), (!line.hint.is_empty()).then(|| cut(p, &line.hint, 11.5, DIM, inner - 80.0, 1)))
            }
            Kind::Button { text, .. } => (cut(p, text, 12.5, FG, inner, 1), None),
            _ => (cut(p, &line.label, 13.0, if line.off { DIM.gamma_multiply(0.6) } else { FG }, inner - 60.0, 1), None),
        };
        let words = title.size().y + body.as_ref().map_or(0.0, |b| b.size().y + 1.0);
        let h = match line.kind {
            Kind::Header => words + 10.0,
            Kind::Rule => 9.0,
            Kind::Note { .. } | Kind::Item { .. } => (words + 14.0).max(44.0),
            Kind::Text => words + 18.0,
            Kind::Graph { .. } => 66.0,
            Kind::Month(ref m) => MONTH_TOP + ((m.skip + m.days).div_ceil(7)) as f32 * MONTH_ROW + 8.0,
            Kind::Weather(_) => crate::weather::high(1.0),
            Kind::Desk(ref m) => desk_high(m, inner) + 12.0,
            _ => 32.0,
        };
        // Beside the one above, not under it.
        if let Kind::Weather(_) = line.kind {
            let above = rows.last().map_or(0.0, |r: &(_, _, _, _, f32, f32)| r.5);
            rows.push((line, title, body, words, all - above, h));
            all += (h - above).max(0.0);
            continue;
        }
        rows.push((line, title, body, words, all, h));
        all += h;
    }
    let h = (all + PAD * 2.0).min(size.y - 16.0);
    let mid = l.at.x / list_ui(&l.at);
    let x = (mid - wide / 2.0).clamp(8.0, (size.x - wide - 8.0).max(8.0));
    let y = if l.at.bottom { size.y - h - 6.0 } else { 6.0 };
    let seat = l.stuck.map(|c| {
        let t = crate::theme::get();
        let z = list_ui(&l.at);
        Around::of(&l.at.output, size * z, z).seat(vec2(wide, h), At::Mid(mid), l.at.bottom, c, t.edge_round * l.at.ui / z, t.margin.max(8.0))
    });
    let r = seat.map_or(Rect::from_min_size(pos2(x, y), vec2(wide, h)), |s| s.rect);
    let h = r.height();
    l.rect = r;
    l.all = all + PAD * 2.0;
    l.scroll = l.scroll.clamp(0.0, (l.all - h).max(0.0));
    l.hits.clear();
    l.map = None;
    let mut p = p.clone();
    let slid = r.translate(vec2(0.0, (1.0 - k) * if l.at.bottom { 12.0 } else { -12.0 }));
    let (r, seen) = match &seat {
        // Out of the edge it sticks to.
        Some(s) if s.on => {
            let out = s.grown(h * k);
            s.paint(&p, out, crate::theme::get().dock());
            (s.slid(k), out)
        }
        Some(s) => {
            p.multiply_opacity(k);
            s.paint(&p, slid, crate::theme::get().dock());
            (slid, slid)
        }
        None => {
            p.multiply_opacity(k);
            p.rect_filled(slid, 14.0, back());
            p.rect_stroke(slid, 14.0, Stroke::new(1.0, Color32::from_white_alpha(30)), StrokeKind::Inside);
            (slid, slid)
        }
    };
    if let Some(s) = &seat {
        s.sit("list", &l.at.output);
    }
    let view = r.shrink(PAD - 2.0).intersect(seen);
    let p = p.with_clip_rect(view);
    for (line, title, body, words, y, h) in rows {
        let q = Rect::from_min_size(pos2(r.left() + PAD, r.top() + PAD + y - l.scroll), vec2(inner, h));
        if !q.intersects(view) {
            continue;
        }
        if let Kind::Weather(v) = &line.kind {
            let q = Rect::from_min_size(pos2(r.left() + LIST_W, q.top()), vec2(WEATHER_W - PAD, h));
            p.vline(q.left() - PAD / 2.0, q.top() + 10.0..=q.top() + h - 10.0, Stroke::new(1.0, Color32::from_white_alpha(22)));
            let hits = crate::weather::draw(&p, q, v, 1.0, ACCENT, l.hover.filter(|h| view.contains(*h)));
            l.hits.extend(hits.into_iter().map(|(r, what)| (r.intersect(view), format!("wx:{what}"))));
            continue;
        }
        if let Kind::Desk(m) = &line.kind {
            let high = desk_high(m, inner);
            let r = Rect::from_center_size(pos2(q.center().x, q.top() + 4.0 + high / 2.0), vec2(high * m.wide, high));
            let lit = l.hover.filter(|h| view.contains(*h));
            desk_map(&p, pics, r, m, desk, lit, &mut l.hits, view);
            l.map = Some(r);
            continue;
        }
        let lit = line.live() && l.hover.is_some_and(|h| q.contains(h) && view.contains(h));
        let mid = q.center().y;
        let indent = if let Kind::Act { depth, .. } = line.kind { 18.0 * depth.min(5) as f32 } else { 0.0 };
        let cell = Rect::from_min_max(q.min + vec2(indent, 1.0), q.max - vec2(0.0, 1.0));
        if lit {
            p.rect_filled(cell, 9.0, BOX);
        }
        if line.live() {
            l.hits.push((q.intersect(view), line.key.clone()));
        }
        let right = q.right() - 12.0;
        let ty = mid - words / 2.0;
        let title_w = title.size().x;
        let text = |x: f32| {
            let th = title.size().y;
            p.galley(pos2(x, ty), title, FG);
            if let Some(b) = body {
                p.galley(pos2(x, ty + th + 1.0), b, DIM);
            }
        };
        match &line.kind {
            Kind::Header => text(q.left() + 10.0),
            Kind::Rule => {
                p.hline(q.left() + 30.0..=right, mid, Stroke::new(1.0, Color32::from_white_alpha(26)));
            }
            Kind::Note { pic, when, fresh, urgent, more, open } => {
                let c = pos2(q.left() + 26.0, mid.min(q.top() + 30.0));
                picture(&p, pics, pic.as_ref(), c, 28.0, &line.label);
                if *fresh || *urgent {
                    p.circle_filled(c + vec2(13.0, -13.0), 4.5, if *urgent { BAD } else { ACCENT });
                }
                text(q.left() + 50.0);
                p.text(pos2(right, ty + 8.0), Align2::RIGHT_CENTER, when, FontId::proportional(11.0), DIM);
                if *more > 0 {
                    chevron(&p, pos2(right - 5.0, q.bottom() - 11.0), *open);
                }
            }
            Kind::Item { pic, alert, menu, open } => {
                let c = pos2(q.left() + 26.0, mid);
                picture(&p, pics, pic.as_ref(), c, 24.0, &line.label);
                if *alert {
                    p.circle_filled(c + vec2(11.0, -11.0), 4.5, BAD);
                }
                text(q.left() + 50.0);
                if *menu {
                    chevron(&p, pos2(right - 5.0, mid), *open);
                    // Its own place to click: the menu without the right
                    // button.
                    l.hits.insert(0, (Rect::from_min_max(pos2(right - 24.0, q.top()), q.max).intersect(view), format!("+{}", line.key)));
                }
            }
            Kind::Act { mark, more, .. } => {
                let x = cell.left() + 12.0;
                if let Some(on) = mark {
                    let c = pos2(x + 6.0, mid);
                    if *on {
                        p.add(egui::Shape::line(vec![c + vec2(-4.5, 0.0), c + vec2(-1.5, 3.5), c + vec2(4.5, -3.5)], Stroke::new(1.8, BLUE)));
                    } else {
                        p.circle_stroke(c, 4.0, Stroke::new(1.2, DIM.gamma_multiply(0.7)));
                    }
                }
                text(if mark.is_some() { x + 20.0 } else { x });
                if let Some(open) = more {
                    chevron(&p, pos2(right - 5.0, mid), *open);
                }
            }
            Kind::Button { .. } => {
                text(right - title_w)
            }
            Kind::Graph { value, points } => {
                // As the control panel draws it, smaller.
                p.text(pos2(q.left() + 10.0, q.top() + 14.0), Align2::LEFT_CENTER, &line.label, FontId::proportional(13.0), FG);
                p.text(pos2(right, q.top() + 14.0), Align2::RIGHT_CENTER, value, FontId::proportional(12.0), DIM);
                let g = Rect::from_min_max(pos2(q.left() + 10.0, q.top() + 26.0), pos2(right, q.bottom() - 6.0));
                p.hline(g.left()..=g.right(), g.bottom(), Stroke::new(1.0, Color32::from_white_alpha(18)));
                let step = g.width() / (crate::load::KEPT - 1) as f32;
                let n = points.len();
                let path: Vec<Pos2> = points.iter().enumerate().map(|(i, v)| pos2(g.right() - (n - 1 - i) as f32 * step, g.bottom() - g.height() * v)).collect();
                let mut m = egui::Mesh::default();
                for (i, at) in path.iter().enumerate() {
                    m.colored_vertex(*at, ACCENT.gamma_multiply(0.3));
                    m.colored_vertex(pos2(at.x, g.bottom()), ACCENT.gamma_multiply(0.04));
                    if i > 0 {
                        let b = i as u32 * 2;
                        m.add_triangle(b - 2, b - 1, b);
                        m.add_triangle(b - 1, b, b + 1);
                    }
                }
                p.add(m);
                match path[..] {
                    [] => {}
                    [at] => _ = p.circle_filled(at, 2.0, ACCENT),
                    _ => _ = p.add(egui::Shape::line(path, Stroke::new(1.8, ACCENT))),
                }
            }
            Kind::Toggle(on) => {
                text(q.left() + 10.0);
                let r = Rect::from_center_size(pos2(right - 18.0, mid), vec2(34.0, 20.0));
                p.rect_filled(r, 10.0, if *on { ACCENT } else { Color32::from_white_alpha(40) });
                p.circle_filled(pos2(if *on { r.right() - 10.0 } else { r.left() + 10.0 }, mid), 7.0, Color32::WHITE);
            }
            Kind::Info(v) => {
                text(q.left() + 10.0);
                let room = (inner - title_w - 34.0).max(40.0);
                let g = cut(&p, v, 12.5, DIM, room, 1);
                p.galley(pos2(right - g.size().x, mid - g.size().y / 2.0), g, DIM);
            }
            Kind::Month(m) => {
                let w = q.width();
                let at = |x: f32, y: f32| pos2(q.left() + x, q.top() + y);
                p.text(at(12.0, 8.0), Align2::LEFT_TOP, &m.clock, FontId::proportional(30.0), FG);
                p.text(at(13.0, 46.0), Align2::LEFT_TOP, &m.date, FontId::proportional(12.5), DIM);
                let mid = q.top() + 84.0;
                p.text(pos2(q.center().x, mid), Align2::CENTER_CENTER, &m.title, FontId::proportional(14.0), FG);
                for (x, s) in [(q.left() + 24.0, -1i32), (q.right() - 24.0, 1)] {
                    let c = pos2(x, mid);
                    let k = s as f32;
                    let r = Rect::from_center_size(c, vec2(36.0, 28.0));
                    if l.hover.is_some_and(|h| r.contains(h)) {
                        p.rect_filled(r, 8.0, BOX);
                    }
                    p.add(egui::Shape::line(vec![c + vec2(-3.0 * k, -6.0), c + vec2(3.0 * k, 0.0), c + vec2(-3.0 * k, 6.0)], Stroke::new(2.0, FG)));
                    l.hits.push((r.intersect(view), format!("m:{s}")));
                }
                if m.today.is_none() {
                    // Back to this month.
                    l.hits.push((Rect::from_center_size(pos2(q.center().x, mid), vec2(w - 100.0, 26.0)).intersect(view), "m:0".into()));
                }
                let one = (w - 16.0) / 7.0;
                let cell = |i: u32, y: f32| pos2(q.left() + 8.0 + (i as f32 + 0.5) * one, y);
                let top = q.top() + MONTH_TOP - MONTH_ROW / 2.0 - 16.0;
                for (i, n) in ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"].iter().enumerate() {
                    p.text(cell(i as u32, top), Align2::CENTER_CENTER, n, FontId::proportional(11.0), DIM);
                }
                for day in 1..=m.days {
                    let i = m.skip + day - 1;
                    let c = cell(i % 7, q.top() + MONTH_TOP + (i / 7) as f32 * MONTH_ROW);
                    let now = m.today == Some(day);
                    if now {
                        p.circle_filled(c, 12.5, ACCENT);
                    }
                    let col = if now { Color32::WHITE } else if i % 7 > 4 { Color32::from_rgb(240, 160, 150) } else { FG };
                    p.text(c, Align2::CENTER_CENTER, day.to_string(), FontId::proportional(13.0), col);
                }
            }
            _ => text(q.left() + 10.0),
        }
    }
    let most = l.all - h;
    if most > 0.5 {
        let bar = (h * h / l.all).max(20.0);
        let y = r.top() + 4.0 + (h - 8.0 - bar) * (l.scroll / most);
        p.rect_filled(Rect::from_min_size(pos2(r.right() - 5.0, y), vec2(2.5, bar)), 1.2, Color32::from_white_alpha(60));
    }
}

// ------------------------------------------------------------ Wayland

impl CompositorHandler for Popup {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        let i = self.surfs.iter().position(|s| s.as_ref().is_some_and(|s| s.layer.wl_surface() == surface && s.viewport.is_none()));
        if let Some(i) = i {
            if let Some(s) = &mut self.surfs[i] {
                s.scale = factor as f64;
            }
            surface.set_buffer_scale(factor);
            self.resize(i);
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(s) = self.surfs.iter_mut().flatten().find(|s| s.layer.wl_surface() == surface) {
            s.pending = false;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Popup {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.command(Cmd::Glass, qh);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Popup {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        match self.surfs.iter().position(|s| s.as_ref().is_some_and(|s| s.layer == *layer)) {
            Some(0) => {
                self.toasts.clear();
                self.drop_surf(0);
            }
            Some(i) if i >= 3 => self.drop_surf(i),
            Some(i) => {
                self.looked();
                self.list = None;
                self.drop_surf(i);
            }
            None => {}
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(i) = self.surfs.iter().position(|s| s.as_ref().is_some_and(|s| s.layer == *layer)) else { return };
        let Some(s) = &mut self.surfs[i] else { return };
        s.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if s.win.is_none() {
            let pw = (s.size.0 as f64 * s.scale).round() as i32;
            let ph = (s.size.1 as f64 * s.scale).round() as i32;
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), pw, ph) else { return };
            let surf = unsafe {
                self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None)
            };
            let Ok(surf) = surf else { return };
            s.win = Some(win);
            // Mapped over the fingers: they go back on top.
            crate::pad::raise_fingers();
            s.egl = Some(surf);
            let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
            let _ = self.gl.egl.swap_interval(self.gl.display, 0);
            // It comes in from now, not from when it was asked for.
            match i {
                0 => self.toasts.iter_mut().for_each(|t| t.since = Instant::now()),
                _ => self.list.iter_mut().for_each(|l| l.since = Instant::now()),
            }
        }
        s.ready = true;
        self.resize(i);
    }
}

impl TouchHandler for Popup {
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
        if let Some((i, at)) = self.at(&surface, p) {
            // A finger has no way to leave: it closes by a tap elsewhere.
            if let Some(l) = self.list.as_mut().filter(|_| i == 1) {
                l.sticky = true;
                l.hover = None;
            }
            Popup::down(self, i, id, at);
            self.region();
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        self.tapped(id);
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        let Some(toast) = self.press.as_ref().filter(|p| p.id == id).map(|p| p.toast) else { return };
        let ui = if toast { self.look.ui } else { self.list.as_ref().map_or(1.0, |l| list_ui(&l.at)) };
        self.drag(id, pos2(p.0 as f32 / ui, p.1 as f32 / ui));
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.press = None;
    }
}

impl Popup {
    /// Let go; on a chevron it unfolds.
    fn tapped(&mut self, id: i32) {
        if let Some(p) = self.press.as_ref().filter(|p| p.id == id && !p.spent)
            && let Some(k) = p.key.as_deref().and_then(|k| k.strip_prefix('+')).map(str::to_owned)
        {
            self.press = None;
            self.second(&k);
            return;
        }
        self.up(id);
    }
}

impl PointerHandler for Popup {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        self.pointed(events);
    }
}

impl Popup {
    /// The virtual finger's hover (src/hover.rs), as the mouse's motion.
    fn hovered(&mut self, h: crate::hover::Hover) {
        if let Some(surface) = self.surfs[if h.at.namespace == "pad-shell-note" { 0 } else { 1 }].as_ref().map(|s| s.layer.wl_surface().clone()) {
            self.pointed(&[h.event(&surface)]);
        }
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        const LEFT: u32 = 0x110;
        const RIGHT: u32 = 0x111;
        for e in events {
            let Some((i, at)) = self.at(&e.surface, e.position) else { continue };
            if i == 1
                && let Some(l) = &mut self.list
            {
                let inside = !matches!(e.kind, PointerEventKind::Leave { .. });
                l.on_list = inside && l.rect.expand(8.0).contains(at);
                l.hover = inside.then_some(at);
                self.dirty = true;
            }
            if i == 0 {
                self.over((!matches!(e.kind, PointerEventKind::Leave { .. })).then_some(at));
            }
            match e.kind {
                PointerEventKind::Press { button: LEFT, .. } => Popup::down(self, i, MOUSE, at),
                PointerEventKind::Motion { .. } => self.drag(MOUSE, at),
                PointerEventKind::Release { button: LEFT, .. } => self.tapped(MOUSE),
                PointerEventKind::Press { button: RIGHT, .. } if i == 0 => {
                    let n = self.card_at(at);
                    let t = self.toasts.iter_mut().find(|t| Some(t.note.id) == n);
                    if let Some(t) = t {
                        t.closing = Some(Instant::now());
                        notes::act(notes::Do::Drop(t.note.id));
                    }
                }
                PointerEventKind::Press { button: RIGHT, .. } => {
                    let key = self.list.as_ref().and_then(|l| l.hits.iter().find(|h| h.0.contains(at))).map(|h| h.1.trim_start_matches('+').to_owned());
                    if let Some(k) = key {
                        self.second(&k);
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    if let Some(l) = self.list.as_mut().filter(|_| i == 1) {
                        l.scroll = (l.scroll + vertical.absolute as f32 * 2.0).clamp(0.0, (l.all - l.rect.height()).max(0.0));
                        self.dirty = true;
                    }
                }
                _ => {}
            }
        }
    }
}

impl SeatHandler for Popup {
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
        }
        if cap == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl ProvidesRegistryState for Popup {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Popup {
    fn event(
        p: &mut Self,
        of: &wp_fractional_scale_v1::WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev
            && let Some(i) = p.surfs.iter().position(|s| s.as_ref().is_some_and(|s| s.frac.as_ref() == Some(of)))
        {
            if let Some(s) = &mut p.surfs[i] {
                s.scale = scale as f64 / 120.0;
            }
            p.resize(i);
        }
    }
}

delegate_noop!(Popup: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Popup: ignore wp_viewporter::WpViewporter);
delegate_noop!(Popup: ignore wp_viewport::WpViewport);
delegate_seat!(Popup);
delegate_touch!(Popup);
delegate_pointer!(Popup);
delegate_compositor!(Popup);
delegate_output!(Popup);
delegate_layer!(Popup);
delegate_registry!(Popup);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_folds_and_spreads() {
        let step = CARD.y + CARD_GAP;
        assert_eq!(slot(0, false, 4, false), (0.0, 0.0));
        assert_eq!(slot(1, false, 4, false), (PEEK, 1.0));
        assert_eq!(slot(7, false, 4, false), (PEEK * 2.0, 3.0));
        assert_eq!(slot(3, true, 4, false), (step * 3.0, 0.0));
        // Those that do not fit lie under the last.
        assert_eq!(slot(4, true, 4, false), (step * 3.0 + PEEK, 1.0));
        assert_eq!((slot(2, true, 4, true), slot(2, false, 4, true)), ((CARD.y * 2.0, 0.0), (0.0, 2.0)));
    }

    #[test]
    fn cards_stay_on_the_screen() {
        let l = Look::new("a".into(), "bottom-left", 1.6, 2.3, (1920.0, 1080.0));
        assert_eq!((l.side, l.bottom), (-1, true));
        assert!(l.size().y * l.ui <= 1080.0 && l.rows >= 1);
        let (first, next) = (l.rect(0.0, 0.0), l.rect(PEEK, 1.0));
        assert!(next.top() < first.top() && next.width() < first.width());
        let l = Look::new("a".into(), "top", 3.0, 2.0, (800.0, 600.0));
        assert!(l.size().x * l.ui <= 800.1);
    }

    #[test]
    fn games_are_left_alone() {
        assert!(wanted("all", 0));
        assert!(!wanted("important", 1));
        assert!(wanted("important", 2));
        assert!(!wanted("none", 2));
    }
}
