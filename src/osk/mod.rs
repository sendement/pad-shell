//! The on-screen keyboard: a panel over the windows that types into the
//! focused one (through a virtual keyboard, so focus never moves to it).
//! Pad, touch (real or a virtual finger) and mouse all work; it can be
//! moved and resized with either (its top bar, or L3 then the stick).
//!
//! Runs on its own thread with its own Wayland connection, driven by
//! [`Cmd`]s from the daemon.

pub mod keys;
pub mod vk;

use crate::chord::Btn;
use crate::config::Config;
use crate::switcher::{Gl, init_egl};
use egui::{Color32, FontId, Rect, Stroke, pos2, vec2};
use keys::{OskKey, Slot};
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
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_touch, registry_handlers,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use vk::{Special, Vk};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Proxy, QueueHandle, delegate_noop};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

/// Where the keyboard goes.
#[derive(Debug, Clone)]
pub struct Place {
    pub output: String,
    /// The monitor's logical size.
    pub screen: (f32, f32),
    /// Shown because a text field took the focus: goes when it loses it.
    pub auto: bool,
    /// For a field of the shell's own: what is typed comes as `Reply::Typed`
    /// and no window gets it.
    pub own: bool,
}

/// Text or a key, with modifiers (vk::CTRL…).
#[derive(Clone, PartialEq)]
pub enum Typed {
    Text(String, u32),
    Key(Special, u32),
}

/// It may be a password: never in the log.
impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Typed")
    }
}

#[derive(Debug)]
pub enum Cmd {
    Open(Place),
    Close,
    Input(Btn, bool),
    /// Type this text into the focused window (keyboard shown or not).
    Type(String),
    /// Keys with modifiers (vk::CTRL…), e.g. ("c", CTRL) for copying.
    Keys(String, u32),
    Key(vk::Special, u32),
}

#[derive(Debug)]
pub enum Reply {
    /// Gone (its hide key, B, or Close).
    Closed,
    /// A text field has the focus (for a moment now): show the keyboard?
    Field,
    /// For the shell's own field (`Place::own`).
    Typed(Typed),
}

/// A text field's focus, as the compositor's input method hears of it.
struct Field {
    /// As the events so far say, and as of the last "done".
    pending: bool,
    on: bool,
    since: Instant,
    /// Shown-or-not already asked for this time the field has the focus.
    asked: bool,
    /// Hidden by hand while the field had the focus: not again till the
    /// focus has really been elsewhere (fields that flicker their focus
    /// would bring it back every second otherwise).
    held_off: bool,
}

/// A field's focus has to last this long to show the keyboard, and be gone
/// this long to hide it (apps flick it off and on as they redraw).
const FIELD_ON: Duration = Duration::from_millis(150);
const FIELD_OFF: Duration = Duration::from_millis(300);
/// Gone this long, it counts as gone (the hand-hidden keyboard may come again).
const FIELD_GONE: Duration = Duration::from_millis(700);

const REPEAT_FIRST: Duration = Duration::from_millis(400);
const REPEAT: Duration = Duration::from_millis(70);
/// From key to key with the stick held: slow enough to stop where wanted.
const REPEAT_MOVE: Duration = Duration::from_millis(110);
/// Touch id the mouse plays.
const MOUSE: i32 = i32::MIN;
/// Sizes the keyboard may take (of the screen's width).
const MIN_W: f32 = 0.3;
const MAX_W: f32 = 1.0;

