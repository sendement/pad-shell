//! The apps menu of the PC profile: the programs installed, the most used
//! first, a field to find one by its name. It looks like one of the known
//! menus (`STYLES`): it is for the mouse and the keyboard, so it takes the
//! keyboard while open, and a click away closes it.

use crate::swipes::{ENOUGH, Hold};
use crate::apps::{self, App, KINDS};
use crate::icons::Textures;
use crate::stick::{Around, At, Seat};
use crate::switcher::{Gl, init_egl};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use khronos_egl as egl;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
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
use std::collections::HashMap;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

/// The looks: id, name.
pub const STYLES: [(&str, &str); 6] = [
    ("win11", "Windows 11"),
    ("win10", "Windows 10"),
    ("win7", "Windows 7"),
    ("kde", "KDE Plasma"),
    ("ubuntu", "Ubuntu"),
    ("spotlight", "Строка поиска"),
];

#[derive(Debug, Clone)]
pub struct Open {
    pub output: String,
    pub ui: f32,
}

#[derive(Debug)]
pub enum Cmd {
    /// The virtual finger hovers over it.
    Hover(crate::hover::Hover),
    /// Open on this monitor, or close if open.
    Toggle(Open),
    Close,
    /// Fingers on the touchpad bring it out or fold it back: so much more of
    /// the way; none: off.
    Grow(Option<f32>),
    /// From the shell's keyboard, up for the field.
    Typed(crate::osk::Typed),
    /// That keyboard went.
    Untype,
    /// A button of the pad, the shell's while the menu is open.
    Input(crate::chord::Btn, bool),
    /// Drawn again (the magnifier wants its picture).
    Redraw,
    /// The programs read (and again with their pictures).
    Loaded(Vec<App>),
    /// The default programs (browser, files, terminal…), by id: they fill
    /// the pinned tiles before anything is used much.
    Usual(Vec<String>),
}

#[derive(Debug)]
pub enum Reply {
    /// The shell's keyboard wanted for the field, or no more.
    Keyboard(bool),
    /// It is open, or no more.
    Open(bool),
}

/// The menu's, for those who need it shut (a card tapped open).
static TO: std::sync::Mutex<Option<channel::Sender<Cmd>>> = std::sync::Mutex::new(None);
static OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Is the menu out (or coming out)?
pub fn open() -> bool {
    OPEN.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn close() {
    if let Some(t) = &*TO.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = t.send(Cmd::Close);
    }
}

pub fn spawn(to: tokio::sync::mpsc::UnboundedSender<Reply>) -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    *TO.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx.clone());
    {
        let tx = tx.clone();
        crate::hover::sink(&["pad-shell-start"], move |h| {
            let _ = tx.send(Cmd::Hover(h));
        });
    }
    let me = tx.clone();
    std::thread::Builder::new().name("start".into()).spawn(move || {
        if let Err(e) = run(rx, me, to) {
            log::error!("apps menu: {e:#}");
        }
    })?;
    Ok(tx)
}

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);
const ACCENT: Color32 = Color32::from_rgb(70, 120, 220);
const LIGHT: Color32 = Color32::from_rgb(140, 175, 245);
const SLIDE: f32 = 0.16;
/// The menu's corners, as the control panel's (the theme scales both).
const ROUND: f32 = 22.0;
/// A darker part of the back reaches its colour so far from the dock bar.
const FADE: f32 = 56.0;
/// Read the programs again after so long.
const STALE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    Top,
    List,
    Tiles,
}

