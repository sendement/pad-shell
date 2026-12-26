//! The first start: five screens that tell what the main button does, how a
//! stick is a finger, what the two profiles are, and let the look be chosen.
//! What is pressed here is only tried: nothing is closed or moved. By itself
//! it comes once, on a new system; later from the settings (`do intro`).

mod win;

use crate::chord::{Action, Btn};
use crate::config::{self, Config};
use crate::dummy::{Look, Paint, Picture, Style};
use crate::hotkeys;
use crate::settings::Spot;
use crate::theme::ACCENTS;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
pub use win::spawn;

const FG: Color32 = Color32::from_rgb(232, 234, 240);
const DIM: Color32 = Color32::from_rgb(160, 166, 180);
const CARD: Color32 = Color32::from_rgb(26, 29, 40);
const KEY: Color32 = Color32::from_rgb(52, 58, 76);
const GOOD: Color32 = Color32::from_rgb(110, 205, 140);
/// What it is laid out for; other screens show it bigger or smaller.
const SIZE: Vec2 = vec2(1280.0, 720.0);
/// A page coming in; the whole going.
const IN: f32 = 0.28;
const OUT: f32 = 0.2;
/// A touch this long is a held one.
const HELD: Duration = Duration::from_millis(500);
/// The field to try the finger on, and how far the ball goes on it.
const FIELD: Rect = Rect { min: pos2(600.0, 210.0), max: pos2(1200.0, 620.0) };
const TRACK: (f32, f32, f32) = (670.0, 1130.0, 502.0);

/// It is up: the pad stays the shell's whatever else closes (`Input::pass`).
static OPEN: AtomicBool = AtomicBool::new(false);

pub fn open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

/// The pad is held for it from here on.
pub fn up() {
    OPEN.store(true, Ordering::SeqCst);
}

/// Done all the same while it is up.
pub fn lets(a: Action) -> bool {
    matches!(a, Action::Sleep | Action::Lock | Action::ScreenOff | Action::Level(..) | Action::MicMute | Action::Media(_) | Action::Screenshot | Action::Print(..))
}

#[derive(Debug)]
pub enum Cmd {
    /// On this monitor.
    Show { output: String },
    Input(Btn),
    /// Asked for while it is up: tried, not done.
    Act(Action),
    /// The finger is on a stick, or no more.
    Finger(bool),
    Redraw,
}

#[derive(Debug)]
pub enum Reply {
    /// The finger is wanted, or no more.
    Finger(bool),
    Closed,
}

// ------------------------------------------------------------ the first start

fn mark() -> std::path::PathBuf {
    crate::profile::state_dir().join("introduced")
}

/// Should it come by itself? Asked before anything of ours is written: a
/// system with settings already is not new. One that was put
/// away by a crash or a power cut comes again, thrice at most.
pub fn due() -> bool {
    // Not by the state folder: Hyprland's part writes there before the shell
    // has started for the first time.
    let known = Config::path_exists();
    let was = std::fs::read_to_string(mark()).ok();
    let (show, now) = decide(was.as_deref(), known);
    if was.as_deref() != Some(now.as_str()) {
        put(&now);
    }
    show
}

/// Whether to show it, and what to remember.
fn decide(was: Option<&str>, known: bool) -> (bool, String) {
    match was.map(str::trim) {
        None if known => (false, "done".into()),
        None => (true, "1".into()),
        Some(n) => match n.parse::<u32>() {
            Ok(n) if n < 3 => (true, (n + 1).to_string()),
            _ => (false, "done".into()),
        },
    }
}

fn put(what: &str) {
    let m = mark();
    if let Err(e) = m.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&m, what)) {
        log::warn!("{}: {e}", m.display());
    }
}

// ------------------------------------------------------------------ its state

#[derive(Debug, Clone, Copy, PartialEq)]
enum Page {
    Hello,
    Guide,
    /// The finger; without a pad, windows by the keyboard.
    Finger,
    Modes,
    Looks,
}

impl Page {
    const ALL: [Page; 5] = [Page::Hello, Page::Guide, Page::Finger, Page::Modes, Page::Looks];
}

/// Something to try: what is pressed, what it does, what the shell hears.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// Key caps; the main one first, if it has it.
    caps: Vec<String>,
    hold: bool,
    what: &'static str,
    acts: Vec<Action>,
    /// Lit on the picture.
    lit: Vec<String>,
}

/// What a click, a touch or a button does.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hit {
    Next,
    Back,
    Skip,
    Try(usize),
    Pc(bool),
    Start(usize),
    Row(usize),
    Accent(usize),
    Bottom(bool),
    Bubble(bool),
}

/// The page to go to, what to tell the shell.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Then {
    Nothing,
    Finger(bool),
    Close,
}

const STARTS: [&str; 3] = ["auto", "game", "pc"];

struct View {
    page: Page,
    style: Style,
    /// The pad's name, if there is one.
    pad: Option<String>,
    /// Told of the keyboard: there is no pad, or the keyboard was used last.
    keys: bool,
    /// Other shells are there, and the choice of them.
    others: bool,
    rows: Vec<Row>,
    windows: Vec<Row>,
    tried: Vec<bool>,
    moved: Vec<bool>,
    at: usize,
    /// A finger (or the mouse) is down on the page.
    touched: bool,
    /// The finger is on its stick.
    finger: bool,
    done: [bool; 3],
    /// What is held on the field: which of the three, since when, how far
    /// aside of the ball.
    held: Option<(usize, Instant, f32)>,
    ball: f32,
    pc: bool,
    /// Of STARTS and ACCENTS; past them: something else is set.
    start: usize,
    accent: usize,
    colors: [Color32; 2],
    bottom: bool,
    bubble: bool,
    row: usize,
    /// The button that goes from one profile to the other.
    toggle: Option<&'static str>,
    hover: Option<Hit>,
    since: Instant,
    back: bool,
}

impl View {
    fn new(cfg: &Config, style: Style, pad: Option<String>) -> View {
        let keys = pad.is_none();
        let mut v = View {
            page: Page::Hello,
            style,
            pad,
            keys,
            others: crate::off::has_shells() && crate::select::shells().len() > 1,
            rows: Vec::new(),
            windows: Vec::new(),
            tried: Vec::new(),
            moved: Vec::new(),
            at: 0,
            touched: false,
            finger: false,
            done: [false; 3],
            held: None,
            ball: 0.0,
            pc: false,
            start: STARTS.iter().position(|s| *s == cfg.start_profile).unwrap_or(STARTS.len()),
            accent: ACCENTS.iter().position(|a| a.0 == cfg.theme_accent).unwrap_or(0),
            colors: [Color32::BLACK; 2],
            bottom: cfg.bar_edge == "bottom",
            bubble: cfg.bar_style == "bubble",
            row: 0,
            toggle: hotkeys::button_of(cfg, "profile"),
            hover: None,
            since: Instant::now(),
            back: false,
        };
        v.told(cfg);
        v
    }