pub fn spawn(reply: UnboundedSender<Reply>) -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("osk".into()).spawn(move || {
        if let Err(e) = run(rx, reply, &ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()??;
    Ok(tx)
}

/// The keyboard's layout in logical px, from its width.
#[derive(Clone, Copy)]
struct Geo {
    /// Its top-left corner on screen.
    o: egui::Vec2,
    w: f32,
    /// One key width.
    u: f32,
    margin: f32,
    bar: f32,
    row: f32,
    /// Every key's width (in key widths), row by row.
    widths: Widths,
}

/// Key widths per row: keys that need room for a pad button get it from
/// the others in their row.
type Widths = [[f32; 15]; keys::ROWS];

/// The widths the layout gives.
fn base_widths() -> Widths {
    let mut w = [[0.0; 15]; keys::ROWS];
    for (r, row) in w.iter_mut().enumerate() {
        for (i, (_, kw)) in keys::row(r).into_iter().enumerate() {
            row[i] = kw;
        }
    }
    w
}

impl Geo {
    fn new(w: f32, widths: Widths) -> Geo {
        let u = w / 15.24;
        Geo { o: egui::Vec2::ZERO, w, u, margin: u * 0.12, bar: u * 0.55, row: u * 0.82, widths }
    }

    fn all(&self) -> Rect {
        Rect::from_min_size(self.o.to_pos2(), vec2(self.w, self.h()))
    }

    fn h(&self) -> f32 {
        self.bar + self.row * keys::ROWS as f32 + self.margin
    }

    fn key(&self, r: usize, i: usize) -> Rect {
        let x: f32 = self.widths[r][..i].iter().sum();
        let w = self.widths[r][i];
        let g = self.u * 0.05;
        Rect::from_min_size(
            self.o.to_pos2() + vec2(self.margin + x * self.u + g, self.bar + r as f32 * self.row + g),
            vec2(w * self.u - 2.0 * g, self.row - 2.0 * g),
        )
    }

    fn key_at(&self, p: egui::Pos2) -> Option<(usize, usize)> {
        (0..keys::ROWS).find_map(|r| (0..keys::row(r).len()).find(|&i| self.key(r, i).expand(self.u * 0.05).contains(p)).map(|i| (r, i)))
    }

    /// The top bar's buttons: close, and the resize corner.
    fn close(&self) -> Rect {
        Rect::from_min_size(self.o.to_pos2() + vec2(self.w - self.bar * 2.2, 0.0), vec2(self.bar, self.bar))
    }

    fn resize(&self) -> Rect {
        Rect::from_min_size(self.o.to_pos2() + vec2(self.w - self.bar * 1.1, 0.0), vec2(self.bar * 1.1, self.bar))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    /// A key, typed when let go on it (and again and again, held).
    Key(usize, usize),
    /// The top bar: the keyboard follows, this point of it under the finger.
    Move(f32, f32),
    /// The corner: its width follows.
    Resize { x0: f32, w0: f32 },
    Close,
    Nothing,
}

struct Touch {
    id: i32,
    grab: Grab,
    /// Where on screen the finger is (logical px).
    at: (f32, f32),
    next_repeat: Option<Instant>,
}

struct Theme {
    bg: Color32,
    key: Color32,
    special: Color32,
    text: Color32,
    dim: Color32,
    accent: Color32,
}

fn theme(name: &str) -> Theme {
    let accent = Color32::from_rgb(110, 165, 255);
    match name {
        "light" => Theme {
            bg: Color32::from_rgba_unmultiplied(232, 234, 240, 245),
            key: Color32::from_rgb(255, 255, 255),
            special: Color32::from_rgb(208, 212, 222),
            text: Color32::from_rgb(24, 26, 32),
            dim: Color32::from_rgb(110, 114, 124),
            accent: Color32::from_rgb(40, 110, 230),
        },
        "glass" => Theme {
            bg: Color32::from_rgba_unmultiplied(12, 14, 20, 150),
            key: Color32::from_rgba_unmultiplied(255, 255, 255, 30),
            special: Color32::from_rgba_unmultiplied(255, 255, 255, 16),
            text: Color32::WHITE,
            dim: Color32::from_white_alpha(150),
            accent,
        },
        "black" => Theme {
            bg: Color32::from_rgb(0, 0, 0),
            key: Color32::from_rgb(22, 22, 24),
            special: Color32::from_rgb(12, 12, 14),
            text: Color32::WHITE,
            dim: Color32::from_gray(140),
            accent,
        },
        _ => Theme {
            bg: Color32::from_rgba_unmultiplied(22, 24, 30, 240),
            key: Color32::from_rgb(52, 56, 66),
            special: Color32::from_rgb(36, 39, 47),
            text: Color32::WHITE,
            dim: Color32::from_gray(150),
            accent,
        },
    }
}

/// The keyboard while it is up.
struct Shown {
    output: String,
    screen: (f32, f32),
    /// Width (of the screen's), middle x (of the screen's), gap to the
    /// bottom (of the screen's height).
    width: f32,
    x: f32,
    y: f32,
    theme: String,
    /// Blurred under: seen through a bit.
    blur: bool,
    hints: bool,
    /// "off", "edges" or "grid" (`grid` across × `grid_rows` up).
    snap: String,
    grid: u32,
    grid_rows: u32,
    /// Key widths as last fitted to their words and pad buttons.
    widths: Widths,
    /// Sliding into its place: from, to (x, y), since.
    slide: Option<((f32, f32), (f32, f32), Instant)>,
    layout: usize,
    shift: bool,
    caps: bool,
    ctrl: bool,
    alt: bool,
    /// The pad's key (row, index), shown while the pad is in use.
    cur: (usize, usize),
    pad_used: bool,
    /// L3: the stick moves the keyboard and L1/R1 size it.
    moving: bool,
    /// A pad button held, for repeat: which and when next.
    held: Option<(Btn, Instant)>,
    /// A key down by the pad's A (lit).
    pad_down: Option<(usize, usize)>,
    touch: Option<Touch>,
    /// The character typed last, for accents and syllables built from it.
    prev: Option<char>,
    /// Shown for a text field (hidden when it loses the focus).
    auto: bool,
    own: bool,
    /// Part of another screen (the lock): not moved, not closed by hand.
    fixed: bool,
}

impl Shown {
    /// Sizes, at the top-left of the screen.
    fn dims(&self) -> Geo {
        Geo::new((self.width * self.screen.0).round(), self.widths)
    }

    /// Sizes, where it is.
    fn geo(&self) -> Geo {
        let (x, y) = self.corner();
        Geo { o: vec2(x, y), ..self.dims() }
    }

    /// Top-left corner on screen, kept on it.
    fn corner(&self) -> (f32, f32) {
        let g = self.dims();
        let (sw, sh) = self.screen;
        let left = (self.x * sw - g.w / 2.0).clamp(0.0, (sw - g.w).max(0.0));
        let bottom = (self.y * sh).clamp(0.0, (sh - g.h()).max(0.0));
        (left.round(), (sh - bottom - g.h()).round())
    }

    /// Middles (x) and bottom gaps (y) it may rest at, of the screen's,
    /// N of each from one side to the other.
    fn places(&self) -> (Vec<f32>, Vec<f32>) {
        let g = self.dims();
        let (sw, sh) = self.screen;
        let half = (g.w / 2.0 / sw).min(0.5);
        let top = ((sh - g.h()) / sh).max(0.0);
        // One place: the middle across, the bottom up.
        let along = |a: f32, b: f32, n: u32, one: f32| -> Vec<f32> {
            let n = n.clamp(1, 6) as usize;
            if n == 1 {
                return vec![one];
            }
            (0..n).map(|k| a + (b - a) * k as f32 / (n - 1) as f32).collect()
        };
        (along(half, 1.0 - half, self.grid, 0.5), along(0.0, top, self.grid_rows, 0.0))
    }

    /// Edges and the middle pull it in when it comes close (dragging).
    fn magnet(&mut self) {
        let g = self.dims();
        let (sw, sh) = self.screen;
        let reach = 0.03;
        let half = g.w / 2.0 / sw;
        for at in [half, 0.5, 1.0 - half] {
            if (self.x - at).abs() < reach {
                self.x = at;
            }
        }
        let top = ((sh - g.h()) / sh).max(0.0);
        for at in [0.0, top / 2.0, top] {
            if (self.y - at).abs() < reach {
                self.y = at;
            }
        }
    }

    /// Let go: off to the nearest of its places, as the settings say.
    fn settle(&mut self) {
        let to = match self.snap.as_str() {
            "grid" => {
                let (xs, ys) = self.places();
                let near = |v: &[f32], a: f32| v.iter().copied().min_by(|p, q| (p - a).abs().total_cmp(&(q - a).abs())).unwrap_or(a);
                (near(&xs, self.x), near(&ys, self.y))
            }
            _ => return,
        };
        if to != (self.x, self.y) {
            self.slide = Some(((self.x, self.y), to, Instant::now()));
        }
    }

    /// A key: what it types, and whether it puts the keyboard away.
    fn press_key(&mut self, key: (usize, usize)) -> (Vec<Typed>, bool) {
        let s = self;
        let Some((slot, _)) = keys::row(key.0).get(key.1).copied() else { return (Vec::new(), false) };
        crate::sfx::play(crate::sfx::Sound::Key);
        let mods = s.mods();
        let mut out = Vec::new();
        match slot {
            Slot::Ch(i) => {
                let Some(c) = keys::char_at(s.layout, key.0, i, s.shift, s.caps) else { return (out, false) };
                match s.prev.filter(|_| mods == 0).and_then(|p| keys::compose(s.layout, p, c)) {
                    Some(text) => {
                        s.prev = text.chars().last();
                        out.push(Typed::Key(Special::BackSpace, 0));
                        out.push(Typed::Text(text, 0));
                    }
                    None => {
                        out.push(Typed::Text(c.to_string(), mods));
                        s.prev = (mods == 0).then_some(c);
                    }
                }
                s.shift = false;
                s.ctrl = false;
                s.alt = false;
            }
            Slot::Key(k) => {
                let special = match k {
                    OskKey::Backspace => Some(Special::BackSpace),
                    OskKey::Tab => Some(Special::Tab),
                    OskKey::Enter => Some(Special::Return),
                    OskKey::Left => Some(Special::Left),
                    OskKey::Right => Some(Special::Right),
                    OskKey::Up => Some(Special::Up),
                    OskKey::Down => Some(Special::Down),
                    _ => None,
                };
                if let Some(sp) = special {
                    out.push(Typed::Key(sp, mods));
                    s.prev = None;
                    s.ctrl = false;
                    s.alt = false;
                    s.shift = false;
                } else {
                    match k {
                        OskKey::Space => {
                            out.push(Typed::Text(" ".into(), mods));
                            s.prev = None;
                            s.ctrl = false;
                            s.alt = false;
                        }
                        OskKey::Shift => s.shift = !s.shift,
                        OskKey::Caps => s.caps = !s.caps,
                        OskKey::Ctrl => s.ctrl = !s.ctrl,
                        OskKey::Alt => s.alt = !s.alt,
                        OskKey::Lang => {
                            s.layout = keys::next_layout(s.layout);
                            keys::set_last_layout(s.layout);
                            s.prev = None;
                        }
                        // The app's own paste.
                        OskKey::Paste => {
                            out.push(Typed::Text("v".into(), vk::CTRL));
                            s.prev = None;
                        }
                        OskKey::Ok => return (out, true),
                        _ => {}
                    }
                }
            }
        }
        (out, false)
    }

    fn mods(&self) -> u32 {
        (if self.ctrl { vk::CTRL } else { 0 }) | (if self.alt { vk::ALT } else { 0 })
    }
}

struct Osk {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    vkm: Option<ZwpVirtualKeyboardManagerV1>,
    vk: Option<Vk>,
    imm: Option<ZwpInputMethodManagerV2>,
    im: Option<ZwpInputMethodV2>,
    field: Field,
    touch_dev: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    arrow: crate::arrow::Arrow,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    reply: UnboundedSender<Reply>,
    layer: Option<LayerSurface>,
    egl_window: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    size: (u32, u32),
    scale: i32,
    configured: bool,
    frame_pending: bool,
    dirty: bool,
    shown: Option<Shown>,
}

fn run(
    rx: channel::Channel<Cmd>,
    reply: UnboundedSender<Reply>,
    ok: &std::sync::mpsc::Sender<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Osk>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let painter = egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok();
    let ctx = egui::Context::default();
    fonts(&ctx);
    let mut o = Osk {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        vkm: globals.bind(&qh, 1..=1, ()).ok(),
        vk: None,
        imm: globals.bind(&qh, 1..=1, ()).ok(),
        im: None,
        field: Field { pending: false, on: false, since: Instant::now(), asked: true, held_off: false },
        touch_dev: None,
        pointer: None,
        arrow: crate::arrow::Arrow::new(&globals, &qh),
        gl,
        painter,
        ctx,
        reply,
        layer: None,
        egl_window: None,
        egl_surface: None,
        size: (0, 0),
        scale: 1,
        configured: false,
        frame_pending: false,
        dirty: false,
        shown: None,
    };
    if o.vkm.is_none() {
        log::warn!("osk: the compositor has no virtual keyboard: it will not type");
    }
    let mut event_loop = EventLoop::<Osk>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, o: &mut Osk| {
            if let channel::Event::Msg(cmd) = ev {
                o.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        let wait = match &o.shown {
            Some(s) if s.held.is_some() || s.slide.is_some() || s.touch.as_ref().is_some_and(|t| t.next_repeat.is_some()) => {
                Duration::from_millis(15)
            }
            Some(_) => Duration::from_millis(200),
            None => Duration::from_secs(2),
        };
        // Watching a field's focus settle.
        let wait = if o.field.since.elapsed() < FIELD_GONE + Duration::from_millis(100) { wait.min(Duration::from_millis(30)) } else { wait };
        event_loop.dispatch(Some(wait), &mut o)?;
        o.fields();
        o.repeat();
        o.render(&qh);
        let _ = conn.flush();
    }
}

/// System fonts for what egui's own lack: other scripts (Korean,
/// Japanese, Chinese, Hindi, Arabic…), the symbols on the special keys, and
/// the "fancy" letters names are written in (𝓝𝓪𝓶𝓮, Ⓝⓐⓜⓔ, ᴺᵃᵐᵉ). Read once,
/// shared by every window.
/// A context of the shell's, with those fonts.
pub(crate) fn fonted() -> egui::Context {
    let ctx = egui::Context::default();
    fonts(&ctx);
    ctx
}

/// fontconfig's index: the face in the file, and over it (from bit 16) the
/// named style of a variable font. True: there is one.
fn face(index: &str) -> (u32, bool) {
    let n: u32 = index.trim().parse().unwrap_or(0);
    (n & 0xffff, n >> 16 != 0)
}

pub(crate) fn fonts(ctx: &egui::Context) {
    static FOUND: std::sync::OnceLock<Vec<(String, &'static [u8], u32, bool)>> = std::sync::OnceLock::new();
    let found = FOUND.get_or_init(|| {
        let mut out: Vec<(String, &'static [u8], u32, bool)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (name, pattern) in [
            ("symbols", ":charset=232b 21e7 23ce"),
            ("noto", "Noto Sans"),
            ("dejavu", "DejaVu Sans"),
            ("math", ":charset=1d4d0 1d538"),
            ("ko", ":lang=ko"),
            ("ja", ":lang=ja"),
            ("zh", ":lang=zh-cn"),
            ("hi", ":lang=hi"),
            ("ar", ":lang=ar"),
            ("th", ":lang=th"),
            ("he", ":lang=he"),
            ("boxed", ":charset=24b6"),
        ] {
            let Ok(out_) = std::process::Command::new("fc-match").args(["-f", "%{file}\n%{index}", pattern]).output() else {
                continue;
            };
            let text = String::from_utf8_lossy(&out_.stdout);
            let mut lines = text.lines();
            let (Some(file), (index, named)) = (lines.next(), face(lines.next().unwrap_or_default())) else {
                continue;
            };
            // Outlines only (no bitmap fonts), each file once.
            let outline = [".ttf", ".otf", ".ttc", ".otc"].iter().any(|x| file.to_ascii_lowercase().ends_with(x));
            if !outline || !seen.insert((file.to_owned(), index)) {
                continue;
            }
            let Ok(bytes) = std::fs::read(file) else { continue };
            out.push((name.to_owned(), Vec::leak(bytes), index, named));
        }
        out
    });
    let mut defs = egui::FontDefinitions::default();
    for (name, bytes, index, named) in found {
        let mut data = egui::FontData::from_static(bytes);
        data.index = *index;
        // By itself Noto's variable CJK font is at its thinnest.
        if *named {
            data.tweak.coords.push("wght", 400.0);
        }
        defs.font_data.insert(name.clone(), data.into());
        defs.families.entry(egui::FontFamily::Proportional).or_default().push(name.clone());
        defs.families.entry(egui::FontFamily::Monospace).or_default().push(name.clone());
    }
    ctx.set_fonts(defs);
}

impl Osk {
    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Osk>) {
        match cmd {
            Cmd::Open(p) => self.open(p, qh),
            Cmd::Close => self.close(true),
            Cmd::Input(b, down) => self.input(b, down),
            Cmd::Type(t) => match &mut self.vk {
                Some(vk) => vk.text(&t, 0),
                None => log::warn!("osk: no virtual keyboard to type with"),
            },
            Cmd::Keys(t, mods) => match &mut self.vk {
                Some(vk) => vk.text(&t, mods),
                None => log::warn!("osk: no virtual keyboard to type with"),
            },
            Cmd::Key(k, mods) => match &self.vk {
                Some(vk) => vk.key(k, mods),
                None => log::warn!("osk: no virtual keyboard to type with"),
            },
        }
    }

    fn open(&mut self, p: Place, qh: &QueueHandle<Osk>) {
        if self.shown.is_some() {
            return;
        }
        let cfg = Config::load();
        keys::set_enabled(&cfg.osk_layouts);
        let first = keys::CODES.iter().position(|c| cfg.osk_layouts.first().is_some_and(|x| x == c)).unwrap_or(0);
        let layout = if cfg.osk_layouts.iter().any(|c| keys::CODES.get(keys::last_layout()) == Some(&c.as_str())) {
            keys::last_layout()
        } else {
            first
        };
        let [width, x, y] = crate::screen::named(&p.output).map_or([cfg.osk_width, cfg.osk_x, cfg.osk_y], |m| m.osk(&cfg));
        let s = Shown {
            output: p.output,
            screen: p.screen,
            width: width.clamp(MIN_W, MAX_W),
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            blur: cfg.osk_blurred(),
            theme: cfg.osk_theme,
            hints: cfg.osk_hints,
            snap: cfg.osk_snap,
            grid: cfg.osk_grid,
            grid_rows: cfg.osk_grid_rows,
            widths: base_widths(),
            slide: None,
            layout,
            shift: false,
            caps: false,
            ctrl: false,
            alt: false,
            cur: (2, 5),
            pad_used: false,
            moving: false,
            held: None,
            pad_down: None,
            touch: None,
            prev: None,
            auto: p.auto,
            own: p.own,
            fixed: false,
        };
        let output = self
            .outputs
            .outputs()
            .find(|w| self.outputs.info(w).and_then(|i| i.name.clone()).as_deref() == Some(s.output.as_str()));
        let surface = self.compositor.create_surface(qh);
        let layer =
            self.layer_shell
                .create_layer_surface(qh, surface, Layer::Overlay, Some("pad-shell-keyboard"), output.as_ref());
        // The whole screen, see-through but for the keyboard, which takes
        // the touches only where it is: so moving it moves nothing under the
        // finger and touches always come in screen terms.
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        // Never the keyboard focus: the window typed into keeps it.
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.layer = Some(layer);
        self.configured = false;
        self.frame_pending = false;
        self.shown = Some(s);
        self.place();
    }

    /// Gone; `by_hand`: not for a field that lost the focus.
    fn close(&mut self, by_hand: bool) {
        let Some(s) = self.shown.take() else { return };
        if by_hand && self.field.on {
            self.field.held_off = true;
        }
        keys::set_last_layout(s.layout);
        if let Some(surf) = self.egl_surface.take() {
            let _ = self.gl.egl.destroy_surface(self.gl.display, surf);
        }
        self.egl_window = None;
        self.layer = None;
        self.configured = false;
        self.size = (0, 0);
        let _ = self.reply.send(Reply::Closed);
    }

    /// A text field's focus settling: ask for the keyboard, or put it away.
    fn fields(&mut self) {
        let f = &mut self.field;
        let long = f.since.elapsed();
        if f.on {
            if !f.asked && !f.held_off && long >= FIELD_ON {
                f.asked = true;
                if self.shown.is_none() {
                    let _ = self.reply.send(Reply::Field);
                }
            }
        } else {
            if long >= FIELD_GONE {
                f.held_off = false;
            }
            if long >= FIELD_OFF && self.shown.as_ref().is_some_and(|s| s.auto && s.touch.is_none()) {
                self.close(false);
            }
        }
    }

    /// Touches taken where the keyboard is now (sent with the next frame).
    fn place(&mut self) {
        let (Some(s), Some(layer)) = (&self.shown, &self.layer) else { return };
        let r = s.geo().all();
        if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
            region.add(r.min.x as i32, r.min.y as i32, r.width().ceil() as i32, r.height().ceil() as i32);
            layer.wl_surface().set_input_region(Some(region.wl_region()));
        }
        self.dirty = true;
    }

    /// Keep where and how big it is for next time.
    fn save_place(&self) {
        let Some(s) = &self.shown else { return };
        let Some(m) = crate::screen::named(&s.output).filter(|m| m.name == s.output) else { return };
        if let Err(e) = m.set_osk([s.width, s.x, s.y]) {
            log::warn!("osk: save its place: {e:#}");
        }
    }

    // ------------------------------------------------------------ typing

    fn press(&mut self, key: (usize, usize)) {
        let Some(s) = &mut self.shown else { return };
        let (out, close) = s.press_key(key);
        if close {
            self.close(true);
            return;
        }
        let Some(s) = &mut self.shown else { return };
        let own = s.own;
        for t in out {
            match (t, &mut self.vk) {
                (t, _) if own => {
                    let _ = self.reply.send(Reply::Typed(t));
                }
                (Typed::Text(t, mods), Some(vk)) => vk.text(&t, mods),
                (Typed::Key(k, mods), Some(vk)) => vk.key(k, mods),
                _ => {}
            }
        }
        self.dirty = true;
    }

    /// Keys that type again and again while held.
    fn repeats(key: (usize, usize)) -> bool {
        match keys::row(key.0).get(key.1) {
            Some((Slot::Ch(_), _)) => true,
            Some((Slot::Key(k), _)) => matches!(
                k,
                OskKey::Backspace | OskKey::Space | OskKey::Left | OskKey::Right | OskKey::Up | OskKey::Down
            ),
            None => false,
        }
    }

    fn key_of(k: OskKey) -> (usize, usize) {
        (0..keys::ROWS)
            .find_map(|r| keys::row(r).iter().position(|(s, _)| *s == Slot::Key(k)).map(|i| (r, i)))
            .unwrap_or((0, 0))
    }

    // ------------------------------------------------------------ pad

    fn input(&mut self, b: Btn, down: bool) {
        let Some(s) = &mut self.shown else { return };
        if !down {
            if s.held.is_some_and(|(h, _)| h == b) {
                s.held = None;
            }
            if b == Btn::A {
                s.pad_down = None;
                self.dirty = true;
            }
            return;
        }
        s.pad_used = true;
        self.dirty = true;
        if s.moving {
            match b {
                Btn::A | Btn::B | Btn::L3 => {
                    s.moving = false;
                    s.settle();
                    self.save_place();
                }
                Btn::Y => {
                    let d = Config::default();
                    [s.width, s.x, s.y] = crate::screen::named(&s.output).map_or([d.osk_width, d.osk_x, d.osk_y], |m| m.osk_default());
                    self.place();
                }
                _ => {
                    s.held = Some((b, Instant::now() + REPEAT_FIRST));
                    self.act(b);
                }
            }
            return;
        }
        match b {
            Btn::B => self.close(true),
            Btn::L3 => s.moving = true,
            Btn::A => {
                let key = s.cur;
                s.pad_down = Some(key);
                if Self::repeats(key) {
                    s.held = Some((b, Instant::now() + REPEAT_FIRST));
                }
                self.press(key);
            }
            Btn::Up | Btn::Down | Btn::Left | Btn::Right | Btn::X | Btn::L1 | Btn::R1 => {
                s.held = Some((b, Instant::now() + REPEAT_FIRST));
                self.act(b);
            }
            Btn::Y => self.press(Self::key_of(OskKey::Space)),
            Btn::L2 => self.press(Self::key_of(OskKey::Shift)),
            Btn::R2 | Btn::Start => self.press(Self::key_of(OskKey::Enter)),
            Btn::Select => self.press(Self::key_of(OskKey::Lang)),
            _ => {}
        }
    }

    /// What a held pad button does (once, and on each repeat).
    fn act(&mut self, b: Btn) {
        let Some(s) = &mut self.shown else { return };
        if s.moving {
            let (dx, dy) = match b {
                Btn::Left => (-0.02, 0.0),
                Btn::Right => (0.02, 0.0),
                Btn::Up => (0.0, 0.03),
                Btn::Down => (0.0, -0.03),
                _ => (0.0, 0.0),
            };
            let dw = match b {
                Btn::L1 | Btn::L2 => -0.04,
                Btn::R1 | Btn::R2 => 0.04,
                _ => 0.0,
            };
            s.x = (s.x + dx).clamp(0.0, 1.0);
            s.y = (s.y + dy).clamp(0.0, 1.0);
            s.width = (s.width + dw).clamp(MIN_W, MAX_W);
            // Keep it on screen, so the stick moves it at once.
            let g = s.geo();
            let half = g.w / 2.0 / s.screen.0;
            s.x = s.x.clamp(half.min(0.5), (1.0 - half).max(0.5));
            s.y = s.y.min(((s.screen.1 - g.h()) / s.screen.1).max(0.0));
            self.place();
            return;
        }
        match b {
            Btn::Up | Btn::Down => {
                let (r, i) = s.cur;
                let nr = if b == Btn::Up { (r + keys::ROWS - 1) % keys::ROWS } else { (r + 1) % keys::ROWS };
                s.cur = (nr, keys::nearest(nr, keys::center(r, i)));
            }
            Btn::Left | Btn::Right => {
                let (r, i) = s.cur;
                let n = keys::row(r).len();
                s.cur = (r, if b == Btn::Left { (i + n - 1) % n } else { (i + 1) % n });
            }
            Btn::X => self.press(Self::key_of(OskKey::Backspace)),
            Btn::L1 => self.press(Self::key_of(OskKey::Left)),
            Btn::R1 => self.press(Self::key_of(OskKey::Right)),
            Btn::A => {
                let key = s.cur;
                self.press(key);
            }
            _ => {}
        }
    }

    fn repeat(&mut self) {
        let now = Instant::now();
        let Some(s) = &mut self.shown else { return };
        if let Some((from, to, t0)) = s.slide {
            let k = (t0.elapsed().as_secs_f32() / 0.18).min(1.0);
            let e = 1.0 - (1.0 - k).powi(3);
            s.x = from.0 + (to.0 - from.0) * e;
            s.y = from.1 + (to.1 - from.1) * e;
            if k >= 1.0 {
                s.slide = None;
            }
            self.place();
        }
        let Some(s) = &mut self.shown else { return };
        if let Some((b, at)) = s.held
            && now >= at
        {
            // From now: those missed while busy are not made up for at once.
            let aside = !s.moving && matches!(b, Btn::Up | Btn::Down | Btn::Left | Btn::Right);
            s.held = Some((b, now + if aside { REPEAT_MOVE } else { REPEAT }));
            self.act(b);
            self.dirty = true;
        }
        let Some(s) = &mut self.shown else { return };
        if let Some(t) = &mut s.touch
            && let (Grab::Key(r, i), Some(at)) = (t.grab, t.next_repeat)
            && now >= at
        {
            t.next_repeat = Some(now + REPEAT);
            self.press((r, i));
        }
    }

    // ------------------------------------------------------------ touch

    fn touch_down(&mut self, id: i32, x: f32, y: f32) {
        let Some(s) = &mut self.shown else { return };
        if s.touch.is_some() {
            return;
        }
        s.pad_used = false;
        s.slide = None;
        let g = s.geo();
        let p = pos2(x, y);
        let grab = if g.close().contains(p) {
            Grab::Close
        } else if g.resize().contains(p) {
            Grab::Resize { x0: x, w0: s.width }
        } else if y < g.o.y + g.bar {
            Grab::Move(x - g.o.x, y - g.o.y)
        } else if let Some(k) = g.key_at(p) {
            Grab::Key(k.0, k.1)
        } else {
            Grab::Nothing
        };
        let next_repeat = match grab {
            Grab::Key(r, i) if Self::repeats((r, i)) => Some(Instant::now() + REPEAT_FIRST),
            _ => None,
        };
        s.touch = Some(Touch { id, grab, at: (x, y), next_repeat });
        self.dirty = true;
    }

    fn touch_move(&mut self, id: i32, x: f32, y: f32) {
        let Some(s) = &mut self.shown else { return };
        let g = s.geo();
        let Some(t) = s.touch.as_mut().filter(|t| t.id == id) else { return };
        t.at = (x, y);
        match t.grab {
            Grab::Key(r, i) => {
                // Slid off the key: it will not type.
                if !g.key(r, i).expand(g.u * 0.3).contains(pos2(x, y)) {
                    t.grab = Grab::Nothing;
                    t.next_repeat = None;
                    self.dirty = true;
                }
            }
            Grab::Move(gx, gy) => {
                let (sw, sh) = s.screen;
                s.x = ((x - gx + g.w / 2.0) / sw).clamp(0.0, 1.0);
                s.y = ((sh - (y - gy) - g.h()) / sh).clamp(0.0, 1.0);
                if s.snap != "off" {
                    s.magnet();
                }
                self.place();
            }
            Grab::Resize { x0, w0 } => {
                // The middle stays: the corner moves by half the change.
                s.width = (w0 + 2.0 * (x - x0) / s.screen.0).clamp(MIN_W, MAX_W);
                self.place();
            }
            _ => {}
        }
    }

    fn touch_up(&mut self, id: i32) {
        let Some(s) = &mut self.shown else { return };
        let Some(t) = s.touch.take_if(|t| t.id == id) else { return };
        self.dirty = true;
        let g = s.geo();
        match t.grab {
            // Typed on letting go, unless it already repeated.
            Grab::Key(r, i) if t.next_repeat.is_none_or(|at| Instant::now() < at) => self.press((r, i)),
            Grab::Move(..) | Grab::Resize { .. } => {
                s.settle();
                if let Some((_, to, _)) = s.slide {
                    // Kept where it comes to rest.
                    let (x, y) = (s.x, s.y);
                    (s.x, s.y) = to;
                    self.save_place();
                    let s = self.shown.as_mut().unwrap();
                    (s.x, s.y) = (x, y);
                } else {
                    self.save_place();
                }
            }
            Grab::Close if g.close().contains(pos2(t.at.0, t.at.1)) => self.close(true),
            _ => {}
        }
    }

    // ------------------------------------------------------------ drawing

    fn render(&mut self, qh: &QueueHandle<Osk>) {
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
        let ppp = self.scale as f32;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(w as f32, h as f32))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let s = &*s;
        let mut fitted = None;
        let mut out = self.ctx.run_ui(raw, |ui| {
            fitted = Some(fit(ui, s));
            draw(ui, s)
        });
        crate::theme::reshape(&mut out.shapes);
        crate::emoji::dress(&self.ctx, &mut out);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        let px = [w * self.scale as u32, h * self.scale as u32];
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0, 0.0, 0.0, 0.0]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
        wl.frame(qh, wl.clone());
        self.frame_pending = true;
        self.gl.swap(surf, None);
        if let (Some(w), Some(s)) = (fitted, &mut self.shown)
            && w.iter().flatten().zip(s.widths.iter().flatten()).any(|(a, b)| (a - b).abs() > 0.01)
        {
            s.widths = w;
            self.place();
        }
    }
}

#[derive(Clone, Copy)]
enum Size {
    Big,
    Small,
    Tiny,
}

fn font(size: Size, row: f32) -> FontId {
    FontId::proportional(
        row * match size {
            Size::Big => 0.42,
            Size::Small => 0.28,
            Size::Tiny => 0.22,
        },
    )
}

/// What a special key says, and how big.
fn key_label(k: OskKey, layout: usize) -> (&'static str, Size) {
    let name = keys::LAYOUTS.get(layout).map_or("", |l| l.name);
    match k {
        OskKey::Backspace => ("⌫", Size::Big),
        OskKey::Tab => ("Tab", Size::Small),
        OskKey::Caps => ("Caps", Size::Small),
        OskKey::Enter => ("Enter", Size::Small),
        OskKey::Shift => ("Shift", Size::Small),
        OskKey::Ctrl => ("Ctrl", Size::Small),
        OskKey::Alt => ("Alt", Size::Small),
        OskKey::Lang => (name, Size::Small),
        OskKey::Space => (name, Size::Tiny),
        OskKey::Left => ("←", Size::Big),
        OskKey::Up => ("↑", Size::Big),
        OskKey::Down => ("↓", Size::Big),
        OskKey::Right => ("→", Size::Big),
        OskKey::Paste => ("Вставить", Size::Small),
        OskKey::Ok => ("Скрыть", Size::Small),
    }
}

fn text_w(ui: &egui::Ui, text: &str, font: FontId) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, Color32::WHITE).size().x)
}