/// What can be pointed at and chosen.
#[derive(Debug, Clone, PartialEq)]
enum Key {
    /// A program, and which of the menu's lists it is in: the same one may
    /// be in several, and only one of them is chosen.
    App(usize, Place),
    All,
    Back,
    Kind(usize),
    Power,
    Place(usize),
    /// The search field, and the keyboard's button in it.
    Field,
    Keys,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum View {
    Home,
    All,
    Kind(usize),
}

/// Folders the Windows 7 menu has on its right.
const PLACES: [(&str, &str); 6] = [
    ("", "Домашняя папка"),
    ("DOCUMENTS", "Документы"),
    ("PICTURES", "Изображения"),
    ("MUSIC", "Музыка"),
    ("VIDEOS", "Видео"),
    ("DOWNLOAD", "Загрузки"),
];

struct Shown {
    output: String,
    ui: f32,
    /// The same without the menu's own size.
    base: f32,
    style: String,
    /// At most this part of the room there is.
    height: f32,
    top_n: usize,
    bottom: bool,
    query: String,
    view: View,
    /// Chosen by the keys (drawn framed), and under the mouse.
    focus: Option<Key>,
    hover: Option<Key>,
    /// The focus moved by a key: its line is to be brought in sight.
    chase: bool,
    scroll: f32,
    counts: HashMap<String, (u32, u64)>,
    since: Instant,
    closing: Option<Instant>,
    /// Fingers on the touchpad hold it, and how far they went past the end;
    /// how far out it is drawn, and was when let go.
    grow: Option<(Hold, f32)>,
    k_now: f32,
    k_from: f32,
    hits: Vec<(Rect, Key)>,
    /// The menu itself: a click outside closes it.
    body: Rect,
    /// Where the list scrolls, and all that is in it, out of sight too.
    list: Rect,
    rows: Vec<(Rect, Key)>,
    press: Option<Key>,
    /// Where the field is; the shell's keyboard up for it.
    field_at: Rect,
    keys: bool,
    /// The last press was a finger's (the keyboard comes up by itself).
    touched: bool,
    /// A finger (or the held button) dragging, and the list's run after it.
    drag: Option<Drag>,
    pop: Option<Pop>,
    fling: f32,
    stepped: Instant,
}

impl Shown {
    /// How much of it is out, 1 = all.
    fn k(&self) -> f32 {
        let part = |t: Instant| (t.elapsed().as_secs_f32() / SLIDE).min(1.0);
        let ease = |x: f32| 1.0 - (1.0 - x).powi(3);
        match (self.closing, &self.grow) {
            (Some(t), _) => self.k_from * ease(1.0 - part(t)),
            (None, Some(_)) => self.k_now,
            (None, None) => self.k_from + (1.0 - self.k_from) * ease(part(self.since)),
        }
    }
}

/// What can be done with a program: by the right button, a finger held on
/// it, or View on the pad.
struct Pop {
    app: App,
    pinned: bool,
    at: Pos2,
    /// Chosen by the keys or under the mouse.
    on: Option<usize>,
    rows: Vec<Rect>,
    body: Rect,
}

struct Drag {
    since: Instant,
    start: Pos2,
    at: Pos2,
    scroll0: f32,
    /// Further than a tap goes.
    moved: bool,
    in_list: bool,
    /// The list's speed, points a second.
    speed: f32,
    when: Instant,
}

/// A finger held still so long asks for the program's menu.
const LONG: Duration = Duration::from_millis(450);
/// Further than this, a press is a drag.
const TAP: f32 = 10.0;
/// So far sideways is a swipe.
const SWIPE: f32 = 90.0;
/// So far towards the dock puts the menu away.
const AWAY: f32 = 110.0;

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

struct Start {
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
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    pics: Textures,
    surf: Option<Surf>,
    shown: Option<Shown>,
    apps: Vec<App>,
    usual: Vec<String>,
    read_at: Option<Instant>,
    me: channel::Sender<Cmd>,
    to: tokio::sync::mpsc::UnboundedSender<Reply>,
    mods: Modifiers,
    dirty: bool,
}

fn run(rx: channel::Channel<Cmd>, me: channel::Sender<Cmd>, to: tokio::sync::mpsc::UnboundedSender<Reply>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Start>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let mut s = Start {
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
        painter: egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok(),
        gl,
        ctx: crate::osk::fonted(),
        pics: Textures::default(),
        surf: None,
        shown: None,
        apps: Vec::new(),
        usual: Vec::new(),
        read_at: None,
        me,
        to,
        mods: Modifiers::default(),
        dirty: false,
    };
    let again = s.me.clone();
    crate::peek::register(move || {
        let _ = again.send(Cmd::Redraw);
    });
    let mut event_loop = EventLoop::<Start>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, s: &mut Start| {
            if let channel::Event::Msg(cmd) = ev {
                s.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    loop {
        let wait = if s.moving() { Some(Duration::from_millis(4)) } else { s.holding() };
        event_loop.dispatch(wait, &mut s)?;
        s.step();
        s.render(&qh);
        let _ = conn.flush();
    }
}

impl Start {
    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Start>) {
        self.dirty = true;
        match cmd {
            Cmd::Hover(h) => self.hovered(h),
            Cmd::Toggle(_) if self.shown.as_ref().is_some_and(|s| s.closing.is_none()) => self.close(),
            Cmd::Toggle(o) => self.open(o, qh),
            Cmd::Close => self.close(),
            Cmd::Grow(d) => self.grow(d),
            Cmd::Typed(t) => self.typed(t),
            Cmd::Input(b, true) => self.button(b),
            Cmd::Input(..) | Cmd::Redraw => {}
            Cmd::Untype => {
                if let Some(s) = &mut self.shown {
                    s.keys = false;
                }
            }
            Cmd::Loaded(a) => self.apps = a,
            Cmd::Usual(u) => self.usual = u,
        }
    }

    fn open(&mut self, o: Open, qh: &QueueHandle<Start>) {
        let cfg = crate::config::Config::load();
        if self.read_at.is_none_or(|t| t.elapsed() > STALE) {
            self.read_at = Some(Instant::now());
            let me = self.me.clone();
            std::thread::spawn(move || {
                let mut all = apps::all();
                let _ = me.send(Cmd::Loaded(all.clone()));
                let _ = me.send(Cmd::Usual(crate::defaults::usual(&all)));
                apps::pictures(&mut all, 64);
                let _ = me.send(Cmd::Loaded(all));
            });
        }
        self.drop_surf();
        let out = self.outputs.outputs().find(|w| self.outputs.info(w).and_then(|i| i.name.clone()).as_deref() == Some(o.output.as_str()));
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, surface.clone(), Layer::Overlay, Some("pad-shell-start"), out.as_ref());
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, 0);
        // All of the monitor; the docks keep their clicks (`render`).
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        let viewport = if frac.is_some() { self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ())) } else { None };
        layer.commit();
        self.surf = Some(Surf { layer, viewport, frac, win: None, egl: None, size: (0, 0), scale: 1.0, ready: false, pending: false });
        self.shown = Some(Shown {
            output: o.output.clone(),
            ui: (crate::screen::named(&o.output).map_or(o.ui, |m| m.ui(&cfg, "start_size")) * cfg.size_of("start_size").clamp(0.5, 2.0)).max(0.1),
            base: o.ui.max(0.1),
            style: if STYLES.iter().any(|s| s.0 == cfg.start_style) { cfg.start_style } else { "win11".into() },
            height: cfg.start_height.clamp(0.3, 1.0),
            top_n: cfg.start_top.clamp(4, 24) as usize,
            bottom: cfg.bar_edge == "bottom",
            query: String::new(),
            view: View::Home,
            focus: None,
            hover: None,
            chase: false,
            scroll: 0.0,
            counts: apps::counts(),
            since: Instant::now(),
            closing: None,
            grow: None,
            k_now: 0.0,
            k_from: 0.0,
            hits: Vec::new(),
            body: Rect::NOTHING,
            list: Rect::NOTHING,
            rows: Vec::new(),
            press: None,
            field_at: Rect::NOTHING,
            keys: false,
            touched: false,
            drag: None,
            pop: None,
            fling: 0.0,
            stepped: Instant::now(),
        });
        crate::sfx::play(crate::sfx::Sound::MenuIn);
        let _ = self.to.send(Reply::Open(true));
        // A card out would be under it, or over it: it goes.
        OPEN.store(true, std::sync::atomic::Ordering::Relaxed);
        crate::popup::send(crate::popup::Cmd::Hide);
    }

    /// The pad's: arrows go about, A chooses, B back and out, Y types.
    fn button(&mut self, b: crate::chord::Btn) {
        use crate::chord::Btn;
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() {
            return;
        }
        let step = (b == Btn::Down) as i32 - (b == Btn::Up) as i32;
        if self.pop_key(step, b == Btn::A, matches!(b, Btn::B | Btn::Select | Btn::Start)) {
            return;
        }
        let Some(s) = &mut self.shown else { return };
        if b == Btn::Select {
            if let Some(k) = s.focus.clone().or_else(|| first_found(s, &self.apps))
                && let Some(r) = s.hits.iter().find(|h| h.1 == k).map(|h| h.0)
            {
                self.pop(k, r.center());
                self.pop_key(1, false, false);
            }
            return;
        }
        let dir = match b {
            Btn::Up => (0.0, -1.0),
            Btn::Down => (0.0, 1.0),
            Btn::Left => (-1.0, 0.0),
            Btn::Right => (1.0, 0.0),
            Btn::L1 | Btn::R1 => {
                leap(s, b == Btn::L1, &self.apps);
                s.chase = true;
                return crate::sfx::play(crate::sfx::Sound::Navigate);
            }
            Btn::A => {
                match s.focus.clone().or_else(|| first_found(s, &self.apps)) {
                    Some(k) => self.choose(k),
                    // Nothing chosen yet: something to start from.
                    None => walk(s, (0.0, 0.0), None, &self.apps),
                }
                return;
            }
            Btn::Y => return self.choose(Key::Keys),
            Btn::X if !s.query.is_empty() => {
                s.query.pop();
                return;
            }
            Btn::B if !s.query.is_empty() => {
                s.query.clear();
                (s.focus, s.scroll) = (None, 0.0);
                return;
            }
            Btn::B if s.view != View::Home => return to(s, View::Home),
            Btn::B | Btn::Start => return self.close(),
            _ => return,
        };
        walk(s, dir, None, &self.apps);
        s.chase = true;
        crate::sfx::play(crate::sfx::Sound::Navigate);
    }

    fn close(&mut self) {
        if let Some(s) = &mut self.shown
            && s.closing.is_none()
        {
            s.k_from = s.k();
            s.grow = None;
            s.closing = Some(Instant::now());
            OPEN.store(false, std::sync::atomic::Ordering::Relaxed);
            let _ = self.to.send(Reply::Open(false));
            crate::sfx::play(crate::sfx::Sound::MenuOut);
            if std::mem::take(&mut s.keys) {
                let _ = self.to.send(Reply::Keyboard(false));
            }
            // The keyboard back to the windows at once.
            if let Some(f) = &self.surf {
                f.layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                f.layer.commit();
            }
        }
        self.dirty = true;
    }

    /// Fingers on the touchpad bring it out or fold it back.
    fn grow(&mut self, d: Option<f32>) {
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() {
            return;
        }
        let Some(d) = d else {
            let k = s.k();
            let Some((h, _)) = s.grow.take() else { return };
            (s.k_from, s.since) = (k, Instant::now());
            if !h.stays() {
                self.close();
            }
            return;
        };
        let from = s.k();
        if s.grow.is_none() {
            s.k_now = from;
        }
        let (h, past) = s.grow.get_or_insert_with(|| (Hold::new(from, 0.0), 0.0));
        h.go(d);
        *past += d;
        // Out already, and once more the same way: it goes, as by its key.
        if h.from >= 1.0 && *past > ENOUGH {
            self.close();
        }
    }

    fn drop_surf(&mut self) {
        crate::peek::gone("pad-shell-start");
        crate::stick::leave("start");
        let Some(mut s) = self.surf.take() else { return };
        crate::glass::gone_all("start");
        OPEN.store(false, std::sync::atomic::Ordering::Relaxed);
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

    /// Till a finger held on a program asks for its menu.
    fn holding(&self) -> Option<Duration> {
        let s = self.shown.as_ref().filter(|s| s.touched && s.pop.is_none() && matches!(s.press, Some(Key::App(..))))?;
        let d = s.drag.as_ref().filter(|d| !d.moved)?;
        Some(LONG.saturating_sub(d.since.elapsed()))
    }

    /// The menu of a program, from `at`.
    fn pop(&mut self, k: Key, at: Pos2) {
        let Key::App(i, _) = k else { return };
        let (Some(s), Some(a)) = (&mut self.shown, self.apps.get(i)) else { return };
        let pinned = crate::dash::pinned(&a.id);
        s.pop = Some(Pop { app: a.clone(), pinned, at, on: None, rows: Vec::new(), body: Rect::NOTHING });
        (s.press, s.drag, s.fling) = (None, None, 0.0);
        crate::sfx::play(crate::sfx::Sound::Into);
        self.dirty = true;
    }

    /// Its row chosen: open, or to the dock and off it.
    fn pop_do(&mut self, row: usize) {
        let Some(p) = self.shown.as_mut().and_then(|s| s.pop.take()) else { return };
        self.dirty = true;
        if row == 0 {
            std::thread::spawn(move || apps::launch(&p.app));
            crate::sfx::play(crate::sfx::Sound::Activate);
            self.close();
        } else {
            std::thread::spawn(move || crate::dash::pin(&p.app.id, !p.pinned));
            crate::sfx::play(crate::sfx::Sound::ToggleOn);
        }
    }

    /// The keys' and the pad's way about it; false: there is none.
    fn pop_key(&mut self, step: i32, choose: bool, away: bool) -> bool {
        let Some(p) = self.shown.as_mut().and_then(|s| s.pop.as_mut()) else { return false };
        self.dirty = true;
        if choose {
            let row = p.on.unwrap_or(0);
            self.pop_do(row);
        } else if away {
            if let Some(s) = &mut self.shown {
                s.pop = None;
            }
        } else if step != 0 {
            p.on = Some(p.on.map_or(0, |i| (i as i32 + step).rem_euclid(POP.len() as i32) as usize));
        }
        true
    }

    fn moving(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.closing.is_some() || s.grow.is_some() || s.since.elapsed().as_secs_f32() < SLIDE || s.fling != 0.0)
    }

    fn step(&mut self) {
        if self.holding().is_some_and(|d| d.is_zero())
            && let Some((k, at)) = self.shown.as_ref().and_then(|s| Some((s.press.clone()?, s.drag.as_ref()?.at)))
        {
            self.pop(k, at);
        }
        if self.moving() {
            self.dirty = true;
        }
        if let Some(s) = &mut self.shown {
            let dt = s.stepped.elapsed().as_secs_f32().min(0.05);
            s.stepped = Instant::now();
            if let Some((h, _)) = &s.grow {
                s.k_now += (h.at() - s.k_now) * (1.0 - (-dt * 30.0).exp());
            }
            if s.fling != 0.0 {
                let before = s.scroll;
                s.scroll += s.fling * dt;
                s.fling *= (-3.5 * dt).exp();
                // Slow, or stopped at an end (the drawing keeps it in).
                if s.fling.abs() < 30.0 || (s.scroll - before).abs() < 0.01 {
                    s.fling = 0.0;
                }
            }
        }
        if self.shown.as_ref().is_some_and(|s| s.closing.is_some_and(|t| t.elapsed().as_secs_f32() >= SLIDE)) {
            self.shown = None;
            self.drop_surf();
        }
    }

    /// It: start the program, go to the list, the folder…
    fn choose(&mut self, k: Key) {
        let Some(s) = &mut self.shown else { return };
        match k {
            Key::App(i, _) => {
                if let Some(a) = self.apps.get(i) {
                    let a = a.clone();
                    std::thread::spawn(move || apps::launch(&a));
                    crate::sfx::play(crate::sfx::Sound::Activate);
                }
                self.close();
            }
            Key::All => to(s, View::All),
            Key::Back => to(s, View::Home),
            Key::Kind(k) => to(s, View::Kind(k)),
            Key::Power => {
                crate::actions::ask(crate::chord::Action::PowerMenu);
                self.close();
            }
            Key::Field => {
                // A finger or the pad: no keyboard at hand, most likely.
                if !s.keys && (s.touched || crate::pad::used_ago() < Duration::from_secs(20)) && !crate::devices::at_keys() {
                    s.keys = true;
                    let _ = self.to.send(Reply::Keyboard(true));
                }
            }
            Key::Keys => {
                s.keys = !s.keys;
                let _ = self.to.send(Reply::Keyboard(s.keys));
            }
            Key::Place(i) => {
                let path = place(i);
                let cmd = format!("gio open '{}'", path.to_string_lossy().replace('\'', "'\\''"));
                std::thread::spawn(move || {
                    let _ = crate::hypr::request_blocking(&format!("dispatch hl.dsp.exec_cmd({})", crate::hypr::lua_str(&cmd)));
                });
                self.close();
            }
        }
        self.dirty = true;
    }

    /// From the shell's keyboard.
    fn typed(&mut self, t: crate::osk::Typed) {
        use crate::osk::{Typed, vk::Special};
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() {
            return;
        }
        self.dirty = true;
        match t {
            Typed::Text(t, 0) => {
                s.query.extend(t.chars().filter(|c| !c.is_control()));
                s.focus = None;
                s.scroll = 0.0;
            }
            Typed::Text(..) => {}
            Typed::Key(Special::BackSpace, _) => {
                s.query.pop();
                s.focus = None;
                s.scroll = 0.0;
            }
            Typed::Key(Special::Return, _) => {
                if let Some(k) = s.focus.clone().filter(|k| !matches!(k, Key::Field | Key::Keys)).or_else(|| first_found(s, &self.apps)) {
                    self.choose(k);
                }
            }
            Typed::Key(Special::Escape, _) => self.close(),
            Typed::Key(k, _) => {
                let dir = match k {
                    Special::Up => (0.0, -1.0),
                    Special::Down => (0.0, 1.0),
                    Special::Left => (-1.0, 0.0),
                    Special::Right => (1.0, 0.0),
                    _ => (0.0, 0.0),
                };
                walk(s, dir, (k == Special::Tab).then_some(false), &self.apps);
                s.chase = true;
            }
        }
    }

    /// A real keyboard's.
    fn key(&mut self, e: &KeyEvent) {
        let Some(s) = &mut self.shown else { return };
        s.touched = false;
        if s.closing.is_some() {
            return;
        }
        self.dirty = true;
        let step = (e.keysym == Keysym::Down) as i32 - (e.keysym == Keysym::Up) as i32;
        let enter = matches!(e.keysym, Keysym::Return | Keysym::KP_Enter);
        if self.pop_key(step, enter, e.keysym == Keysym::Escape) {
            return;
        }
        let Some(s) = &mut self.shown else { return };
        match e.keysym {
            Keysym::Escape if !s.query.is_empty() => {
                s.query.clear();
                s.focus = None;
                s.scroll = 0.0;
            }
            Keysym::Escape | Keysym::Super_L | Keysym::Super_R => self.close(),
            // As the pad's View and the mouse's right button.
            Keysym::Menu => self.button(crate::chord::Btn::Select),
            Keysym::F10 if self.mods.shift => self.button(crate::chord::Btn::Select),
            Keysym::Return | Keysym::KP_Enter => {
                if let Some(k) = s.focus.clone().or_else(|| first_found(s, &self.apps)) {
                    self.choose(k);
                }
            }
            Keysym::BackSpace => {
                s.query.pop();
                s.focus = None;
                s.scroll = 0.0;
            }
            Keysym::Up | Keysym::Down | Keysym::Left | Keysym::Right | Keysym::Tab | Keysym::ISO_Left_Tab => {
                let back = e.keysym == Keysym::ISO_Left_Tab || (e.keysym == Keysym::Tab && self.mods.shift);
                let dir = match e.keysym {
                    Keysym::Up => (0.0, -1.0),
                    Keysym::Down => (0.0, 1.0),
                    Keysym::Left => (-1.0, 0.0),
                    Keysym::Right => (1.0, 0.0),
                    _ if back => (0.0, 0.0),
                    _ => (0.0, 0.0),
                };
                walk(s, dir, matches!(e.keysym, Keysym::Tab | Keysym::ISO_Left_Tab).then_some(back), &self.apps);
                s.chase = true;
            }
            _ if self.mods.ctrl || self.mods.alt || self.mods.logo => {}
            _ => {
                if let Some(t) = e.utf8.as_deref().filter(|t| !t.is_empty() && !t.chars().any(char::is_control)) {
                    s.query.push_str(t);
                    s.focus = None;
                    s.scroll = 0.0;
                }
            }
        }
    }

    fn render(&mut self, qh: &QueueHandle<Start>) {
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
        let (w, h) = f.size;
        let ui = s.ui;
        let ppp = f.scale as f32 * ui;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32 / ui, h as f32 / ui))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        self.pics.turn();
        let (pics, apps, usual) = (&mut self.pics, &self.apps, &self.usual);
        let (mut out, backs) = crate::glass::record(|| {
            self.ctx.run_ui(raw, |u| {
                let p = u.painter().clone();
                draw(&p, pics, s, apps, usual, u.max_rect());
            })
        });
        crate::glass::put("start", &s.output, ui, backs);
        crate::theme::reshape(&mut out.shapes);
        crate::emoji::dress(&self.ctx, &mut out);
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
        let px = [(w as f64 * f.scale).round() as u32, (h as f64 * f.scale).round() as u32];
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0; 4]);
            p.paint_and_update_textures(px, ppp, &prims, &mut out.textures_delta);
        }
        crate::peek::publish("pad-shell-start", &s.output, &self.gl.gl, px, f.scale as f32);
        let wl = f.layer.wl_surface().clone();
        if let Ok(r) = Region::new(&self.compositor) {
            let size = vec2(w as f32, h as f32);
            r.add(0, 0, w as i32, h as i32);
            let mut ops = vec![(true, [0, 0, w as i32, h as i32])];
            for q in Around::of(&s.output, size, 1.0).taken(size) {
                let q = [q.left().ceil() as i32, q.top().ceil() as i32, q.width() as i32, q.height() as i32];
                r.subtract(q[0], q[1], q[2], q[3]);
                ops.push((false, q));
            }
            wl.set_input_region(Some(r.wl_region()));
            crate::hover::region("pad-shell-start", &s.output, ops);
        }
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

    /// Points of the menu at surface coordinates.
    fn at(&self, p: (f64, f64)) -> Pos2 {
        let ui = self.shown.as_ref().map_or(1.0, |s| s.ui);
        pos2(p.0 as f32 / ui, p.1 as f32 / ui)
    }

    fn hit(&self, at: Pos2) -> Option<Key> {
        let s = self.shown.as_ref()?;
        s.hits.iter().rev().find(|h| h.0.contains(at) && (!s.list.contains(h.0.center()) || s.list.contains(at))).map(|h| h.1.clone())
    }

    fn down(&mut self, at: Pos2) {
        let k = self.hit(at);
        let Some(s) = &mut self.shown else { return };
        if s.closing.is_some() {
            return;
        }
        if let Some(p) = &s.pop {
            let row = p.rows.iter().position(|r| r.contains(at));
            if row.is_none() && !p.body.contains(at) {
                s.pop = None;
            }
            self.dirty = true;
            if let Some(i) = row {
                self.pop_do(i);
            }
            return;
        }
        if k.is_none() && !s.body.contains(at) {
            self.close();
            return;
        }
        s.press = k;
        s.fling = 0.0;
        s.drag = Some(Drag { since: Instant::now(), start: at, at, scroll0: s.scroll, moved: false, in_list: s.list.contains(at), speed: 0.0, when: Instant::now() });
    }

    /// The finger (or the held button) moved.
    fn drag_to(&mut self, at: Pos2) {
        let Some(s) = &mut self.shown else { return };
        let Some(d) = &mut s.drag else { return };
        let gone = at - d.start;
        if !d.moved && gone.length() > TAP {
            d.moved = true;
            s.press = None;
            s.hover = None;
        }
        if d.moved && d.in_list && gone.y.abs() >= gone.x.abs() * 0.7 {
            let dt = d.when.elapsed().as_secs_f32().max(0.004);
            let now = -(at.y - d.at.y) / dt;
            d.speed = d.speed * 0.6 + now * 0.4;
            s.scroll = d.scroll0 - gone.y;
            self.dirty = true;
        }
        d.at = at;
        d.when = Instant::now();
    }

    fn up(&mut self, at: Pos2) {
        let k = self.hit(at);
        let Some(s) = &mut self.shown else { return };
        let drag = s.drag.take();
        if let Some(d) = drag.filter(|d| d.moved) {
            s.press = None;
            let gone = d.at - d.start;
            // Towards the dock: away with it.
            let home = if s.bottom { gone.y } else { -gone.y };
            if gone.x.abs() > SWIPE && gone.x.abs() > gone.y.abs() * 2.0 {
                self.swipe(gone.x < 0.0);
            } else if d.in_list {
                // Still for a moment before letting go: no run.
                if d.when.elapsed() < Duration::from_millis(80) {
                    s.fling = d.speed.clamp(-6000.0, 6000.0);
                }
            } else if home > AWAY && home > gone.x.abs() * 2.0 {
                self.close();
            }
            self.dirty = true;
            return;
        }
        if let Some(k) = s.press.take().filter(|p| Some(p) == k.as_ref()) {
            self.choose(k);
        }
    }

    /// Sideways: to all of them and back (KDE: the next group).
    fn swipe(&mut self, left: bool) {
        let apps = &self.apps;
        let Some(s) = &mut self.shown else { return };
        if !s.query.is_empty() {
            return;
        }
        let next = match s.style.as_str() {
            "kde" => {
                // Favourites, all, then each group there are programs of.
                let mut ring = vec![View::Home, View::All];
                ring.extend((0..KINDS.len()).filter(|&n| apps.iter().any(|a| a.kind == KINDS[n].0)).map(View::Kind));
                let i = ring.iter().position(|v| *v == s.view).unwrap_or(0);
                let j = if left { (i + 1).min(ring.len() - 1) } else { i.saturating_sub(1) };
                ring[j]
            }
            "ubuntu" | "spotlight" => return,
            _ if left => View::All,
            _ => View::Home,
        };
        if next != s.view {
            to(s, next);
            crate::sfx::play(crate::sfx::Sound::Tab);
        }
        self.dirty = true;
    }
}