    /// The rows for what is in the hands now.
    fn told(&mut self, cfg: &Config) {
        self.rows = if self.keys { key_rows(cfg) } else { pad_rows(cfg, self) };
        self.windows = if self.keys { window_rows(cfg) } else { Vec::new() };
        self.tried = vec![false; self.rows.len()];
        self.moved = vec![false; self.windows.len()];
        self.at = 0;
        // From the wallpaper: as the theme has it.
        self.colors = if self.accent < 9 { let a = ACCENTS[self.accent].3; [a[0], a[2]].map(rgb) } else { { let c = crate::theme::get().colors; [c[0], c[2]] } };
    }

    /// The pad or the keyboard was used: told of that one from now on.
    fn by(&mut self, keys: bool, cfg: impl FnOnce() -> Config) {
        let keys = keys || self.pad.is_none();
        if keys != self.keys {
            self.keys = keys;
            self.told(&cfg());
        }
    }

    /// The main button's name.
    fn guide(&self) -> &'static str {
        match (self.keys, self.style) {
            (true, _) => "Super",
            (_, Style::Xbox) => "Xbox",
            (_, Style::Ps) => "PS",
            (_, Style::Steam) => "Steam",
        }
    }

    fn cap(&self, id: &str) -> &'static str {
        let ps = self.style == Style::Ps;
        let named = self.style != Style::Xbox;
        match id {
            "a" if ps => "✕",
            "b" if ps => "○",
            "x" if ps => "□",
            "y" if ps => "△",
            "a" => "A",
            "b" => "B",
            "x" => "X",
            "y" => "Y",
            "lb" if named => "L1",
            "lb" => "LB",
            "rb" if named => "R1",
            "rb" => "RB",
            "lt" if named => "L2",
            "lt" => "LT",
            "rt" if named => "R2",
            "rt" => "RT",
            "l3" => "L3",
            "r3" => "R3",
            "up" => "↑",
            "down" => "↓",
            "left" => "←",
            "right" => "→",
            "menu" if ps => "Options",
            "menu" => "Menu",
            "view" if ps => "Create",
            "view" => "View",
            _ => "",
        }
    }

    fn go(&mut self, by: i32) -> Then {
        let n = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0) as i32 + by;
        if n >= Page::ALL.len() as i32 {
            return Then::Close;
        }
        if n < 0 {
            return Then::Nothing;
        }
        let left = self.page == Page::Finger;
        self.page = Page::ALL[n as usize];
        (self.at, self.held, self.hover, self.touched) = (0, None, None, false);
        self.back = by < 0;
        self.since = Instant::now();
        // The finger is for its own page.
        if left && self.finger { Then::Finger(false) } else { Then::Nothing }
    }

    /// One of the shell's actions, only tried here.
    fn act(&mut self, a: Action) -> Then {
        if a == Action::PointerMode {
            return if self.page == Page::Finger && !self.keys { Then::Finger(!self.finger) } else { Then::Nothing };
        }
        if a == Action::ProfileToggle && self.page == Page::Modes {
            self.pc = !self.pc;
            crate::sfx::play(crate::sfx::Sound::Tab);
            return Then::Nothing;
        }
        let (rows, done) = match self.page {
            Page::Guide => (&self.rows, &mut self.tried),
            Page::Finger => (&self.windows, &mut self.moved),
            _ => return Then::Nothing,
        };
        if let Some(i) = rows.iter().position(|r| r.acts.contains(&a)) {
            if !std::mem::replace(&mut done[i], true) {
                crate::sfx::play(crate::sfx::Sound::ToggleOn);
            }
            // On to the next one not tried yet; the last stays in focus.
            self.at = (i..i + rows.len()).map(|n| n % rows.len()).find(|n| !done[*n]).unwrap_or(i);
        }
        Then::Nothing
    }

    fn button(&mut self, b: Btn) -> Then {
        let by = (b == Btn::Right) as i32 - (b == Btn::Left) as i32;
        let down = (b == Btn::Down) as i32 - (b == Btn::Up) as i32;
        let step = |at: usize, by: i32, n: usize| if at >= n { 0 } else { (at as i32 + by).clamp(0, n as i32 - 1) as usize };
        match b {
            Btn::A | Btn::Start => return self.hit(Hit::Next),
            Btn::B => return self.hit(Hit::Back),
            Btn::Select => return self.hit(Hit::Skip),
            Btn::Up | Btn::Down | Btn::Left | Btn::Right => {}
            _ => return Then::Nothing,
        }
        match self.page {
            Page::Guide => self.at = step(self.at, down, self.rows.len()),
            Page::Finger if self.keys => self.at = step(self.at, down, self.windows.len()),
            Page::Modes if by != 0 => return self.hit(Hit::Start(step(self.start, by, STARTS.len()))),
            Page::Looks if down != 0 => self.row = step(self.row, down, 3),
            Page::Looks if by != 0 => {
                return self.hit(match self.row {
                    0 => Hit::Accent(step(self.accent, by, 9)),
                    1 => Hit::Bottom(by > 0),
                    _ => Hit::Bubble(by > 0),
                });
            }
            _ => return Then::Nothing,
        }
        crate::sfx::play(crate::sfx::Sound::Navigate);
        Then::Nothing
    }

    fn hit(&mut self, h: Hit) -> Then {
        use crate::sfx::{Sound, play};
        let set = |key: &str, v: &str| {
            play(Sound::Navigate);
            if let Err(e) = config::set(key, toml_edit::value(v)) {
                log::warn!("introduction: {key}: {e:#}");
            }
        };
        match h {
            Hit::Next | Hit::Back => {
                play(if h == Hit::Next { Sound::Into } else { Sound::Out });
                return self.go(if h == Hit::Next { 1 } else { -1 });
            }
            Hit::Skip if self.page == Page::Looks => {}
            Hit::Skip => return Then::Close,
            Hit::Try(i) => self.at = i,
            Hit::Pc(pc) => self.pc = pc,
            Hit::Row(i) => self.row = i,
            Hit::Start(i) if i != self.start => {
                self.start = i;
                set("start_profile", STARTS[i]);
            }
            Hit::Accent(i) => {
                self.row = 0;
                if i != self.accent {
                    self.accent = i;
                    let a = ACCENTS[i].3;
                    self.colors = [a[0], a[2]].map(rgb);
                    set("theme_accent", ACCENTS[i].0);
                }
            }
            Hit::Bottom(on) => {
                self.row = 1;
                if on != self.bottom {
                    self.bottom = on;
                    set("bar_edge", if on { "bottom" } else { "top" });
                }
            }
            Hit::Bubble(on) => {
                self.row = 2;
                if on != self.bubble {
                    self.bubble = on;
                    set("bar_style", if on { "bubble" } else { "solid" });
                }
            }
            Hit::Start(_) => {}
        }
        Then::Nothing
    }

    // The field: where things are on it, in SIZE's units.

    fn place(i: usize) -> Rect {
        Rect::from_min_size(FIELD.min + vec2(24.0 + i as f32 * 282.0, 62.0), vec2(270.0, 128.0))
    }

    fn ball_at(&self) -> f32 {
        TRACK.0 + (TRACK.1 - TRACK.0) * self.ball
    }

    fn down(&mut self, at: Pos2) {
        if self.page != Page::Finger || self.keys {
            return;
        }
        self.touched = true;
        self.held = (0..2).find(|i| View::place(*i).contains(at)).map(|i| (i, Instant::now(), 0.0)).or_else(|| self.grab(at));
    }

    /// The ball, taken by a finger near it: a stick (and a small screen)
    /// does not aim well, so its whole end of the track will do. From
    /// further off it comes under the finger.
    fn grab(&self, at: Pos2) -> Option<(usize, Instant, f32)> {
        let by = at - pos2(self.ball_at(), TRACK.2);
        (!self.done[2] && by.y.abs() < 56.0 && (-70.0..130.0).contains(&by.x)).then(|| (2, Instant::now(), by.x.clamp(-22.0, 22.0)))
    }

    fn drag(&mut self, at: Pos2) {
        match self.held {
            Some((2, _, off)) => {
                self.ball = ((at.x - off - TRACK.0) / (TRACK.1 - TRACK.0)).clamp(0.0, 1.0);
                if self.ball > 0.97 {
                    self.held = None;
                    self.ball = 1.0;
                    self.good(2);
                }
            }
            Some((i, ..)) if !View::place(i).contains(at) => self.held = None,
            // Came to the ball with the finger down.
            None if self.touched => self.held = self.grab(at),
            _ => {}
        }
    }

    fn up(&mut self) {
        self.touched = false;
        match self.held.take() {
            Some((0, since, _)) if since.elapsed() < HELD => self.good(0),
            // Let go of halfway: from the start again.
            Some((2, ..)) => self.ball = 0.0,
            _ => {}
        }
    }

    fn good(&mut self, i: usize) {
        if !std::mem::replace(&mut self.done[i], true) {
            crate::sfx::play(crate::sfx::Sound::ToggleOn);
        }
    }

    /// Till the one held is held long enough.
    fn wait(&self) -> Option<Duration> {
        self.held.filter(|h| h.0 == 1 && !self.done[1]).map(|h| HELD.saturating_sub(h.1.elapsed()))
    }

    fn tick(&mut self) -> bool {
        let due = self.wait().is_some_and(|w| w.is_zero());
        if due {
            self.good(1);
        }
        due
    }
}