/// A pad button's height and width on a key.
fn badge_size(ui: &egui::Ui, row: f32, (words, _, round): (&str, Color32, bool)) -> (f32, f32) {
    let h = row * 0.36;
    let w = if round { h } else { text_w(ui, words, FontId::proportional(h * 0.6)) + h * 0.7 };
    (w, h)
}

/// Inside a key: room around its words, and between a pad button and them.
const PAD: f32 = 0.12;
const GAP: f32 = 0.1;

/// Widths that leave every key room for its words and pad button: a key
/// that is short of it takes the room from the others in its row, as much
/// from each as it can spare.
fn fit(ui: &egui::Ui, s: &Shown) -> Widths {
    let g = s.dims();
    let mut out = base_widths();
    let side = 2.0 * g.u * 0.05 + 2.0 * PAD * g.row;
    for (r, row) in out.iter_mut().enumerate() {
        let keys = keys::row(r);
        // The least each key can be, in key widths.
        let mut least = vec![0.85f32; keys.len()];
        let mut short = vec![false; keys.len()];
        for (i, (slot, _)) in keys.iter().enumerate() {
            let Slot::Key(k) = *slot else { continue };
            let (label, size) = key_label(k, s.layout);
            let mut px = text_w(ui, label, font(size, g.row));
            if s.hints
                && let Some(b) = badge(k)
            {
                px += badge_size(ui, g.row, b).0 + GAP * g.row;
            }
            least[i] = least[i].max((px + side) / g.u);
            short[i] = least[i] > row[i];
        }
        let need: f32 = (0..keys.len()).filter(|&i| short[i]).map(|i| least[i] - row[i]).sum();
        if need <= 0.0 {
            continue;
        }
        let spare: f32 = (0..keys.len()).filter(|&i| !short[i]).map(|i| (row[i] - least[i]).max(0.0)).sum();
        if spare <= 0.0 {
            continue;
        }
        let k = (need / spare).min(1.0);
        for i in 0..keys.len() {
            if short[i] {
                // All it needs if there is room, else its share.
                row[i] += (least[i] - row[i]) * (spare / need).min(1.0);
            } else {
                row[i] -= (row[i] - least[i]).max(0.0) * k;
            }
        }
    }
    out
}