fn to(s: &mut Shown, v: View) {
    s.view = v;
    s.scroll = 0.0;
    s.focus = None;
    s.query.clear();
}

fn place(i: usize) -> std::path::PathBuf {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let (key, _) = PLACES[i.min(PLACES.len() - 1)];
    if key.is_empty() {
        return home;
    }
    std::process::Command::new("xdg-user-dir")
        .arg(key)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or(home)
}

/// What Enter starts with nothing chosen: the best of what was found.
fn first_found(s: &Shown, apps: &[App]) -> Option<Key> {
    if s.query.trim().is_empty() {
        return None;
    }
    apps::search(apps, &s.query).first().map(|&i| Key::App(i, Place::List))
}

/// The focus that way (or the next with Tab): the nearest thing there,
/// those in line first.
fn walk(s: &mut Shown, dir: (f32, f32), tab: Option<bool>, apps: &[App]) {
    // Typing goes to the field anyway: nothing to do on it.
    let seen: Vec<(Rect, Key)> = s.hits.iter().filter(|h| h.1 != Key::Field).cloned().collect();
    let now = s.focus.clone().or_else(|| first_found(s, apps));
    let next = now.and_then(|k| step(&seen, &s.rows, &k, dir, tab));
    // Not the power button, though it may be drawn first.
    let first = || seen.iter().find(|h| matches!(h.1, Key::App(..))).or(seen.first()).map(|h| h.1.clone());
    if let Some(k) = next.or_else(first) {
        s.focus = Some(k);
    }
}