fn rgb(c: (u8, u8, u8)) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

/// The chords of the pad as they are set; one no button has is not told of.
fn pad_rows(cfg: &Config, v: &View) -> Vec<Row> {
    let all: [(&[&str], &str); 4] = [
        (&["ws_prev", "ws_next"], "Соседнее приложение"),
        (&["panel"], "Панель управления"),
        (&["keyboard"], "Экранная клавиатура"),
        (&["fullscreen"], "Окно на весь экран"),
    ];
    let main = v.guide().to_owned();
    let mut out = vec![Row { caps: vec![main.clone()], hold: false, what: "Все открытые приложения", acts: vec![Action::Menu], lit: vec![] }];
    for (targets, what) in all {
        let lit: Vec<String> = targets.iter().filter_map(|t| hotkeys::button_of(cfg, t)).map(str::to_owned).collect();
        if lit.is_empty() {
            continue;
        }
        let caps = vec![main.clone(), lit.iter().map(|b| v.cap(b)).collect::<Vec<_>>().join(" / ")];
        out.push(Row { caps, hold: false, what, acts: targets.iter().filter_map(|t| hotkeys::action(t)).collect(), lit });
    }
    out.push(Row { caps: vec![main, v.cap("b").into()], hold: true, what: "Закрыть окно", acts: vec![Action::Close], lit: vec!["b".into()] });
    out
}