fn draw(ui: &mut egui::Ui, s: &Shown) {
    let mut t = theme(&s.theme);
    if s.blur {
        let [r, g, b, a] = t.bg.to_srgba_unmultiplied();
        t.bg = Color32::from_rgba_unmultiplied(r, g, b, a.min(165));
    }
    let g = s.geo();
    let p = ui.painter();
    let all = g.all();
    let round = g.u * 0.22;
    p.rect_filled(all, round, t.bg);
    if s.moving {
        p.rect_stroke(all.shrink(1.5), round, Stroke::new(3.0, t.accent), egui::StrokeKind::Inside);
    }
    // The top bar: grip, words, close, resize corner.
    let bar_font = FontId::proportional(g.bar * 0.42);
    let grip = Rect::from_center_size(g.o.to_pos2() + vec2(g.w / 2.0, g.bar * 0.32), vec2(g.u * 1.2, g.bar * 0.12));
    p.rect_filled(grip, grip.height() / 2.0, t.dim.gamma_multiply(0.7));
    let words = if s.fixed {
        ""
    } else if s.moving {
        "Стик — двигать · LB/RB — размер · Y — как было · A — готово"
    } else if s.hints {
        "L3 — двигать и менять размер"
    } else {
        ""
    };
    if !words.is_empty() {
        p.text(g.o.to_pos2() + vec2(g.margin * 2.0, g.bar * 0.62), egui::Align2::LEFT_CENTER, words, bar_font.clone(), t.dim);
    }
    let touching = |grab: Grab| s.touch.as_ref().is_some_and(|x| x.grab == grab);
    let close = g.close();
    let fixed = s.fixed;
    if touching(Grab::Close) {
        p.rect_filled(close.shrink(2.0), round * 0.6, t.key);
    }
    if !fixed {
        p.text(close.center(), egui::Align2::CENTER_CENTER, "✕", bar_font.clone(), t.text);
    }
    let rz = g.resize();
    let resizing = s.touch.as_ref().is_some_and(|x| matches!(x.grab, Grab::Resize { .. }));
    // Diagonal lines in the corner, as on resizable windows.
    for k in (1..=3).filter(|_| !fixed) {
        let d = rz.height() * 0.22 * k as f32;
        let c = rz.right_bottom() - vec2(rz.height() * 0.2, rz.height() * 0.2);
        p.line_segment(
            [c - vec2(d, 0.0), c - vec2(0.0, d)],
            Stroke::new(2.0, if resizing { t.accent } else { t.dim }),
        );
    }
    // The keys.
    let big = font(Size::Big, g.row);
    let tiny = font(Size::Tiny, g.row);
    for r in 0..keys::ROWS {
        for (i, (slot, _)) in keys::row(r).into_iter().enumerate() {
            let rect = g.key(r, i);
            let pressed = touching(Grab::Key(r, i)) || s.pad_down == Some((r, i));
            let lit = match slot {
                Slot::Key(OskKey::Shift) => s.shift,
                Slot::Key(OskKey::Caps) => s.caps,
                Slot::Key(OskKey::Ctrl) => s.ctrl,
                Slot::Key(OskKey::Alt) => s.alt,
                _ => false,
            };
            let fill = if pressed {
                t.accent
            } else if lit {
                t.accent.gamma_multiply(0.55)
            } else if matches!(slot, Slot::Ch(_)) || slot == Slot::Key(OskKey::Space) {
                t.key
            } else {
                t.special
            };
            p.rect_filled(rect, round * 0.6, fill);
            let text_col = if pressed { Color32::WHITE } else { t.text };
            match slot {
                Slot::Ch(ci) => {
                    if let Some(c) = keys::char_at(s.layout, r, ci, s.shift, s.caps) {
                        p.text(rect.center(), egui::Align2::CENTER_CENTER, c, big.clone(), text_col);
                    }
                    if let Some(a) = keys::alt_at(s.layout, r, ci, s.shift) {
                        p.text(
                            rect.right_top() + vec2(-g.u * 0.1, g.u * 0.06),
                            egui::Align2::RIGHT_TOP,
                            a,
                            tiny.clone(),
                            t.dim,
                        );
                    }
                }
                Slot::Key(k) => {
                    let (label, size) = key_label(k, s.layout);
                    let f = font(size, g.row);
                    let col = if k == OskKey::Space && !pressed { t.dim } else { text_col };
                    match badge(k).filter(|_| s.hints) {
                        Some(b) => {
                            // The pad button at the key's left, the words in the middle of the rest.
                            let (bw, bh) = badge_size(ui, g.row, b);
                            let x0 = rect.left() + PAD * g.row;
                            let br = Rect::from_min_size(pos2(x0, rect.center().y - bh / 2.0), vec2(bw, bh));
                            draw_badge(p, br, b);
                            let rest = (br.right() + GAP * g.row + rect.right() - PAD * g.row) / 2.0;
                            p.text(pos2(rest, rect.center().y), egui::Align2::CENTER_CENTER, label, f, col);
                        }
                        None => {
                            p.text(rect.center(), egui::Align2::CENTER_CENTER, label, f, col);
                        }
                    }
                }
            }
            if s.pad_used && !s.moving && s.cur == (r, i) {
                p.rect_stroke(rect.expand(1.0), round * 0.6, Stroke::new(3.0, t.accent), egui::StrokeKind::Outside);
            }
        }
    }
}