/// From `now` that way, or to the next one (`tab`, its value: back). `seen`:
/// what is on the screen; `rows`: all of the list, which is gone through to
/// its end before it is left. The same one if there is nothing there, none if
/// `now` is nowhere.
fn step(seen: &[(Rect, Key)], rows: &[(Rect, Key)], now: &Key, dir: (f32, f32), tab: Option<bool>) -> Option<Key> {
    let row = rows.iter().position(|r| r.1 == *now);
    if let Some(back) = tab {
        // As drawn, the whole list where its first row in sight is.
        let mut all: Vec<&Key> = Vec::new();
        let mut listed = false;
        for (_, k) in seen {
            if !rows.iter().any(|r| r.1 == *k) {
                all.push(k);
            } else if !std::mem::replace(&mut listed, true) {
                all.extend(rows.iter().map(|r| &r.1));
            }
        }
        let (i, n) = (all.iter().position(|k| *k == now)?, all.len());
        return Some(all[if back { (i + n - 1) % n } else { (i + 1) % n }].clone());
    }
    let from = row.map(|i| rows[i].0).or_else(|| seen.iter().find(|h| h.1 == *now).map(|h| h.0))?;
    let nearest = |of: &[(Rect, Key)]| {
        of.iter()
            .filter_map(|(r, k)| {
                let d = r.center() - from.center();
                let along = d.x * dir.0 + d.y * dir.1;
                let side = (d.x * dir.1).abs() + (d.y * dir.0).abs();
                (along > 4.0).then_some((along + side * 2.0, k.clone()))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|b| b.1)
    };
    let within = if row.is_some() && dir.1 != 0.0 { nearest(rows) } else { None };
    Some(within.or_else(|| nearest(seen)).unwrap_or_else(|| now.clone()))
}

/// To the next part of the menu (the list, the tiles, the buttons), or back.
fn leap(s: &mut Shown, back: bool, apps: &[App]) {
    let Some(now) = s.focus.clone() else { return walk(s, (0.0, 0.0), None, apps) };
    let keys: Vec<Key> = s.hits.iter().map(|h| h.1.clone()).filter(|k| *k != Key::Field).collect();
    if let Some(k) = leap_to(&keys, &now, back) {
        s.focus = Some(k);
    }
}

fn leap_to(keys: &[Key], now: &Key, back: bool) -> Option<Key> {
    let same = |a: &Key, b: &Key| match (a, b) {
        (Key::App(_, a), Key::App(_, b)) => a == b,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    };
    // The first of each part, in the order drawn.
    let mut parts: Vec<&Key> = Vec::new();
    for k in keys {
        if !parts.iter().any(|p| same(p, k)) {
            parts.push(k);
        }
    }
    let i = parts.iter().position(|p| same(p, now))?;
    let n = parts.len();
    Some(parts[if back { (i + n - 1) % n } else { (i + 1) % n }].clone())
}

// ------------------------------------------------------------ drawing

/// The hits and the look of one frame.
struct Pen<'a> {
    p: Painter,
    pics: &'a mut Textures,
    hits: Vec<(Rect, Key)>,
    focus: Option<Key>,
    hover: Option<Key>,
    /// Text on a light back (the Windows 7 menu's left).
    light: bool,
    /// Where it sticks, if it does.
    seat: Option<Seat>,
}