fn by_keys(cfg: &Config, all: &[(&[&str], &'static str)]) -> Vec<Row> {
    let one = |(targets, what): &(&[&str], &'static str)| {
        let combos: Vec<hotkeys::Combo> = targets.iter().filter_map(|t| hotkeys::combo_of(cfg, t)).collect();
        let first = combos.first()?;
        // Those that differ in the last key only are told of together.
        let alike: Vec<&hotkeys::Combo> = combos.iter().filter(|c| c.mods == first.mods).collect();
        let mut caps = first.mods.clone();
        match alike.len() {
            _ if first.key.is_empty() => {}
            4 => caps.push("стрелки".into()),
            _ => caps.push(alike.iter().map(|c| c.key.as_str()).collect::<Vec<_>>().join(" / ")),
        }
        let lit = alike.iter().flat_map(|c| c.lit.iter().cloned()).collect();
        Some(Row { caps, hold: false, what, acts: targets.iter().filter_map(|t| hotkeys::action(t)).collect(), lit })
    };
    all.iter().filter_map(one).collect()
}

fn key_rows(cfg: &Config) -> Vec<Row> {
    by_keys(cfg, &[
        (&["start"], "Меню приложений"),
        (&["switcher"], "Все открытые приложения"),
        (&["panel"], "Панель управления"),
        (&["ws_prev", "ws_next"], "Соседний рабочий стол"),
        (&["terminal"], "Терминал"),
        (&["close"], "Закрыть окно"),
    ])
}

fn window_rows(cfg: &Config) -> Vec<Row> {
    by_keys(cfg, &[
        (&["focus_left", "focus_down", "focus_up", "focus_right"], "Перейти к окну рядом"),
        (&["move_left", "move_down", "move_up", "move_right"], "Передвинуть окно"),
        (&["resize_left", "resize_down", "resize_up", "resize_right"], "Изменить размер"),
        (&["maximize"], "Развернуть, док остаётся"),
        (&["last_window"], "Предыдущее окно"),
    ])
}

// ---------------------------------------------------------------- the drawing

struct Pen<'a> {
    p: &'a Painter,
    /// The page's corner, and how much bigger than SIZE.
    o: Pos2,
    k: f32,
    accent: Color32,
    light: Color32,
    hover: Option<Hit>,
    hits: RefCell<Vec<(Rect, Hit)>>,
}

impl Pen<'_> {
    /// Something to click or touch; lit under the pointer.
    fn hit(&self, r: Rect, h: Hit, round: f32) {
        self.hits.borrow_mut().push((r, h));
        if self.hover == Some(h) {
            self.p.rect_filled(r, round * self.k, Color32::from_white_alpha(12));
        }
    }

    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.o + vec2(x, y) * self.k
    }

    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.at(x, y), vec2(w, h) * self.k)
    }

    fn text(&self, x: f32, y: f32, a: Align2, t: &str, size: f32, c: Color32) -> f32 {
        self.p.text(self.at(x, y), a, t, FontId::proportional(size * self.k), c).width() / self.k
    }

    /// In lines no wider than this; how high they are.
    fn lines(&self, x: f32, y: f32, w: f32, t: &str, size: f32, c: Color32) -> f32 {
        let g = self.p.layout(t.to_owned(), FontId::proportional(size * self.k), c, w * self.k);
        let h = g.size().y / self.k;
        self.p.galley(self.at(x, y), g, c);
        h
    }

    fn card(&self, x: f32, y: f32, w: f32, h: f32, on: bool) {
        let r = self.rect(x, y, w, h);
        self.p.rect(r, 18.0 * self.k, CARD, Stroke::new(1.0, Color32::from_white_alpha(14)), StrokeKind::Inside);
        if on {
            self.p.rect_stroke(r, 18.0 * self.k, Stroke::new(2.0 * self.k, self.light), StrokeKind::Outside);
        }
    }

    /// A button as a key cap, its left middle here; how wide it is.
    fn cap(&self, x: f32, y: f32, t: &str, main: bool) -> f32 {
        let g = self.p.layout_no_wrap(t.to_owned(), FontId::proportional(15.0 * self.k), Color32::WHITE);
        let w = (g.size().x / self.k + 20.0).max(32.0);
        self.p.rect(self.rect(x, y - 16.0, w, 32.0), 10.0 * self.k, if main { self.accent } else { KEY }, Stroke::new(1.0, Color32::from_white_alpha(40)), StrokeKind::Inside);
        let c = self.at(x + w / 2.0, y);
        self.p.galley(c - g.size() / 2.0, g, Color32::WHITE);
        w
    }

    /// A button at the bottom with what it does; how wide it all is.
    fn key(&self, x: f32, cap: &str, words: &str, main: bool, c: Color32, h: Hit) -> f32 {
        const Y: f32 = 668.0;
        let at = self.cap(x, Y, cap, main) + 10.0;
        let w = at + self.text(x + at, Y, Align2::LEFT_CENTER, words, 16.0, c);
        self.hit(self.rect(x - 8.0, Y - 24.0, w + 20.0, 48.0), h, 14.0);
        w
    }

    fn tick(&self, x: f32, y: f32, on: bool) {
        let c = self.at(x, y);
        if !on {
            self.p.circle_stroke(c, 11.0 * self.k, Stroke::new(1.5 * self.k, Color32::from_white_alpha(50)));
            return;
        }
        self.p.circle_filled(c, 11.0 * self.k, GOOD);
        let line = [(-5.0, 0.5), (-1.5, 4.0), (5.0, -3.5)].map(|(x, y)| c + vec2(x, y) * self.k).to_vec();
        self.p.add(Shape::line(line, Stroke::new(2.4 * self.k, Color32::from_rgb(16, 32, 22))));
    }

    fn head(&self, title: &str, words: &str, w: f32) {
        self.text(80.0, 92.0, Align2::LEFT_TOP, title, 38.0, FG);
        self.lines(80.0, 148.0, w, words, 18.0, DIM);
    }

    /// The pad, or the keyboard: these buttons lit, the main one too.
    fn picture(&self, v: &View, x: f32, y: f32, k: f32, lit: &[String], main: bool) {
        const ALL: [&str; 16] = ["a", "b", "x", "y", "lb", "rb", "lt", "rt", "l3", "r3", "up", "down", "left", "right", "view", "menu"];
        let look = if v.keys { Look::Keys } else { Look::Pad(v.style) };
        let ids: Vec<&str> = if v.keys { crate::dummy::places(look).iter().map(|p| p.id).filter(|i| !i.is_empty()).collect() } else { ALL.to_vec() };
        let spots: Vec<Spot> = ids.iter().map(|id| Spot { id: id.to_string(), name: String::new(), now: String::new(), page: String::new() }).collect();
        // Two of one kind are lit alike.
        let (value, with) = if lit.len() == 1 { (lit[0].as_str(), &[][..]) } else { ("", lit) };
        let pic = Picture { look, o: self.at(x, y), k: k * self.k, spots: &spots, value, with, near: None };
        pic.draw(self.p, &Paint { fg: FG, dim: DIM, accent: self.accent, focus: self.light });
        if !main {
            return;
        }
        if v.keys {
            let r = crate::dummy::super_key();
            let r = Rect::from_min_max(pic.o + r.min.to_vec2() * pic.k, pic.o + r.max.to_vec2() * pic.k);
            self.p.rect(r, 5.0 * pic.k, self.accent, Stroke::new(1.5 * self.k, self.light), StrokeKind::Inside);
            self.p.text(r.center(), Align2::CENTER_CENTER, "Super", FontId::proportional(10.0 * pic.k), Color32::WHITE);
            return;
        }
        let (c, r) = v.style.guide();
        let c = pic.o + c.to_vec2() * pic.k;
        for (n, a) in [(2.3, 0.14), (1.7, 0.28)] {
            self.p.circle_filled(c, r * n * pic.k, self.accent.gamma_multiply(a));
        }
        self.p.circle(c, r * pic.k, self.accent, Stroke::new(2.0 * self.k, self.light));
    }
}