/// The keyboard drawn into another screen of ours (the lock, where nothing
/// else shows), typing for it: as the shell's, in its place, not moved.
pub struct Embedded(Shown);

impl Embedded {
    /// `screen`: the size it is drawn in (any units).
    pub fn new(screen: (f32, f32)) -> Embedded {
        let cfg = Config::load();
        keys::set_enabled(&cfg.osk_layouts);
        Embedded(Shown {
            output: String::new(),
            screen,
            width: crate::screen::named("").map_or(cfg.osk_width, |m| m.osk(&cfg)[0]).clamp(MIN_W, MAX_W),
            x: 0.5,
            y: 0.0,
            // Nothing is blurred on the lock.
            blur: false,
            theme: cfg.osk_theme,
            hints: cfg.osk_hints,
            snap: "off".into(),
            grid: 1,
            grid_rows: 1,
            widths: base_widths(),
            slide: None,
            layout: keys::last_layout(),
            shift: false,
            caps: false,
            ctrl: false,
            alt: false,
            cur: (2, 5),
            pad_used: true,
            moving: false,
            held: None,
            pad_down: None,
            touch: None,
            prev: None,
            auto: false,
            own: true,
            fixed: true,
        })
    }

    /// A pad button down: what it types (Return when done).
    pub fn input(&mut self, b: Btn) -> Vec<Typed> {
        let s = &mut self.0;
        s.pad_used = true;
        let key = |k: OskKey| Osk::key_of(k);
        let pressed = match b {
            Btn::Up | Btn::Down => {
                let (r, i) = s.cur;
                let nr = if b == Btn::Up { (r + keys::ROWS - 1) % keys::ROWS } else { (r + 1) % keys::ROWS };
                s.cur = (nr, keys::nearest(nr, keys::center(r, i)));
                return Vec::new();
            }
            Btn::Left | Btn::Right => {
                let (r, i) = s.cur;
                let n = keys::row(r).len();
                s.cur = (r, if b == Btn::Left { (i + n - 1) % n } else { (i + 1) % n });
                return Vec::new();
            }
            Btn::A => {
                s.pad_down = Some(s.cur);
                s.cur
            }
            Btn::X => key(OskKey::Backspace),
            Btn::L1 => key(OskKey::Left),
            Btn::R1 => key(OskKey::Right),
            Btn::Y => key(OskKey::Space),
            Btn::L2 => key(OskKey::Shift),
            Btn::R2 | Btn::Start => key(OskKey::Enter),
            Btn::Select => key(OskKey::Lang),
            _ => return Vec::new(),
        };
        self.tap(pressed)
    }