impl Pen<'_> {
    fn fg(&self) -> Color32 {
        if self.light { Color32::from_rgb(30, 34, 44) } else { FG }
    }
    fn dim(&self) -> Color32 {
        if self.light { Color32::from_rgb(90, 96, 110) } else { DIM }
    }

    /// Something to choose: its frame when chosen or under the mouse.
    fn spot(&mut self, r: Rect, k: Key, round: f32) {
        let keyed = self.focus.as_ref() == Some(&k);
        if keyed || self.hover.as_ref() == Some(&k) {
            let c = if self.light { Color32::from_rgba_unmultiplied(70, 120, 220, 40) } else { Color32::from_white_alpha(20) };
            self.p.rect_filled(r, round, c);
        }
        if keyed {
            self.p.rect_stroke(r, round, Stroke::new(2.0, LIGHT), StrokeKind::Inside);
        }
        self.hits.push((r, k));
    }

    fn text(&self, at: Pos2, align: Align2, t: &str, size: f32, c: Color32, width: f32) -> Rect {
        let g = self.p.layout(t.to_owned(), FontId::proportional(size), c, f32::INFINITY);
        let t = if g.size().x > width && width > 10.0 { cut(&self.p, t, size, width) } else { t.to_owned() };
        self.p.text(at, align, t, FontId::proportional(size), c)
    }

    fn icon(&mut self, a: &App, c: Pos2, size: f32) {
        match &a.pic {
            Some(pic) => self.pics.paint(&self.p, pic, Rect::from_center_size(c, vec2(size, size))),
            None => {
                let r = Rect::from_center_size(c, vec2(size, size) * 0.86);
                self.p.rect_filled(r, size * 0.22, ACCENT.gamma_multiply(0.7));
                let first: String = a.name.chars().take(1).collect();
                self.p.text(c, Align2::CENTER_CENTER, first.to_uppercase(), FontId::proportional(size * 0.5), Color32::WHITE);
            }
        }
    }

    /// A program as an icon over its name.
    fn tile(&mut self, r: Rect, a: &App, i: usize, icon: f32) {
        self.spot(r, Key::App(i, Place::List), 12.0);
        self.icon(a, pos2(r.center().x, r.top() + 10.0 + icon / 2.0), icon);
        let fg = self.fg();
        self.text(pos2(r.center().x, r.top() + 18.0 + icon), Align2::CENTER_TOP, &a.name, 12.5, fg, r.width() - 8.0);
    }

    /// A program as a line: icon, name (and what it is).
    fn row(&mut self, r: Rect, a: &App, k: Key, icon: f32, more: bool) {
        self.spot(r, k, 10.0);
        self.icon(a, pos2(r.left() + 8.0 + icon / 2.0, r.center().y), icon);
        let x = r.left() + icon + 18.0;
        let (fg, dim) = (self.fg(), self.dim());
        let sub = if a.generic.is_empty() { &a.comment } else { &a.generic };
        if more && !sub.is_empty() && r.height() >= 40.0 {
            self.text(pos2(x, r.center().y - 9.0), Align2::LEFT_CENTER, &a.name, 14.0, fg, r.right() - x - 8.0);
            self.text(pos2(x, r.center().y + 10.0), Align2::LEFT_CENTER, sub, 11.5, dim, r.right() - x - 8.0);
        } else {
            self.text(pos2(x, r.center().y), Align2::LEFT_CENTER, &a.name, 14.0, fg, r.right() - x - 8.0);
        }
    }

    /// A button of words (an arrow after them, or not).
    fn button(&mut self, r: Rect, k: Key, words: &str, filled: bool) {
        if filled {
            self.p.rect_filled(r, 10.0, Color32::from_white_alpha(14));
        }
        self.spot(r, k, 10.0);
        let fg = self.fg();
        self.text(r.center(), Align2::CENTER_CENTER, words, 13.0, fg, r.width() - 8.0);
    }

    /// A part of the back in some of its corners (nw, ne, se, sw).
    fn part(&self, r: Rect, at: [u8; 4], c: Color32) {
        match &self.seat {
            Some(s) => {
                let (rad, mut r) = (s.rad(s.rect), crate::edge::snap(&self.p, r));
                // It comes up gradually from the dock bar, or there would be
                // a line along it.
                let near = if s.bottom { at[2] + at[3] } else { at[0] + at[1] };
                if s.on && near > 0 {
                    let (h, mut m) = (r.height().min(FADE), egui::Mesh::default());
                    let (edge, full) = if s.bottom { (r.bottom(), r.bottom() - h) } else { (r.top(), r.top() + h) };
                    for (y, c) in [(edge, Color32::TRANSPARENT), (full, c)] {
                        m.colored_vertex(pos2(r.left(), y), c);
                        m.colored_vertex(pos2(r.right(), y), c);
                    }
                    m.add_triangle(0, 1, 2);
                    m.add_triangle(1, 2, 3);
                    self.p.add(m);
                    if s.bottom { r.max.y = full } else { r.min.y = full }
                }
                if r.height() > 0.5 {
                    crate::edge::body(&self.p, r, std::array::from_fn(|i| rad[i] * at[i] as f32), c);
                }
            }
            None => {
                let [nw, ne, se, sw] = at.map(|v| v * ROUND as u8);
                self.p.rect_filled(r, egui::CornerRadius { nw, ne, sw, se }, c);
            }
        }
    }

    fn power(&mut self, c: Pos2, size: f32) {
        let r = Rect::from_center_size(c, vec2(size, size));
        self.spot(r, Key::Power, 10.0);
        let col = self.fg();
        crate::panel::part_icon(&self.p, c, size * 0.5, col, "off");
    }
}

fn cut(p: &Painter, t: &str, size: f32, width: f32) -> String {
    let mut s: String = t.to_owned();
    while !s.is_empty() && p.layout_no_wrap(format!("{s}…"), FontId::proportional(size), FG).size().x > width {
        s.pop();
    }
    format!("{}…", s.trim_end())
}

/// The menu's own back.
fn back(p: &Painter, r: Rect, round: f32) {
    p.rect_filled(r, round, crate::theme::get().back(22, 24, 32, 242));
    p.rect_stroke(r, round, Stroke::new(1.0, Color32::from_white_alpha(26)), StrokeKind::Inside);
}

/// The field that finds: what is typed, or the words in it.
fn field(p: &Painter, r: Rect, s: &mut Shown, words: &str, light: bool) {
    s.field_at = r;
    let fill = if light { Color32::WHITE } else { Color32::from_white_alpha(16) };
    p.rect_filled(r, r.height() / 2.0, fill);
    let line = if light { Color32::from_rgb(170, 178, 196) } else { LIGHT.gamma_multiply(0.7) };
    p.rect_stroke(r, r.height() / 2.0, Stroke::new(1.0, line), StrokeKind::Inside);
    let (fg, dim) = if light { (Color32::from_rgb(30, 34, 44), Color32::from_rgb(110, 116, 130)) } else { (FG, DIM) };
    crate::panel::magnifier_icon(p, pos2(r.left() + r.height() * 0.55, r.center().y), r.height() * 0.42, dim);
    let x = r.left() + r.height() * 1.05;
    let size = (r.height() * 0.4).clamp(12.0, 20.0);
    if s.query.is_empty() {
        p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, words, FontId::proportional(size), dim);
        p.rect_filled(Rect::from_center_size(pos2(x, r.center().y), vec2(1.5, size * 1.2)), 0.0, LIGHT);
    } else {
        let t = p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, &s.query, FontId::proportional(size), fg);
        p.rect_filled(Rect::from_center_size(pos2(t.right() + 2.0, r.center().y), vec2(1.5, size * 1.2)), 0.0, LIGHT);
    }
    // The keyboard's button, lit while it is up.
    let k = keys_at(r);
    if s.keys {
        p.rect_filled(k, k.height() / 2.0, ACCENT.gamma_multiply(0.6));
    }
    keyboard_icon(p, k.center(), k.height() * 0.62, if s.keys { Color32::WHITE } else { dim });
}

/// The keyboard's button at the field's end.
fn keys_at(field: Rect) -> Rect {
    let h = field.height();
    Rect::from_center_size(pos2(field.right() - h * 0.75, field.center().y), vec2(h * 1.1, h * 0.8))
}

pub fn keyboard_icon(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let body = Rect::from_center_size(c, vec2(s * 1.5, s));
    p.rect_stroke(body, s * 0.15, Stroke::new((s * 0.09).max(1.0), col), StrokeKind::Inside);
    let k = s * 0.14;
    for row in 0..2 {
        for i in 0..4 {
            let at = pos2(body.left() + s * (0.3 + 0.3 * i as f32), body.top() + s * (0.3 + 0.22 * row as f32));
            p.rect_filled(Rect::from_center_size(at, vec2(k, k)), 0.0, col);
        }
    }
    p.rect_filled(Rect::from_center_size(pos2(c.x, body.top() + s * 0.74), vec2(s * 0.7, k)), 0.0, col);
}

/// A list of lines that scrolls inside `r`: programs, or a heading.
enum Item {
    Head(String),
    App(usize, Place),
}

fn list(pen: &mut Pen, s: &mut Shown, apps: &[App], r: Rect, items: &[Item], row_h: f32, icon: f32, more: bool) {
    s.list = r;
    let tall: f32 = items.iter().map(|i| if matches!(i, Item::Head(_)) { 30.0 } else { row_h }).sum();
    // The focus kept in sight.
    if s.chase
        && let Some(Key::App(f, at)) = &s.focus
    {
        let (mut y, mut head) = (0.0, 0.0);
        for it in items {
            let h = if matches!(it, Item::Head(_)) { 30.0 } else { row_h };
            if matches!(it, Item::App(i, p) if i == f && p == at) {
                // With the heading over it, if there is room.
                let top = y - head;
                s.scroll = s.scroll.min(top).max(y + h - r.height());
            }
            head = if matches!(it, Item::Head(_)) { h } else { 0.0 };
            y += h;
        }
        s.chase = false;
    }
    s.scroll = s.scroll.clamp(0.0, (tall - r.height()).max(0.0));
    let whole = pen.p.clone();
    pen.p = whole.with_clip_rect(r.intersect(whole.clip_rect()));
    let mut y = r.top() - s.scroll;
    for it in items {
        match it {
            Item::Head(t) => {
                if y + 30.0 > r.top() && y < r.bottom() {
                    let c = if pen.light { ACCENT } else { LIGHT };
                    pen.text(pos2(r.left() + 10.0, y + 18.0), Align2::LEFT_CENTER, t, 12.0, c, r.width());
                }
                y += 30.0;
            }
            Item::App(i, place) => {
                let b = Rect::from_min_size(pos2(r.left(), y), vec2(r.width(), row_h - 2.0));
                s.rows.push((b, Key::App(*i, *place)));
                if b.bottom() > r.top() && b.top() < r.bottom()
                    && let Some(a) = apps.get(*i)
                {
                    pen.row(b, a, Key::App(*i, *place), icon, more);
                }
                y += row_h;
            }
        }
    }
    pen.p = whole;
}

/// All of them by name, each first letter a heading.
fn by_letter(apps: &[App]) -> Vec<Item> {
    let mut out = Vec::new();
    let mut last = String::new();
    for (i, a) in apps.iter().enumerate() {
        let l: String = a.name.chars().take(1).flat_map(char::to_uppercase).collect();
        if l != last {
            out.push(Item::Head(l.clone()));
            last = l;
        }
        out.push(Item::App(i, Place::List));
    }
    out
}