/// All of it over the whole screen; `left`: how much of it is still there
/// (1 till it goes). Back: what can be clicked, and SIZE's place.
fn draw(p: &Painter, v: &View, screen: Rect, left: f32) -> (Vec<(Rect, Hit)>, Pos2, f32) {
    let k = (screen.width() / SIZE.x).min(screen.height() / SIZE.y);
    let [accent, light] = v.colors;
    let o = screen.center() - SIZE * k / 2.0;
    // Dark, with a little of the accent from above.
    let mut back = egui::Mesh::default();
    let (top, low) = (Color32::from_rgb(19, 22, 32), Color32::from_rgb(11, 12, 18));
    let mix = |c: u8, a: u8| (c as f32 + a as f32 * 0.16) as u8;
    let tint = Color32::from_rgb(mix(top.r(), accent.r()), mix(top.g(), accent.g()), mix(top.b(), accent.b()));
    for (at, c) in [(screen.left_top(), top), (screen.right_top(), tint), (screen.left_bottom(), low), (screen.right_bottom(), low)] {
        back.colored_vertex(at, c.gamma_multiply(left));
    }
    back.add_triangle(0, 1, 2);
    back.add_triangle(1, 3, 2);
    p.add(Shape::mesh(back));

    // The page slides in from where it lies.
    let t = (v.since.elapsed().as_secs_f32() / IN).min(1.0);
    let ease = 1.0 - (1.0 - t).powi(3);
    let mut page = p.clone();
    page.multiply_opacity(ease * left);
    let aside = (1.0 - ease) * if v.back { -46.0 } else { 46.0 };
    let pen = Pen { p: &page, o: o + vec2(aside * k, 0.0), k, accent, light, hover: v.hover, hits: RefCell::default() };
    match v.page {
        Page::Hello => hello(&pen, v),
        Page::Guide => guide(&pen, v),
        Page::Finger if v.keys => windows(&pen, v),
        Page::Finger => finger(&pen, v),
        Page::Modes => modes(&pen, v),
        Page::Looks => looks(&pen, v),
    }
    let hits = pen.hits.into_inner();

    // How far it is, and what the buttons do: these stay.
    let mut still = p.clone();
    still.multiply_opacity(left);
    let pen = Pen { p: &still, o, k, accent, light, hover: v.hover, hits: RefCell::new(hits) };
    let n = Page::ALL.iter().position(|p| *p == v.page).unwrap_or(0);
    for i in 0..Page::ALL.len() {
        let (x, w) = (80.0 + i as f32 * 52.0, 44.0);
        pen.p.rect_filled(pen.rect(x, 52.0, w, 5.0), 2.5 * k, if i <= n { accent } else { Color32::from_white_alpha(28) });
    }
    let (yes, no, skip) = if v.keys { ("Enter", "Esc", "Del") } else { (v.cap("a"), v.cap("b"), v.cap("view")) };
    let next = match v.page {
        Page::Hello => "Начать",
        Page::Looks => "Готово",
        _ => "Дальше",
    };
    let mut x = 80.0;
    x += pen.key(x, yes, next, true, FG, Hit::Next) + 30.0;
    if v.page != Page::Hello {
        pen.key(x, no, "Назад", false, DIM, Hit::Back);
    }
    if v.page != Page::Looks {
        let words = if v.page == Page::Hello { "Пропустить" } else { "Пропустить остальное" };
        let g = |t: &str, s: f32| pen.p.layout_no_wrap(t.to_owned(), FontId::proportional(s * k), FG).size().x / k;
        let w = (g(skip, 15.0) + 20.0).max(32.0) + 10.0 + g(words, 16.0);
        pen.key(1200.0 - w, skip, words, false, DIM, Hit::Skip);
    }
    (pen.hits.into_inner(), o, k)
}

fn hello(d: &Pen, v: &View) {
    d.head("Привет! Это pad-shell", "Всё здесь делается с геймпада, а клавиатура, мышь и касания тоже работают. Пять коротких экранов покажут главное, на это уйдёт около минуты.", 760.0);
    if v.keys {
        d.picture(v, 180.0, 280.0, 1.2, &[], true);
    } else {
        d.picture(v, 200.0, 246.0, 1.1, &[], true);
    }
    let words = match &v.pad {
        Some(p) => format!("Геймпад: {p}"),
        None => "Геймпада пока нет: покажу клавиши. Подключите его в любой момент".into(),
    };
    d.text(640.0, 612.0, Align2::CENTER_CENTER, &words, 16.0, DIM);
}

/// Rows to try, the picture of the one in focus beside.
fn table(d: &Pen, v: &View, rows: &[Row], done: &[bool]) {
    for (i, r) in rows.iter().enumerate() {
        let y = 222.0 + i as f32 * 67.0;
        d.card(80.0, y, 560.0, 58.0, i == v.at);
        d.hit(d.rect(80.0, y, 560.0, 58.0), Hit::Try(i), 18.0);
        let m = y + 29.0;
        let mut x = 98.0;
        for (n, c) in r.caps.iter().enumerate() {
            if n > 0 {
                x += d.text(x, m, Align2::LEFT_CENTER, "+", 16.0, DIM) + 8.0;
            }
            x += d.cap(x, m, c, n == 0 && c == v.guide()) + 8.0;
        }
        if r.hold {
            d.text(x, m, Align2::LEFT_CENTER, "держать", 13.0, DIM);
        }
        d.text(if v.keys { 368.0 } else { 330.0 }, m, Align2::LEFT_CENTER, r.what, 17.0, FG);
        d.tick(612.0, m, done.get(i).copied().unwrap_or(false));
    }
    let Some(now) = rows.get(v.at) else { return };
    let main = now.caps.first().is_some_and(|c| c == v.guide());
    if v.keys {
        d.picture(v, 664.0, 330.0, 0.7, &now.lit, main);
    } else {
        d.picture(v, 670.0, 290.0, 0.72, &now.lit, main);
    }
}

fn guide(d: &Pen, v: &View) {
    d.head(&format!("Главная {}: {}", if v.keys { "клавиша" } else { "кнопка" }, v.guide()), "Нажмите её коротко или держите вместе с другой. Попробуйте прямо сейчас: здесь ничего не закроется.", 1040.0);
    table(d, v, &v.rows, &v.tried);
    if !v.keys {
        d.text(940.0, 560.0, Align2::CENTER_CENTER, "В игре список приложений открывается", 15.0, DIM);
        d.text(940.0, 582.0, Align2::CENTER_CENTER, "удержанием, чтобы не выскочил случайно", 15.0, DIM);
    }
}

fn windows(d: &Pen, v: &View) {
    d.head("Окна с клавиатуры", "Окна сами встают рядом. Попробуйте: настоящие окна сейчас не двигаются.", 1040.0);
    table(d, v, &v.windows, &v.moved);
    d.text(932.0, 540.0, Align2::CENTER_CENTER, "Мышью можно тянуть границу между окнами", 15.0, DIM);
}