    pub fn release(&mut self, b: Btn) {
        if b == Btn::A {
            self.0.pad_down = None;
        }
    }

    /// A key, by the pad or a finger.
    pub fn tap(&mut self, key: (usize, usize)) -> Vec<Typed> {
        let (mut out, done) = self.0.press_key(key);
        keys::set_last_layout(self.0.layout);
        if done {
            out.push(Typed::Key(Special::Return, 0));
        }
        out
    }

    /// A finger on a key (lit), or off.
    pub fn touching(&mut self, key: Option<(usize, usize)>) {
        self.0.pad_used = false;
        self.0.pad_down = key;
    }

    pub fn key_at(&self, at: egui::Pos2) -> Option<(usize, usize)> {
        self.0.geo().key_at(at)
    }

    /// Its top on a screen so big.
    pub fn top(&mut self, screen: (f32, f32)) -> f32 {
        self.0.screen = screen;
        self.0.geo().o.y
    }

    /// Drawn at the bottom of what `ui` is, `screen` big.
    pub fn draw(&mut self, ui: &mut egui::Ui, screen: (f32, f32)) {
        self.0.screen = screen;
        let w = fit(ui, &self.0);
        self.0.widths = w;
        draw(ui, &self.0);
    }
}

/// Where the middle of its top bar is on a screen this size (for tests).
pub fn bar_point(screen: (f32, f32)) -> (f32, f32) {
    let cfg = Config::load();
    let s = Shown {
        output: String::new(),
        screen,
        width: cfg.osk_width.clamp(MIN_W, MAX_W),
        x: cfg.osk_x.clamp(0.0, 1.0),
        y: cfg.osk_y.clamp(0.0, 1.0),
        blur: false,
        theme: String::new(),
        hints: false,
        snap: String::new(),
        grid: 3,
        grid_rows: 3,
        widths: base_widths(),
        slide: None,
        layout: 0,
        shift: false,
        caps: false,
        ctrl: false,
        alt: false,
        cur: (0, 0),
        pad_used: false,
        moving: false,
        held: None,
        pad_down: None,
        touch: None,
        prev: None,
        auto: false,
        own: false,
        fixed: false,
    };
    let g = s.geo();
    (g.o.x + g.w * 0.3, g.o.y + g.bar * 0.5)
}