fn found(apps: &[App], q: &str) -> Vec<Item> {
    let hits = apps::search(apps, q);
    if hits.is_empty() {
        return vec![Item::Head("Ничего не нашлось".into())];
    }
    hits.into_iter().map(|i| Item::App(i, Place::List)).collect()
}

fn user() -> String {
    std::env::var("USER").unwrap_or_default()
}

fn draw(p: &Painter, pics: &mut Textures, s: &mut Shown, apps: &[App], usual: &[String], screen: Rect) {
    let k = s.k();
    let theme = crate::theme::get();
    let mut around = Around::of(&s.output, screen.size() * s.ui, s.ui);
    // The apps dock that takes no place of its own (it hides otherwise).
    let dock = around.foot.filter(|f| f.zone || !s.keys);
    let whole = dock.map_or(around.area, |f| crate::dash::Foot { gap: if f.zone { f.gap } else { 0.0 }, ..f }.leave(around.area, s.ui));
    // The shell's keyboard takes the lower half: the menu keeps above it.
    let screen = if s.keys { Rect::from_min_max(whole.min, pos2(whole.right(), whole.top() + whole.height() * 0.47)) } else { whole };
    if s.keys {
        around.area.max.y = screen.bottom();
        around.foot = around.foot.filter(|f| f.side != crate::dash::Side::Bottom);
    }
    let low = s.bottom && !s.keys;
    let stuck = theme.start.filter(|_| s.style != "ubuntu");
    let seat = |w: f32, h: f32, at: At| stuck.map(|c| around.seat(vec2(w, h), at, low, c, theme.edge_round * s.base / s.ui, theme.margin.max(8.0)));
    // Out of the edge it sticks to; else it fades in.
    let slides = seat(100.0, 100.0, At::Mid(screen.center().x)).is_some_and(|s| s.on);
    let mut p = p.clone();
    if !slides {
        p.multiply_opacity(k);
    }
    let rise = (1.0 - k) * 24.0 * if low { 1.0 } else { -1.0 };
    let mut pen = Pen { p: p.clone(), pics, hits: Vec::new(), focus: s.focus.clone(), hover: s.hover.clone(), light: false, seat: None };
    // Nothing chosen yet while typing: the best found shows as Enter's.
    if pen.focus.is_none() && pen.hover.is_none() {
        pen.hover = first_found(s, apps);
    }
    let top = apps::top(apps, &s.counts, usual, s.top_n);
    let m = theme.margin.max(8.0);
    let output = s.output.clone();
    // The menu's place: its back is drawn, and what it sticks to clips it.
    let set = |pen: &mut Pen, w: f32, h: f32, at: At, else_at: Rect| -> Rect {
        let Some(seat) = seat(w, h, at) else {
            back(&pen.p, else_at, ROUND);
            return else_at;
        };
        seat.sit("start", &output);
        pen.seat = Some(seat);
        if !seat.on {
            let r = seat.rect.translate(vec2(0.0, rise));
            seat.paint(&pen.p, r, theme.dock());
            return r;
        }
        let out = seat.grown(seat.rect.height() * k);
        seat.paint(&pen.p, out, theme.dock());
        pen.p = pen.p.with_clip_rect(out);
        seat.slid(k)
    };
    let at_edge = |w: f32, h: f32, x: f32| {
        let h = h.min(screen.height() - m * 2.0);
        let y = if low { screen.bottom() - m - h } else { screen.top() + m };
        Rect::from_min_size(pos2(x, y + rise), vec2(w.min(screen.width() - m * 2.0), h))
    };
    // As high as set, but for what is always on it (`least`); the keyboard
    // leaves little enough.
    let most = if s.keys { f32::INFINITY } else { screen.height() * s.height };
    let high = |h: f32, least: f32| h.min(most.max(least));
    let typing = !s.query.trim().is_empty();
    s.list = Rect::NOTHING;
    s.rows.clear();
    match s.style.as_str() {
        "win10" => {
            let h = high(640.0, 280.0);
            let body = set(&mut pen, 760.0, h, At::Left, at_edge(760.0, h, screen.left() + m));
            s.body = body;
            // The narrow strip: the user, power.
            let strip = Rect::from_min_size(body.min, vec2(48.0, body.height()));
            pen.part(strip, [1, 0, 0, 1], Color32::from_black_alpha(40));
            pen.p.circle_stroke(pos2(strip.center().x, strip.bottom() - 70.0), 11.0, Stroke::new(1.5, DIM));
            pen.power(pos2(strip.center().x, strip.bottom() - 28.0), 36.0);
            let mid = Rect::from_min_max(pos2(strip.right() + 6.0, body.top() + 10.0), pos2(strip.right() + 300.0, body.bottom() - 56.0));
            let f = Rect::from_min_max(pos2(body.left() + 54.0, body.bottom() - 46.0), pos2(mid.right(), body.bottom() - 10.0));
            field(&pen.p, f, s, "Введите здесь текст для поиска", false);
            let items = if typing {
                found(apps, &s.query)
            } else {
                let mut v = vec![Item::Head("Часто используемые".into())];
                v.extend(top.iter().take(6).map(|&i| Item::App(i, Place::Top)));
                v.extend(by_letter(apps));
                v
            };
            list(&mut pen, s, apps, mid, &items, 40.0, 28.0, false);
            // The tiles.
            let tiles = Rect::from_min_max(pos2(mid.right() + 16.0, body.top() + 14.0), pos2(body.right() - 14.0, body.bottom() - 14.0));
            pen.text(tiles.left_top(), Align2::LEFT_TOP, "Закреплённые", 12.0, LIGHT, tiles.width());
            let cols = 3;
            let side = ((tiles.width() - 8.0 * (cols - 1) as f32) / cols as f32).floor();
            for (n, &i) in top.iter().enumerate() {
                let (c, r) = (n % cols, n / cols);
                let t = Rect::from_min_size(pos2(tiles.left() + c as f32 * (side + 8.0), tiles.top() + 26.0 + r as f32 * (side + 8.0)), vec2(side, side));
                if t.bottom() > tiles.bottom() {
                    break;
                }
                pen.p.rect_filled(t, 8.0, ACCENT.gamma_multiply(0.55));
                if let Some(a) = apps.get(i) {
                    pen.spot(t, Key::App(i, Place::Tiles), 8.0);
                    pen.icon(a, t.center() - vec2(0.0, 10.0), side * 0.38);
                    pen.text(pos2(t.left() + 8.0, t.bottom() - 8.0), Align2::LEFT_BOTTOM, &a.name, 11.5, Color32::WHITE, side - 12.0);
                }
            }
        }
        "win7" => {
            let h = high(600.0, 340.0);
            let body = set(&mut pen, 520.0, h, At::Left, at_edge(520.0, h, screen.left() + m));
            s.body = body;
            let left = Rect::from_min_max(body.min + vec2(8.0, 8.0), pos2(body.left() + 300.0, body.bottom() - 8.0));
            pen.p.rect_filled(left, 14.0, Color32::from_rgb(244, 246, 250));
            pen.light = true;
            let f = Rect::from_min_max(pos2(left.left() + 10.0, left.bottom() - 42.0), pos2(left.right() - 10.0, left.bottom() - 10.0));
            field(&pen.p, f, s, "Найти программы и файлы", true);
            let all = Rect::from_min_max(pos2(left.left() + 6.0, f.top() - 44.0), pos2(left.right() - 6.0, f.top() - 8.0));
            let area = Rect::from_min_max(left.min + vec2(6.0, 8.0), pos2(left.right() - 6.0, all.top() - 6.0));
            let items: Vec<Item> = match (typing, s.view) {
                (true, _) => found(apps, &s.query),
                (false, View::All) => by_letter(apps),
                _ => top.iter().map(|&i| Item::App(i, Place::Top)).collect(),
            };
            list(&mut pen, s, apps, area, &items, 44.0, 32.0, false);
            pen.p.line_segment([pos2(left.left() + 12.0, all.top() - 3.0), pos2(left.right() - 12.0, all.top() - 3.0)], Stroke::new(1.0, Color32::from_rgb(210, 214, 222)));
            if s.view == View::All {
                pen.button(all, Key::Back, "◀  Назад", false);
            } else {
                pen.button(all, Key::All, "Все программы  ▶", false);
            }
            pen.light = false;
            // The folders, and shutting down.
            let right = Rect::from_min_max(pos2(left.right() + 10.0, body.top() + 14.0), pos2(body.right() - 10.0, body.bottom() - 14.0));
            pen.text(pos2(right.left() + 10.0, right.top() + 14.0), Align2::LEFT_CENTER, &user(), 15.0, FG, right.width());
            for (n, (_, name)) in PLACES.iter().enumerate() {
                let r = Rect::from_min_size(pos2(right.left(), right.top() + 40.0 + n as f32 * 38.0), vec2(right.width(), 34.0));
                pen.spot(r, Key::Place(n), 10.0);
                pen.text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, name, 14.0, FG, r.width() - 12.0);
            }
            let off = Rect::from_min_size(pos2(right.left(), right.bottom() - 36.0), vec2(right.width().min(170.0), 34.0));
            pen.button(off, Key::Power, "Завершение работы", true);
        }
        "kde" => {
            let kinds = 2 + KINDS.iter().filter(|(id, _)| apps.iter().any(|a| a.kind == *id)).count();
            let h = high(600.0, 116.0 + kinds as f32 * 26.0);
            let body = set(&mut pen, 680.0, h, At::Left, at_edge(680.0, h, screen.left() + m));
            s.body = body;
            let headline = Rect::from_min_size(body.min, vec2(body.width(), 56.0));
            pen.part(headline, [1, 1, 0, 0], Color32::from_white_alpha(8));
            pen.p.circle_filled(pos2(body.left() + 28.0, headline.center().y), 14.0, ACCENT.gamma_multiply(0.8));
            pen.text(pos2(body.left() + 28.0, headline.center().y), Align2::CENTER_CENTER, &user().chars().take(1).collect::<String>().to_uppercase(), 13.0, Color32::WHITE, 30.0);
            pen.text(pos2(body.left() + 52.0, headline.center().y), Align2::LEFT_CENTER, &user(), 14.0, FG, 160.0);
            let f = Rect::from_min_max(pos2(body.left() + 220.0, headline.top() + 12.0), pos2(body.right() - 14.0, headline.bottom() - 12.0));
            field(&pen.p, f, s, "Поиск…", false);
            let cats = Rect::from_min_max(pos2(body.left() + 8.0, headline.bottom() + 8.0), pos2(body.left() + 210.0, body.bottom() - 52.0));
            let mut y = cats.top();
            // All of them fit.
            let step = (cats.height() / kinds as f32).min(36.0);
            let mut cat = |pen: &mut Pen, k: Key, words: &str, on: bool| {
                let r = Rect::from_min_size(pos2(cats.left(), y), vec2(cats.width(), step - 2.0));
                if on {
                    pen.p.rect_filled(r, 10.0, ACCENT.gamma_multiply(0.5));
                }
                pen.spot(r, k, 10.0);
                pen.text(pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER, words, 13.5, FG, r.width() - 16.0);
                y += step;
            };
            cat(&mut pen, Key::Back, "Избранное", s.view == View::Home && !typing);
            cat(&mut pen, Key::All, "Все приложения", s.view == View::All && !typing);
            for (n, (id, name)) in KINDS.iter().enumerate() {
                if apps.iter().any(|a| a.kind == *id) {
                    cat(&mut pen, Key::Kind(n), name, s.view == View::Kind(n) && !typing);
                }
            }
            let area = Rect::from_min_max(pos2(cats.right() + 8.0, cats.top()), pos2(body.right() - 8.0, cats.bottom()));
            let items: Vec<Item> = match (typing, s.view) {
                (true, _) => found(apps, &s.query),
                (false, View::All) => by_letter(apps),
                (false, View::Kind(n)) => (0..apps.len()).filter(|&i| apps[i].kind == KINDS[n].0).map(|i| Item::App(i, Place::List)).collect(),
                _ => top.iter().map(|&i| Item::App(i, Place::Top)).collect(),
            };
            list(&mut pen, s, apps, area, &items, 46.0, 30.0, true);
            pen.p.line_segment([pos2(body.left() + 8.0, body.bottom() - 46.0), pos2(body.right() - 8.0, body.bottom() - 46.0)], Stroke::new(1.0, Color32::from_white_alpha(20)));
            let off = Rect::from_min_size(pos2(body.right() - 150.0, body.bottom() - 40.0), vec2(140.0, 32.0));
            pen.button(off, Key::Power, "Выключение…", false);
        }
        "ubuntu" => {
            p.rect_filled(whole, 0.0, Color32::from_black_alpha((150.0 * k) as u8));
            let body = screen.shrink2(vec2(40.0, 30.0));
            s.body = body;
            let f = Rect::from_center_size(pos2(screen.center().x, body.top() + 24.0), vec2(360.0, 40.0));
            field(&pen.p, f, s, "Введите для поиска", false);
            let area = Rect::from_min_max(pos2(body.left(), f.bottom() + 30.0), body.max);
            let list_of: Vec<usize> = if typing { apps::search(apps, &s.query) } else { (0..apps.len()).collect() };
            let cell = vec2(150.0, 140.0);
            let cols = ((area.width() / cell.x).floor() as usize).clamp(3, 10);
            let left = area.center().x - cols as f32 * cell.x / 2.0;
            let rows = list_of.len().div_ceil(cols);
            let tall = rows as f32 * cell.y;
            if s.chase
                && let Some(Key::App(f, _)) = &s.focus
                && let Some(n) = list_of.iter().position(|i| i == f)
            {
                let y = (n / cols) as f32 * cell.y;
                s.scroll = s.scroll.clamp(y + cell.y - area.height(), y);
                s.chase = false;
            }
            s.scroll = s.scroll.clamp(0.0, (tall - area.height()).max(0.0));
            s.list = area;
            let whole = pen.p.clone();
            pen.p = whole.with_clip_rect(area.intersect(whole.clip_rect()));
            for (n, &i) in list_of.iter().enumerate() {
                let r = Rect::from_min_size(pos2(left + (n % cols) as f32 * cell.x, area.top() + (n / cols) as f32 * cell.y - s.scroll), cell).shrink(6.0);
                s.rows.push((r, Key::App(i, Place::List)));
                if r.bottom() < area.top() || r.top() > area.bottom() {
                    continue;
                }
                if let Some(a) = apps.get(i) {
                    pen.tile(r, a, i, 72.0);
                }
            }
            pen.p = whole;
            if typing && list_of.is_empty() {
                pen.text(area.center_top() + vec2(0.0, 40.0), Align2::CENTER_CENTER, "Ничего не нашлось", 16.0, DIM, 400.0);
            }
        }
        "spotlight" => {
            let w = 640.0_f32.min(screen.width() - m * 2.0);
            let f = Rect::from_center_size(pos2(screen.center().x, screen.top() + screen.height() * 0.28 + rise), vec2(w, 56.0));
            let items: Vec<Item> = if typing {
                found(apps, &s.query)
            } else {
                let mut v = vec![Item::Head("Часто используемые".into())];
                v.extend(top.iter().map(|&i| Item::App(i, Place::Top)));
                v
            };
            let tall: f32 = items.iter().map(|i| if matches!(i, Item::Head(_)) { 30.0 } else { 52.0 }).sum::<f32>().min(screen.bottom() - f.bottom() - 60.0).min(high(f32::MAX, 240.0) - f.height() - 24.0);
            let body = Rect::from_min_max(f.min - vec2(8.0, 8.0), pos2(f.right() + 8.0, f.bottom() + 16.0 + tall));
            let body = set(&mut pen, body.width(), body.height(), At::Mid(screen.center().x), body);
            let f = Rect::from_min_size(body.min + vec2(8.0, 8.0), vec2(body.width() - 16.0, f.height()));
            s.body = body;
            field(&pen.p, f, s, "Название приложения", false);
            let area = Rect::from_min_max(pos2(f.left(), f.bottom() + 8.0), pos2(f.right(), body.bottom() - 8.0));
            list(&mut pen, s, apps, area, &items, 52.0, 34.0, true);
        }
        // Windows 11.
        _ => {
            let w = 640.0;
            let h = high(700.0, 300.0);
            let body = set(&mut pen, w, h, At::Mid(screen.center().x), at_edge(w, h, screen.center().x - w.min(screen.width() - m * 2.0) / 2.0));
            s.body = body;
            let f = Rect::from_min_size(body.min + vec2(28.0, 24.0), vec2(body.width() - 56.0, 38.0));
            field(&pen.p, f, s, "Поиск приложений", false);
            let foot = Rect::from_min_max(pos2(body.left(), body.bottom() - 60.0), body.max);
            pen.part(foot, [0, 0, 1, 1], Color32::from_black_alpha(40));
            pen.p.circle_stroke(pos2(foot.left() + 44.0, foot.center().y), 13.0, Stroke::new(1.5, DIM));
            pen.text(pos2(foot.left() + 66.0, foot.center().y), Align2::LEFT_CENTER, &user(), 13.5, FG, 200.0);
            pen.power(pos2(foot.right() - 44.0, foot.center().y), 38.0);
            let inner = Rect::from_min_max(pos2(body.left() + 28.0, f.bottom() + 22.0), pos2(body.right() - 28.0, foot.top() - 12.0));
            if typing || s.view == View::All {
                let head = Rect::from_min_size(inner.min, vec2(inner.width(), 30.0));
                let title = if typing { "Лучшие совпадения" } else { "Все приложения" };
                pen.text(head.left_center(), Align2::LEFT_CENTER, title, 14.0, FG, 300.0);
                if !typing {
                    pen.button(Rect::from_min_size(pos2(head.right() - 96.0, head.top()), vec2(96.0, 28.0)), Key::Back, "‹  Назад", true);
                }
                let area = Rect::from_min_max(pos2(inner.left(), head.bottom() + 8.0), inner.max);
                let items = if typing { found(apps, &s.query) } else { by_letter(apps) };
                list(&mut pen, s, apps, area, &items, 44.0, 30.0, false);
            } else {
                let head = Rect::from_min_size(inner.min, vec2(inner.width(), 30.0));
                pen.text(head.left_center(), Align2::LEFT_CENTER, "Закреплённые", 14.0, FG, 300.0);
                pen.button(Rect::from_min_size(pos2(head.right() - 150.0, head.top()), vec2(150.0, 28.0)), Key::All, "Все приложения  ›", true);
                let cols = 6;
                let cell = vec2(inner.width() / cols as f32, 96.0);
                for (n, &i) in top.iter().enumerate() {
                    let r = Rect::from_min_size(pos2(inner.left() + (n % cols) as f32 * cell.x, head.bottom() + 14.0 + (n / cols) as f32 * cell.y), cell).shrink(3.0);
                    if r.bottom() > inner.bottom() {
                        break;
                    }
                    if let Some(a) = apps.get(i) {
                        pen.tile(r, a, i, 40.0);
                    }
                }
            }
        }
    }
    if apps.is_empty() {
        let c = s.body.center();
        pen.text(c, Align2::CENTER_CENTER, "Читаю список программ…", 14.0, DIM, 400.0);
    }
    // The field, and its keyboard button over it.
    if s.field_at != Rect::NOTHING {
        pen.hits.push((s.field_at, Key::Field));
        pen.hits.push((keys_at(s.field_at), Key::Keys));
        if s.focus == Some(Key::Keys) {
            pen.p.rect_stroke(keys_at(s.field_at), 8.0, Stroke::new(2.0, LIGHT), StrokeKind::Inside);
        }
    }
    s.hits = std::mem::take(&mut pen.hits);
    if let Some(m) = &mut s.pop {
        pop(&p, m, whole);
    }
}