fn finger(d: &Pen, v: &View) {
    d.head("Палец на стике", "Там, где нужен сенсорный экран, стик водит по нему пальцем.", 1040.0);
    let rows: [(&[&str], &str); 4] = [
        (&["guide", "r3"], "Палец появится, ещё раз — уйдёт"),
        (&["stick"], "Вести палец"),
        (&["rb"], "Коснуться, с движением — тянуть"),
        (&["rt"], "Лупа под пальцем"),
    ];
    for (i, (keys, what)) in rows.iter().enumerate() {
        let m = 238.0 + i as f32 * 58.0;
        let mut x = 80.0;
        for (n, id) in keys.iter().enumerate() {
            if n > 0 {
                x += d.text(x, m, Align2::LEFT_CENTER, "+", 16.0, DIM) + 8.0;
            }
            x += match *id {
                "guide" => d.cap(x, m, v.guide(), true),
                "stick" => d.cap(x, m, "Правый стик", false),
                id => d.cap(x, m, v.cap(id), false),
            } + 8.0;
        }
        d.text(236.0, m, Align2::LEFT_CENTER, what, 17.0, FG);
    }
    d.picture(v, 70.0, 448.0, 0.56, &["r3".into(), "rb".into(), "rt".into()], true);

    // The field to try it on.
    let (fx, fy, fw, fh) = (FIELD.left(), FIELD.top(), FIELD.width(), FIELD.height());
    d.card(fx, fy, fw, fh, v.finger);
    let first = !v.finger && v.done == [false; 3];
    d.text(fx + 24.0, fy + 30.0, Align2::LEFT_CENTER, &if first { format!("Сначала нажмите {} + R3", v.guide()) } else { "Попробуйте".into() }, 17.0, FG);
    let left = v.done.iter().filter(|d| !**d).count();
    d.text(fx + fw - 24.0, fy + 30.0, Align2::RIGHT_CENTER, &if left == 0 { "Всё получилось!".to_owned() } else { format!("осталось {left}") }, 15.0, if left == 0 { GOOD } else { DIM });
    for (i, (t, x)) in [("Коснитесь", 0.0), ("Подержите", 1.0)].into_iter().enumerate() {
        let q = View::place(x as usize);
        let x = q.left();
        let r = d.rect(x, q.top(), q.width(), q.height());
        d.p.rect(r, 16.0 * d.k, if v.done[i] { GOOD.gamma_multiply(0.16) } else { Color32::from_rgb(36, 41, 56) }, Stroke::new(1.0, Color32::from_white_alpha(24)), StrokeKind::Inside);
        d.text(x + 135.0, fy + 108.0, Align2::CENTER_CENTER, t, 18.0, FG);
        d.tick(x + 135.0, fy + 148.0, v.done[i]);
        // How long it is held so far.
        if let Some((n, since, _)) = v.held && n == i && i == 1 && !v.done[1] {
            let t = (since.elapsed().as_secs_f32() / HELD.as_secs_f32()).min(1.0);
            let arc = (0..=24).map(|n| d.at(x + 135.0, fy + 148.0) + Vec2::angled(std::f32::consts::TAU * (t * n as f32 / 24.0 - 0.25)) * 11.0 * d.k).collect();
            d.p.add(Shape::line(arc, Stroke::new(3.0 * d.k, d.light)));
        }
    }
    let (x0, x1, y) = TRACK;
    d.text((x0 + x1) / 2.0, fy + 232.0, Align2::CENTER_CENTER, "Перетащите кружок до конца", 16.0, DIM);
    d.p.rect_filled(d.rect(x0 - 30.0, y - 30.0, x1 - x0 + 60.0, 60.0), 30.0 * d.k, Color32::from_rgb(36, 41, 56));
    d.p.circle_stroke(d.at(x1, y), 20.0 * d.k, Stroke::new(2.0 * d.k, Color32::from_white_alpha(60)));
    d.p.circle_filled(d.at(v.ball_at(), y), 22.0 * d.k, if v.done[2] { GOOD } else { d.accent });
    if !v.done[2] && v.ball == 0.0 {
        for i in 0..3 {
            let x = x0 + 46.0 + i as f32 * 16.0;
            d.p.add(Shape::line([(-4.0, -7.0), (3.0, 0.0), (-4.0, 7.0)].map(|(a, b)| d.at(x + a, y + b)).to_vec(), Stroke::new(2.0 * d.k, Color32::from_white_alpha(110 - i * 30))));
        }
    }
}

/// A little screen: the dock and what is under it.
fn screen(d: &Pen, r: Rect, bottom: bool, bubble: bool, pc: bool) {
    let k = r.width() / 480.0;
    d.p.rect_filled(r, 4.0 * d.k, Color32::from_rgb(38, 46, 70));
    let gap = if bubble { 7.0 } else { 0.0 };
    let bar_h = 22.0;
    let y = if bottom { 270.0 - bar_h - gap } else { gap };
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(r.min + vec2(x, y) * k, vec2(w, h) * k);
    let used = bar_h + gap;
    let (y0, y1) = if bottom { (0.0, 270.0 - used) } else { (used, 270.0) };
    let window = |x: f32, y: f32, w: f32, h: f32, on: bool| {
        let w = at(x, y, w, h);
        d.p.rect(w, 7.0 * k, Color32::from_rgb(24, 27, 37), Stroke::new(if on { 2.0 } else { 1.0 } * k, if on { d.accent } else { Color32::from_white_alpha(30) }), StrokeKind::Inside);
        for (i, len) in [0.55, 0.8, 0.7, 0.4].into_iter().enumerate() {
            let y = w.top() + (16.0 + i as f32 * 13.0) * k;
            if y + 6.0 * k < w.bottom() {
                d.p.rect_filled(Rect::from_min_size(pos2(w.left() + 12.0 * k, y), vec2((w.width() - 24.0 * k) * len, 5.0 * k)), 2.5 * k, Color32::from_white_alpha(if i == 0 { 70 } else { 28 }));
            }
        }
    };
    if pc {
        let h = y1 - y0 - 16.0;
        window(8.0, y0 + 8.0, 270.0, h, true);
        window(286.0, y0 + 8.0, 186.0, h / 2.0 - 4.0, false);
        window(286.0, y0 + 12.0 + h / 2.0, 186.0, h / 2.0 - 4.0, false);
        // The apps dock over them.
        let (w, y) = (150.0, y1 - 38.0);
        d.p.rect_filled(at(240.0 - w / 2.0, y, w, 30.0), 10.0 * k, Color32::from_rgba_unmultiplied(14, 16, 22, 235));
        for i in 0..5 {
            let c = [d.accent, Color32::from_rgb(214, 118, 40), Color32::from_rgb(58, 158, 88), Color32::from_rgb(128, 92, 222), Color32::from_rgb(104, 112, 130)][i];
            d.p.rect_filled(at(240.0 - w / 2.0 + 10.0 + i as f32 * 27.0, y + 5.0, 20.0, 20.0), 6.0 * k, c);
        }
    }
    let bar = at(gap, y, 480.0 - gap * 2.0, bar_h);
    d.p.rect_filled(bar, if bubble { 9.0 * k } else { 0.0 }, Color32::from_rgba_unmultiplied(14, 16, 22, 240));
    let m = bar.center().y;
    for i in 0..3 {
        let w = if i == 0 { 16.0 } else { 6.0 };
        let x = bar.left() + (12.0 + if i == 0 { 0.0 } else { 12.0 + i as f32 * 10.0 }) * k;
        d.p.rect_filled(Rect::from_min_size(pos2(x, m - 3.0 * k), vec2(w, 6.0) * k), 3.0 * k, if i == 0 { d.accent } else { Color32::from_white_alpha(90) });
    }
    d.p.text(bar.center(), Align2::CENTER_CENTER, "19:42", FontId::proportional(12.0 * k), FG);
    d.p.text(pos2(bar.right() - 10.0 * k, m), Align2::RIGHT_CENTER, "86 %", FontId::proportional(11.0 * k), DIM);
}