/// Where its ✕ is on a screen this size (for tests).
pub fn close_point(screen: (f32, f32)) -> (f32, f32) {
    let (bx, by) = bar_point(screen);
    let w = Config::load().osk_width.clamp(MIN_W, MAX_W) * screen.0;
    let g = Geo::new(w, base_widths());
    let left = bx - w * 0.3;
    let c = g.close().center();
    (left + c.x, by - g.bar * 0.5 + c.y)
}

/// The pad button that does a key, as on the pad: (words, colour, round).
fn badge(k: OskKey) -> Option<(&'static str, Color32, bool)> {
    let grey = Color32::from_gray(90);
    Some(match k {
        OskKey::Backspace => ("X", Color32::from_rgb(60, 130, 240), true),
        OskKey::Space => ("Y", Color32::from_rgb(235, 185, 30), true),
        OskKey::Ok => ("B", Color32::from_rgb(225, 65, 65), true),
        OskKey::Shift => ("LT", grey, false),
        OskKey::Enter => ("RT", grey, false),
        OskKey::Left => ("LB", grey, false),
        OskKey::Right => ("RB", grey, false),
        OskKey::Lang => ("View", grey, false),
        _ => return None,
    })
}

/// A pad button, drawn in `r`.
fn draw_badge(p: &egui::Painter, r: Rect, (words, col, round): (&str, Color32, bool)) {
    let h = r.height();
    p.rect_filled(r, h / 2.0, col);
    let size = if round { 0.72 } else { 0.6 };
    p.text(r.center(), egui::Align2::CENTER_CENTER, words, FontId::proportional(h * size), Color32::WHITE);
}