/// The rows of a program's menu: pinned or not.
const POP: [[&str; 2]; 2] = [["Открыть", "Открыть"], ["Закрепить в доке", "Убрать из дока"]];

fn pop(p: &Painter, m: &mut Pop, screen: Rect) {
    let (row, pad, head) = (38.0, 6.0, 30.0);
    let size = vec2(230.0, head + row * POP.len() as f32 + pad * 2.0);
    let at = pos2(m.at.x.min(screen.right() - size.x - 8.0).max(8.0), m.at.y.min(screen.bottom() - size.y - 8.0).max(8.0));
    let r = Rect::from_min_size(at, size);
    // Over other words: nothing is to show through.
    p.rect_filled(r, 14.0, Color32::from_rgb(24, 26, 35));
    p.rect_stroke(r, 14.0, Stroke::new(1.0, Color32::from_white_alpha(34)), StrokeKind::Inside);
    let mut job = egui::text::LayoutJob::single_section(m.app.name.clone(), egui::TextFormat::simple(FontId::proportional(12.0), DIM));
    job.wrap = egui::text::TextWrapping { max_width: size.x - 32.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let name = p.layout_job(job);
    p.galley(pos2(r.left() + 16.0, r.top() + pad + (head - name.size().y) / 2.0), name, DIM);
    m.rows.clear();
    for (i, words) in POP.iter().enumerate() {
        let b = Rect::from_min_size(pos2(r.left() + pad, r.top() + pad + head + row * i as f32), vec2(size.x - pad * 2.0, row));
        if m.on == Some(i) {
            p.rect_filled(b, 9.0, Color32::from_white_alpha(24));
        }
        p.text(pos2(b.left() + 10.0, b.center().y), Align2::LEFT_CENTER, words[m.pinned as usize], FontId::proportional(14.0), FG);
        m.rows.push(b);
    }
    m.body = r;
}

// ------------------------------------------------------------ Wayland

impl CompositorHandler for Start {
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

impl OutputHandler for Start {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Start {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.shown = None;
        self.drop_surf();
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

impl KeyboardHandler for Start {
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

impl TouchHandler for Start {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: wl_surface::WlSurface,
        _: i32,
        p: (f64, f64),
    ) {
        let at = self.at(p);
        if self.shown.as_ref().is_some_and(|s| s.drag.is_some()) {
            // A second finger: the first goes on alone.
            return;
        }
        self.down(at);
        if let Some(s) = &mut self.shown {
            s.hover = s.press.clone();
            s.touched = true;
        }
        self.dirty = true;
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: i32) {
        let Some(at) = self.shown.as_ref().and_then(|s| s.drag.as_ref()).map(|d| d.at) else { return };
        self.up(at);
        if let Some(s) = &mut self.shown {
            s.hover = None;
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: i32, p: (f64, f64)) {
        let at = self.at(p);
        self.drag_to(at);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        if let Some(s) = &mut self.shown {
            s.press = None;
            s.drag = None;
        }
    }
}

impl PointerHandler for Start {
    fn pointer_frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        self.arrow.show(qh, pointer, events);
        self.pointed(events);
    }
}

impl Start {
    /// The virtual finger's hover (src/hover.rs), as the mouse's motion.
    fn hovered(&mut self, h: crate::hover::Hover) {
        if let Some(surface) = self.surf.as_ref().map(|s| s.layer.wl_surface().clone()) {
            self.pointed(&[h.event(&surface)]);
        }
    }

    fn pointed(&mut self, events: &[PointerEvent]) {
        const LEFT: u32 = 0x110;
        const RIGHT: u32 = 0x111;
        for e in events {
            let at = self.at(e.position);
            match e.kind {
                PointerEventKind::Motion { .. } | PointerEventKind::Enter { .. } => {
                    // Held down: the list goes with it, as with a finger.
                    self.drag_to(at);
                    if self.shown.as_ref().is_some_and(|s| s.drag.as_ref().is_some_and(|d| d.moved)) {
                        continue;
                    }
                    if let Some(p) = self.shown.as_mut().and_then(|s| s.pop.as_mut()) {
                        p.on = p.rows.iter().position(|r| r.contains(at));
                        self.dirty = true;
                        continue;
                    }
                    let k = self.hit(at);
                    if let Some(s) = &mut self.shown
                        && s.hover != k
                    {
                        s.hover = k;
                        self.dirty = true;
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if let Some(s) = &mut self.shown {
                        s.hover = None;
                    }
                }
                PointerEventKind::Press { button: LEFT, .. } => {
                    if let Some(s) = &mut self.shown {
                        s.touched = false;
                    }
                    self.down(at);
                }
                PointerEventKind::Press { button: RIGHT, .. } => {
                    if let Some(s) = &mut self.shown {
                        s.pop = None;
                    }
                    if let Some(k) = self.hit(at) {
                        self.pop(k, at);
                    }
                    self.dirty = true;
                }
                PointerEventKind::Release { button: LEFT, .. } => self.up(at),
                PointerEventKind::Axis { vertical, .. } => {
                    if let Some(s) = self.shown.as_mut().filter(|s| s.pop.is_none()) {
                        let by = if vertical.discrete != 0 { vertical.discrete as f64 * 48.0 } else { vertical.absolute * 2.0 };
                        s.scroll += by as f32;
                        self.dirty = true;
                    }
                }
                _ => {}
            }
        }
    }
}

impl SeatHandler for Start {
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

impl ProvidesRegistryState for Start {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Start {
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

delegate_noop!(Start: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Start: ignore wp_viewporter::WpViewporter);
delegate_noop!(Start: ignore wp_viewport::WpViewport);
delegate_seat!(Start);
delegate_keyboard!(Start);
delegate_touch!(Start);
delegate_pointer!(Start);
delegate_compositor!(Start);
delegate_output!(Start);
delegate_layer!(Start);
delegate_registry!(Start);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_list_is_gone_through() {
        // Ten rows, three of them in sight, and the keyboard's button below.
        let row = |i: usize| (Rect::from_min_size(pos2(0.0, i as f32 * 40.0), vec2(200.0, 38.0)), Key::App(i, Place::List));
        let rows: Vec<_> = (0..10).map(row).collect();
        let mut seen = rows[..3].to_vec();
        seen.push((Rect::from_min_size(pos2(150.0, 125.0), vec2(30.0, 30.0)), Key::Keys));
        seen.push((Rect::from_min_size(pos2(220.0, 0.0), vec2(90.0, 90.0)), Key::App(1, Place::Tiles)));
        let go = |from: &Key, dir, tab| step(&seen, &rows, from, dir, tab).unwrap();
        let mut at = rows[0].1.clone();
        for r in &rows[1..] {
            at = go(&at, (0.0, 1.0), None);
            assert!(at == r.1);
        }
        assert!(go(&rows[5].1, (0.0, -1.0), None) == rows[4].1);
        assert!(go(&rows[2].1, (0.0, 1.0), Some(false)) == rows[3].1);
        assert!(go(&rows[9].1, (0.0, 1.0), Some(false)) == Key::Keys);
        assert!(go(&rows[0].1, (1.0, 0.0), None) == Key::App(1, Place::Tiles));
        // Nothing further up: it stays.
        assert!(go(&rows[0].1, (0.0, -1.0), None) == rows[0].1);
        assert!(step(&seen, &rows, &Key::Power, (0.0, 1.0), None).is_none());
    }

    #[test]
    fn the_shoulders_go_by_parts() {
        let keys = [Key::Power, Key::App(3, Place::List), Key::App(5, Place::List), Key::All];
        assert!(leap_to(&keys, &keys[2], false) == Some(Key::All));
        assert!(leap_to(&keys, &keys[2], true) == Some(Key::Power));
        assert!(leap_to(&keys, &Key::Power, true) == Some(Key::All));
        assert!(leap_to(&keys, &Key::All, true) == Some(keys[1].clone()));
    }
}