/// A choice in a row of them; where the one after it starts.
fn choice(d: &Pen, x: f32, y: f32, t: &str, on: bool, h: Hit) -> f32 {
    let g = d.p.layout_no_wrap(t.to_owned(), FontId::proportional(16.0 * d.k), if on { Color32::WHITE } else { FG });
    let w = g.size().x / d.k + 32.0;
    d.p.rect_filled(d.rect(x, y - 19.0, w, 38.0), 11.0 * d.k, if on { d.accent } else { KEY });
    d.hit(d.rect(x, y - 19.0, w, 38.0), h, 11.0);
    let c = d.at(x + w / 2.0, y);
    d.p.galley(c - g.size() / 2.0, g, FG);
    x + w + 8.0
}

fn modes(d: &Pen, v: &View) {
    d.head("Консоль и ПК", "Два вида одного и того же рабочего места. Открытые приложения при переходе остаются на своих столах.", 1040.0);
    for (i, (name, words)) in [("Консоль", "Одно приложение на весь экран. Для игр и дивана."), ("ПК", "Окна рядом и док с приложениями. Для мыши и клавиатуры.")].into_iter().enumerate() {
        let x = 80.0 + i as f32 * 572.0;
        d.card(x, 210.0, 548.0, 314.0, (i == 1) == v.pc);
        d.hit(d.rect(x, 210.0, 548.0, 314.0), Hit::Pc(i == 1), 18.0);
        let r = d.rect(x + 78.0, 228.0, 392.0, 220.5);
        if i == 0 {
            // One app, and nothing else.
            d.p.rect_filled(r, 4.0 * d.k, Color32::from_rgb(38, 46, 70));
            let p = d.p.with_clip_rect(r);
            for n in 0..4 {
                let w = if n == 0 { 128.0 } else { 74.0 };
                let x = x + 96.0 + if n == 0 { 0.0 } else { 54.0 + n as f32 * 86.0 };
                let c = [d.accent, Color32::from_rgb(92, 72, 140), Color32::from_rgb(44, 110, 96), Color32::from_rgb(150, 92, 58)][n];
                p.rect_filled(d.rect(x, if n == 0 { 268.0 } else { 304.0 }, w, if n == 0 { 128.0 } else { 92.0 }), 9.0 * d.k, c.gamma_multiply(if n == 0 { 1.0 } else { 0.75 }));
            }
            d.p.rect_filled(d.rect(x + 96.0, 412.0, 150.0, 7.0), 3.5 * d.k, Color32::from_white_alpha(80));
            d.p.rect_filled(d.rect(x + 96.0, 425.0, 90.0, 6.0), 3.0 * d.k, Color32::from_white_alpha(36));
        } else {
            screen(d, r, v.bottom, v.bubble, true);
        }
        d.text(x + 24.0, 474.0, Align2::LEFT_CENTER, name, 20.0, FG);
        d.text(x + 24.0, 501.0, Align2::LEFT_CENTER, words, 15.0, DIM);
    }
    let y = 560.0;
    let button = if v.keys { None } else { v.toggle };
    if let Some(b) = button {
        let mut x = 80.0;
        x += d.cap(x, y, v.guide(), true) + 8.0;
        x += d.text(x, y, Align2::LEFT_CENTER, "+", 16.0, DIM) + 8.0;
        x += d.cap(x, y, v.cap(b), false) + 12.0;
        d.text(x, y, Align2::LEFT_CENTER, "Перейти туда и обратно", 17.0, FG);
    } else {
        d.text(80.0, y, Align2::LEFT_CENTER, "Перейти туда и обратно: плитка «Консоль / ПК» в панели управления", 17.0, FG);
    }
    d.text(80.0, 610.0, Align2::LEFT_CENTER, "При входе в систему", 17.0, DIM);
    let mut x = 276.0;
    for (i, t) in ["Сам решит", "Консоль", "ПК"].into_iter().enumerate() {
        x = choice(d, x, 610.0, t, v.start == i, Hit::Start(i));
    }
    d.text(x + 8.0, 610.0, Align2::LEFT_CENTER, if v.start == 0 { "с геймпадом — как в прошлый раз, без него — ПК" } else { "" }, 15.0, DIM);
}