impl TouchHandler for Osk {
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
            self.dirty = true;
        }
    }
}

impl PointerHandler for Osk {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        const BTN_LEFT: u32 = 0x110;
        for e in events {
            if self.layer.as_ref().is_none_or(|l| *l.wl_surface() != e.surface) {
                continue;
            }
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Press { button: BTN_LEFT, .. } => self.touch_down(MOUSE, x, y),
                PointerEventKind::Motion { .. } => self.touch_move(MOUSE, x, y),
                PointerEventKind::Release { button: BTN_LEFT, .. } => self.touch_up(MOUSE),
                _ => {}
            }
        }
    }
}

impl SeatHandler for Osk {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.vk.is_none()
            && let Some(m) = &self.vkm
        {
            self.vk = Some(Vk::new(m, &seat, qh));
            log::debug!("osk: virtual keyboard on a seat");
        }
    }
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        // Seats there from the start come only through their capabilities.
        if self.vk.is_none()
            && let Some(m) = &self.vkm
        {
            self.vk = Some(Vk::new(m, &seat, qh));
            log::debug!("osk: virtual keyboard on a seat");
        }
        if self.im.is_none()
            && let Some(m) = &self.imm
        {
            self.im = Some(m.get_input_method(&seat, qh, ()));
        }
        if cap == Capability::Touch && self.touch_dev.is_none() {
            self.touch_dev = self.seats.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Touch
            && let Some(t) = self.touch_dev.take()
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

impl CompositorHandler for Osk {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        self.scale = factor.max(1);
        surface.set_buffer_scale(self.scale);
        if let Some(win) = &self.egl_window {
            win.resize(self.size.0 as i32 * self.scale, self.size.1 as i32 * self.scale, 0, 0);
        }
        self.dirty = true;
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Osk {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Osk {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.close(true);
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        self.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if let Some(s) = &mut self.shown {
            s.screen = (self.size.0 as f32, self.size.1 as f32);
        }
        let (pw, ph) = (self.size.0 as i32 * self.scale, self.size.1 as i32 * self.scale);
        match &self.egl_window {
            Some(win) => win.resize(pw, ph, 0, 0),
            None => {
                let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), pw, ph) else { return };
                let surf = unsafe {
                    self.gl.egl.create_window_surface(
                        self.gl.display,
                        self.gl.config,
                        win.ptr() as egl::NativeWindowType,
                        None,
                    )
                };
                let Ok(surf) = surf else { return };
                self.egl_window = Some(win);
                self.egl_surface = Some(surf);
                let _ = self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context));
                let _ = self.gl.egl.swap_interval(self.gl.display, 0);
                layer.wl_surface().set_buffer_scale(self.scale);
            }
        }
        // Opened after the fingers' circles: they go over it again.
        if !std::mem::replace(&mut self.configured, true) {
            crate::pad::raise_fingers();
        }
        self.place();
    }
}

impl ProvidesRegistryState for Osk {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Osk);
delegate_output!(Osk);
delegate_seat!(Osk);
delegate_touch!(Osk);
delegate_pointer!(Osk);
delegate_layer!(Osk);
delegate_registry!(Osk);
delegate_noop!(Osk: ZwpVirtualKeyboardManagerV1);
delegate_noop!(Osk: ZwpInputMethodManagerV2);

impl wayland_client::Dispatch<ZwpInputMethodV2, ()> for Osk {
    fn event(
        o: &mut Self,
        im: &ZwpInputMethodV2,
        ev: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_input_method_v2::Event;
        match ev {
            Event::Activate => o.field.pending = true,
            Event::Deactivate => o.field.pending = false,
            Event::Done => {
                if o.field.pending != o.field.on {
                    log::debug!("osk: text field {}", if o.field.pending { "focused" } else { "left" });
                    o.field.on = o.field.pending;
                    o.field.since = Instant::now();
                    o.field.asked = false;
                }
            }
            Event::Unavailable => {
                // Another input method (IBus, fcitx…) has the seat.
                log::warn!("osk: another input method is running: no showing by itself");
                im.destroy();
                o.im = None;
            }
            _ => {}
        }
    }
}
delegate_noop!(Osk: ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    #[test]
    fn a_variable_font_s_style_is_not_its_face() {
        assert_eq!(super::face("1"), (1, false));
        assert_eq!(super::face("262145"), (1, true));
        assert_eq!(super::face(""), (0, false));
    }
}