fn looks(d: &Pen, v: &View) {
    d.head("Вид", "Меняется сразу. Остальное найдётся в настройках: размер, прозрачность, скругления, что лежит на доке.", 1040.0);
    screen(d, d.rect(640.0, 214.0, 560.0, 315.0), v.bottom, v.bubble, true);
    let rows = ["Цвет", "Где док", "Форма дока"];
    for (i, name) in rows.into_iter().enumerate() {
        let y = [214.0, 344.0, 440.0][i];
        d.card(80.0, y, 530.0, [118.0, 84.0, 84.0][i], v.row == i);
        d.hits.borrow_mut().push((d.rect(80.0, y, 530.0, [118.0, 84.0, 84.0][i]), Hit::Row(i)));
        d.text(102.0, y + if i == 0 { 28.0 } else { 42.0 }, Align2::LEFT_CENTER, name, 17.0, FG);
        match i {
            0 => {
                d.text(588.0, y + 28.0, Align2::RIGHT_CENTER, ACCENTS[v.accent].2, 15.0, DIM);
                for n in 0..9 {
                    let c = ACCENTS[n].3[0];
                    let c = Color32::from_rgb(c.0, c.1, c.2);
                    let at = d.at(121.0 + n as f32 * 56.0, y + 76.0);
                    d.p.circle_filled(at, 16.0 * d.k, c);
                    d.hit(Rect::from_center_size(at, Vec2::splat(48.0 * d.k)), Hit::Accent(n), 24.0);
                    if n == v.accent {
                        d.p.circle_stroke(at, 21.0 * d.k, Stroke::new(2.5 * d.k, Color32::WHITE));
                    }
                }
            }
            n => {
                let mut x = 280.0;
                let on = if n == 1 { v.bottom } else { v.bubble };
                for (j, t) in [["Сверху", "Снизу"], ["От края до края", "Остров"]][n - 1].into_iter().enumerate() {
                    x = choice(d, x, y + 42.0, t, (j == 1) == on, if n == 1 { Hit::Bottom(j == 1) } else { Hit::Bubble(j == 1) });
                }
            }
        }
    }
    d.text(80.0, 574.0, Align2::LEFT_CENTER, "Показать это знакомство снова: Настройки → Система → Об устройстве", 15.0, DIM);
    if v.others {
        let how = if v.keys { "" } else { ", или держите Xbox при включении" };
        d.text(80.0, 598.0, Align2::LEFT_CENTER, &format!("Другая оболочка (Plasma, Steam…): Питание → Другая оболочка{how}"), 15.0, DIM);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chord::Dir;

    fn view(style: Style, pad: bool) -> View {
        let name = match style {
            Style::Xbox => "ROG Xbox Ally X",
            Style::Ps => "DualSense",
            Style::Steam => "Steam Controller",
        };
        View::new(&Config::default(), style, pad.then(|| name.into()))
    }

    #[test]
    fn it_comes_once_and_only_on_a_new_system() {
        assert_eq!(decide(None, true), (false, "done".into()));
        assert_eq!(decide(None, false), (true, "1".into()));
        // Not finished: again, but not for ever.
        assert_eq!(decide(Some("1"), true), (true, "2".into()));
        assert_eq!(decide(Some("2\n"), true), (true, "3".into()));
        assert_eq!(decide(Some("3"), true), (false, "done".into()));
        assert_eq!(decide(Some("done"), false), (false, "done".into()));
        assert_eq!(decide(Some(""), false), (false, "done".into()));
    }

    #[test]
    fn chords_are_ticked_by_what_the_shell_hears() {
        let mut v = view(Style::Xbox, true);
        // Not on its page: nothing.
        v.act(Action::Menu);
        v.page = Page::Guide;
        assert_eq!(v.rows.len(), 6);
        assert!(v.tried.iter().all(|t| !t));
        v.act(Action::Menu);
        assert_eq!(v.at, 1);
        // Either of the two.
        v.act(Action::WsNext);
        assert_eq!((v.tried[1], v.at), (true, 2));
        for a in [Action::QuickSettings, Action::Osk, Action::Fullscreen, Action::Close] {
            v.act(a);
        }
        assert!(v.tried.iter().all(|t| *t));
    }

    #[test]
    fn the_user_s_own_buttons_are_shown() {
        let mut cfg = Config::default();
        cfg.pad_keys.insert("y".into(), "panel".into());
        cfg.pad_keys.insert("menu".into(), "none".into());
        let v = View::new(&cfg, Style::Xbox, Some("x".into()));
        let panel = v.rows.iter().find(|r| r.acts == [Action::QuickSettings]).unwrap();
        assert_eq!(panel.caps, ["Xbox", "Y"]);
        // Nothing opens the keyboard any more.
        assert!(!v.rows.iter().any(|r| r.acts == [Action::Osk]));
    }

    #[test]
    fn without_a_pad_the_keys() {
        let mut v = view(Style::Xbox, false);
        assert!(v.keys);
        assert_eq!(v.rows[0].caps, ["Super"]);
        assert_eq!(v.rows.len(), 6);
        assert_eq!(v.windows.len(), 5);
        assert_eq!(v.windows[1].caps, ["Super", "Shift", "стрелки"]);
        v.page = Page::Finger;
        assert_eq!(v.act(Action::PointerMode), Then::Nothing);
        v.act(Action::MoveWin(Dir::Up));
        assert!(v.moved[1]);
        // A pad is not told of while there is none.
        v.by(false, Config::default);
        assert!(v.keys);
        v.pad = Some("x".into());
        v.by(false, Config::default);
        assert!(!v.keys && v.rows[0].caps == ["Xbox"]);
    }

    #[test]
    fn the_finger_is_let_go_of_with_its_page() {
        let mut v = view(Style::Xbox, true);
        assert_eq!(v.act(Action::PointerMode), Then::Nothing);
        v.go(1);
        v.go(1);
        assert_eq!(v.act(Action::PointerMode), Then::Finger(true));
        v.finger = true;
        // A tap, and a drag to the end.
        v.down(View::place(0).center());
        v.up();
        v.down(pos2(TRACK.0 + 5.0, TRACK.2));
        v.drag(pos2(900.0, TRACK.2 + 20.0));
        assert!(!v.done[2] && v.ball > 0.4);
        v.up();
        assert_eq!(v.ball, 0.0);
        // Taken from beside it, and by coming to it with the finger down;
        // not by a pointer that only passes.
        v.down(pos2(TRACK.0 + 60.0, TRACK.2 - 40.0));
        assert!(v.held.is_some());
        v.up();
        v.drag(pos2(TRACK.0, TRACK.2));
        assert!(v.held.is_none());
        v.down(pos2(TRACK.0 + 20.0, TRACK.2 + 90.0));
        assert!(v.held.is_none());
        v.drag(pos2(TRACK.0, TRACK.2));
        v.drag(pos2(TRACK.1 + 30.0, TRACK.2));
        assert_eq!(v.done, [true, false, true]);
        // Held long enough.
        v.held = Some((1, Instant::now() - HELD, 0.0));
        assert!(v.tick() && v.done[1]);
        assert_eq!(v.go(1), Then::Finger(false));
        v.go(1);
        assert_eq!(v.go(1), Then::Close);
    }

    /// The screens as pictures, without a window:
    /// INTRO_LOOKS=<dir> cargo test intro_looks -- --ignored
    #[test]
    #[ignore]
    fn intro_looks() {
        let dir = std::path::PathBuf::from(std::env::var("INTRO_LOOKS").expect("INTRO_LOOKS"));
        let with = |style, pad, page, f: fn(&mut View)| {
            let mut v = view(style, pad);
            v.page = page;
            v.since = Instant::now() - Duration::from_secs(5);
            f(&mut v);
            v
        };
        let all = [
            ("1-hello", with(Style::Xbox, true, Page::Hello, |_| {})),
            ("2-guide", with(Style::Xbox, true, Page::Guide, |v| {
                v.tried[0] = true;
                v.at = 1;
            })),
            ("3-finger", with(Style::Xbox, true, Page::Finger, |v| {
                v.done = [true, false, false];
                v.finger = true;
                v.held = Some((1, Instant::now() - Duration::from_millis(300), 0.0));
            })),
            ("4-modes", with(Style::Xbox, true, Page::Modes, |_| {})),
            ("5-looks", with(Style::Steam, true, Page::Looks, |v| v.row = 2)),
            ("2-guide-dualsense", with(Style::Ps, true, Page::Guide, |v| v.at = 1)),
            ("k1-hello", with(Style::Xbox, false, Page::Hello, |_| {})),
            ("k2-guide", with(Style::Xbox, false, Page::Guide, |v| v.at = 3)),
            ("k3-windows", with(Style::Xbox, false, Page::Finger, |v| v.at = 1)),
            ("k4-modes", with(Style::Xbox, false, Page::Modes, |v| v.pc = true)),
        ];
        let ctx = crate::osk::fonted();
        for (name, v) in all {
            let (w, h) = (1920u32, 1080u32);
            let img = crate::soft_test::paint(&ctx, w, h, 1.5, |p, r| {
                draw(p, &v, r, 1.0);
            });
            crate::capture::save_png(&crate::capture::Rgba { w, h, data: img }, &dir.join(format!("{name}.png"))).unwrap();
        }
    }
}
