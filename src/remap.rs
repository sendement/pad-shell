//! What the pad's buttons are in games: one map for all of them, or a
//! game's own. Kept in ~/.config/pad-shell/buttons.toml, chosen on the page
//! "Gamepad in games", followed by the daemon's thread (`spawn`), which
//! tells `pad` the map for the window in front.
//!
//! Steam may have a layout of its own for the game. It then hides our pad
//! from it (SDL_GAMECONTROLLER_IGNORE_DEVICES) and gives one it makes from
//! ours: whatever we change would be changed again. So with "auto" the pad
//! goes to such games as it is.

use crate::chord::Btn;
use crate::dummy::Style;
use crate::finger::{Mode as Use, Pad};
use crate::lenta::Lang;
use anyhow::{Context, Result};
use evdev::KeyCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

mod kept;

pub const PAGE: &str = "buttons";
const ONE: &str = "buttons:";
const GYRO: &str = "buttons:gyro";
/// The pad's picture, the games with layouts of their own.
const MORE: &str = "buttons:apps";
const RING: &str = "buttons:ring";
/// Its lines: "buttons:ring:0".
const HOT: &str = "buttons:ring:";
/// More would be too narrow to hit.
const HOTS: usize = 10;
/// How the pad is drawn: config.toml's.
const LOOK: &str = "pad_look";

/// Buttons that can be something else: id, name.
const BUTTONS: [(Btn, &str, &str, &str); 20] = [
    (Btn::A, "a", "A", "A"),
    (Btn::B, "b", "B", "B"),
    (Btn::X, "x", "X", "X"),
    (Btn::Y, "y", "Y", "Y"),
    (Btn::L1, "lb", "LB", "LB"),
    (Btn::R1, "rb", "RB", "RB"),
    (Btn::L2, "lt", "LT", "LT"),
    (Btn::R2, "rt", "RT", "RT"),
    (Btn::L3, "l3", "L3 (left stick pressed)", "L3 (нажатие левого стика)"),
    (Btn::R3, "r3", "R3 (right stick pressed)", "R3 (нажатие правого стика)"),
    (Btn::Up, "up", "D-pad up", "Крестовина вверх"),
    (Btn::Down, "down", "D-pad down", "Крестовина вниз"),
    (Btn::Left, "left", "D-pad left", "Крестовина влево"),
    (Btn::Right, "right", "D-pad right", "Крестовина вправо"),
    (Btn::Select, "view", "View", "View"),
    (Btn::Start, "menu", "Menu", "Menu"),
    (Btn::Paddle1, "pl", "Left paddle", "Левый лепесток"),
    (Btn::Paddle2, "pr", "Right paddle", "Правый лепесток"),
    (Btn::Paddle3, "pl2", "Lower left paddle", "Нижний левый лепесток"),
    (Btn::Paddle4, "pr2", "Lower right paddle", "Нижний правый лепесток"),
];

fn paddle(b: Btn) -> bool {
    matches!(b, Btn::Paddle1 | Btn::Paddle2) || lower(b)
}

/// Only a pad with four paddles has these.
fn lower(b: Btn) -> bool {
    matches!(b, Btn::Paddle3 | Btn::Paddle4)
}

/// Keys a button can press, as they are named on the page.
pub const KEYS: &[(KeyCode, &str, &str)] = &[
    (KeyCode::KEY_SPACE, "Space", "Пробел"),
    (KeyCode::KEY_ENTER, "Enter", "Enter"),
    (KeyCode::KEY_ESC, "Esc", "Esc"),
    (KeyCode::KEY_TAB, "Tab", "Tab"),
    (KeyCode::KEY_BACKSPACE, "Backspace", "Backspace"),
    (KeyCode::KEY_LEFTSHIFT, "Shift", "Shift"),
    (KeyCode::KEY_LEFTCTRL, "Ctrl", "Ctrl"),
    (KeyCode::KEY_LEFTALT, "Alt", "Alt"),
    (KeyCode::KEY_CAPSLOCK, "Caps Lock", "Caps Lock"),
    (KeyCode::KEY_UP, "Arrow up", "Стрелка вверх"),
    (KeyCode::KEY_DOWN, "Arrow down", "Стрелка вниз"),
    (KeyCode::KEY_LEFT, "Arrow left", "Стрелка влево"),
    (KeyCode::KEY_RIGHT, "Arrow right", "Стрелка вправо"),
    (KeyCode::KEY_A, "A", "A"),
    (KeyCode::KEY_B, "B", "B"),
    (KeyCode::KEY_C, "C", "C"),
    (KeyCode::KEY_D, "D", "D"),
    (KeyCode::KEY_E, "E", "E"),
    (KeyCode::KEY_F, "F", "F"),
    (KeyCode::KEY_G, "G", "G"),
    (KeyCode::KEY_H, "H", "H"),
    (KeyCode::KEY_I, "I", "I"),
    (KeyCode::KEY_J, "J", "J"),
    (KeyCode::KEY_K, "K", "K"),
    (KeyCode::KEY_L, "L", "L"),
    (KeyCode::KEY_M, "M", "M"),
    (KeyCode::KEY_N, "N", "N"),
    (KeyCode::KEY_O, "O", "O"),
    (KeyCode::KEY_P, "P", "P"),
    (KeyCode::KEY_Q, "Q", "Q"),
    (KeyCode::KEY_R, "R", "R"),
    (KeyCode::KEY_S, "S", "S"),
    (KeyCode::KEY_T, "T", "T"),
    (KeyCode::KEY_U, "U", "U"),
    (KeyCode::KEY_V, "V", "V"),
    (KeyCode::KEY_W, "W", "W"),
    (KeyCode::KEY_X, "X", "X"),
    (KeyCode::KEY_Y, "Y", "Y"),
    (KeyCode::KEY_Z, "Z", "Z"),
    (KeyCode::KEY_1, "1", "1"),
    (KeyCode::KEY_2, "2", "2"),
    (KeyCode::KEY_3, "3", "3"),
    (KeyCode::KEY_4, "4", "4"),
    (KeyCode::KEY_5, "5", "5"),
    (KeyCode::KEY_6, "6", "6"),
    (KeyCode::KEY_7, "7", "7"),
    (KeyCode::KEY_8, "8", "8"),
    (KeyCode::KEY_9, "9", "9"),
    (KeyCode::KEY_0, "0", "0"),
    (KeyCode::KEY_MINUS, "-", "-"),
    (KeyCode::KEY_EQUAL, "=", "="),
    (KeyCode::KEY_LEFTBRACE, "[", "["),
    (KeyCode::KEY_RIGHTBRACE, "]", "]"),
    (KeyCode::KEY_SEMICOLON, ";", ";"),
    (KeyCode::KEY_APOSTROPHE, "'", "'"),
    (KeyCode::KEY_GRAVE, "` (tilde)", "` (тильда)"),
    (KeyCode::KEY_BACKSLASH, "\\", "\\"),
    (KeyCode::KEY_COMMA, ",", ","),
    (KeyCode::KEY_DOT, ".", "."),
    (KeyCode::KEY_SLASH, "/", "/"),
    (KeyCode::KEY_F1, "F1", "F1"),
    (KeyCode::KEY_F2, "F2", "F2"),
    (KeyCode::KEY_F3, "F3", "F3"),
    (KeyCode::KEY_F4, "F4", "F4"),
    (KeyCode::KEY_F5, "F5", "F5"),
    (KeyCode::KEY_F6, "F6", "F6"),
    (KeyCode::KEY_F7, "F7", "F7"),
    (KeyCode::KEY_F8, "F8", "F8"),
    (KeyCode::KEY_F9, "F9", "F9"),
    (KeyCode::KEY_F10, "F10", "F10"),
    (KeyCode::KEY_F11, "F11", "F11"),
    (KeyCode::KEY_F12, "F12", "F12"),
    (KeyCode::KEY_INSERT, "Insert", "Insert"),
    (KeyCode::KEY_DELETE, "Delete", "Delete"),
    (KeyCode::KEY_HOME, "Home", "Home"),
    (KeyCode::KEY_END, "End", "End"),
    (KeyCode::KEY_PAGEUP, "Page Up", "Page Up"),
    (KeyCode::KEY_PAGEDOWN, "Page Down", "Page Down"),
    (KeyCode::KEY_KP0, "Numpad 0", "Цифровая 0"),
    (KeyCode::KEY_KP1, "Numpad 1", "Цифровая 1"),
    (KeyCode::KEY_KP2, "Numpad 2", "Цифровая 2"),
    (KeyCode::KEY_KP3, "Numpad 3", "Цифровая 3"),
    (KeyCode::KEY_KP4, "Numpad 4", "Цифровая 4"),
    (KeyCode::KEY_KP5, "Numpad 5", "Цифровая 5"),
    (KeyCode::KEY_KP6, "Numpad 6", "Цифровая 6"),
    (KeyCode::KEY_KP7, "Numpad 7", "Цифровая 7"),
    (KeyCode::KEY_KP8, "Numpad 8", "Цифровая 8"),
    (KeyCode::KEY_KP9, "Numpad 9", "Цифровая 9"),
];

const MODS: [(KeyCode, &str, &str); 3] = [(KeyCode::KEY_LEFTCTRL, "ctrl", "Ctrl"), (KeyCode::KEY_LEFTSHIFT, "shift", "Shift"), (KeyCode::KEY_LEFTALT, "alt", "Alt")];

const MOUSE: [(KeyCode, &str, &str, &str); 5] = [
    (KeyCode::BTN_LEFT, "left", "Left button", "Левая кнопка мыши"),
    (KeyCode::BTN_RIGHT, "right", "Right button", "Правая кнопка мыши"),
    (KeyCode::BTN_MIDDLE, "middle", "Middle button", "Средняя кнопка мыши"),
    (KeyCode::BTN_SIDE, "back", "Back button", "Боковая кнопка мыши «назад»"),
    (KeyCode::BTN_EXTRA, "forward", "Forward button", "Боковая кнопка мыши «вперёд»"),
];

/// The language, and whose names the buttons go by.
struct Say {
    lang: Lang,
    style: Style,
    /// The style is by what is plugged in.
    auto: bool,
}

impl std::ops::Deref for Say {
    type Target = Lang;
    fn deref(&self) -> &Lang {
        &self.lang
    }
}

impl Say {
    /// Of a place on the pad: a stick is more than its press.
    fn place(&self, b: Btn) -> String {
        match b {
            Btn::L3 => self.t("Left stick", "Левый стик").to_owned(),
            Btn::R3 => self.t("Right stick", "Правый стик").to_owned(),
            b => self.button(b),
        }
    }

    fn button(&self, b: Btn) -> String {
        let other = match (self.style, b) {
            (Style::Xbox, _) => None,
            (Style::Ps, Btn::A) => Some(self.t("Cross", "Крестик")),
            (Style::Ps, Btn::B) => Some(self.t("Circle", "Круг")),
            (Style::Ps, Btn::X) => Some(self.t("Square", "Квадрат")),
            (Style::Ps, Btn::Y) => Some(self.t("Triangle", "Треугольник")),
            (Style::Ps, Btn::Select) => Some("Create"),
            (Style::Ps, Btn::Start) => Some("Options"),
            (Style::Steam, Btn::Paddle1) => Some(self.t("L4 (left paddle)", "L4 (левый лепесток)")),
            (Style::Steam, Btn::Paddle2) => Some(self.t("R4 (right paddle)", "R4 (правый лепесток)")),
            (Style::Steam, Btn::Paddle3) => Some(self.t("L5 (lower left paddle)", "L5 (нижний левый лепесток)")),
            (Style::Steam, Btn::Paddle4) => Some(self.t("R5 (lower right paddle)", "R5 (нижний правый лепесток)")),
            (_, Btn::L1) => Some("L1"),
            (_, Btn::R1) => Some("R1"),
            (_, Btn::L2) => Some("L2"),
            (_, Btn::R2) => Some("R2"),
            _ => None,
        };
        let usual = || BUTTONS.iter().find(|x| x.0 == b).map_or("", |x| self.t(x.2, x.3));
        other.unwrap_or_else(usual).to_owned()
    }
}

/// What a button is instead of itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Nothing,
    Pad(Btn),
    /// Modifiers first.
    Keys(Vec<KeyCode>),
    Mouse(KeyCode),
    /// While held, the ring of the layout's hotkeys is open.
    Ring,
}

/// Hotkeys in a ring: a name ("": as the target is called) and what is
/// pressed; they are pointed at with the right stick (and trackpad) or the
/// left one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ring {
    items: Vec<(String, Target)>,
    left: bool,
}

/// The names in it.
pub fn ring_words(ring: &Ring) -> Vec<String> {
    let l = say(&Lang(true));
    ring.items.iter().map(|(name, to)| if name.is_empty() { to.short(&l) } else { name.clone() }).collect()
}

pub type Map = HashMap<Btn, Target>;

/// What a stick is instead of itself.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Mode {
    #[default]
    Same,
    Other,
    Cross,
    /// Up, left, down, right.
    Keys([KeyCode; 4]),
    Mouse,
}

/// `sens`: how much comes of a tilt (1: the usual); `dead`: how far it is
/// to be pushed to count (of 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stick {
    mode: Mode,
    sens: f32,
    dead: f32,
}

impl Default for Stick {
    fn default() -> Stick {
        Stick { mode: Mode::Same, sens: 1.0, dead: 0.0 }
    }
}

/// What a button does besides by a plain press, each with how long it
/// takes to tell; `turbo`: what is held is let go of and pressed again,
/// that long each.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Timing {
    hold: Option<(Target, Duration)>,
    double: Option<(Target, Duration)>,
    turbo: Option<Duration>,
}

/// When turning the pad aims.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum When {
    #[default]
    Never,
    Always,
    /// While it is held; a thumb on a trackpad.
    Button(Btn),
    Touch(usize),
}

/// Aiming by turning the pad (see `gyro`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Gyro {
    when: When,
    /// The right stick's, not the mouse's.
    stick: bool,
    sens: f32,
    /// Of the stick's tilt, what games take for none (of 1).
    start: f32,
    /// Up is down.
    turned: bool,
}

/// What the mouse goes for a degree, and how fast to turn for the stick to
/// be at the edge, with the usual `sens`.
const COUNTS: f32 = 30.0;
const FULL: f32 = 150.0;
/// The pad tells of its turns no longer: the stick goes back.
const LOST: Duration = Duration::from_millis(60);

/// Everything that holds for a window.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rules {
    pub buttons: Map,
    /// Buttons that do more than one thing. The others wait for nothing.
    pub more: BTreeMap<Btn, Timing>,
    pub sticks: [Stick; 2],
    /// The trackpads: the right one, the left one.
    pub pads: [Pad; 2],
    pub gyro: Gyro,
    pub ring: Ring,
    /// Steam gives the program in front the pads it reads itself.
    pub steams: bool,
    /// It is a window of Steam's where it goes by the pads itself.
    pub steam_ui: bool,
}

const WASD: [KeyCode; 4] = [KeyCode::KEY_W, KeyCode::KEY_A, KeyCode::KEY_S, KeyCode::KEY_D];
const ARROWS: [KeyCode; 4] = [KeyCode::KEY_UP, KeyCode::KEY_LEFT, KeyCode::KEY_DOWN, KeyCode::KEY_RIGHT];

/// Id, name, the dead zone (percent) it starts with.
const MODES: [(&str, Mode, &str, &str, f64); 6] = [
    ("same", Mode::Same, "As it is", "Как есть", 0.0),
    ("wasd", Mode::Keys(WASD), "WASD", "WASD", 40.0),
    ("arrows", Mode::Keys(ARROWS), "Arrows", "Стрелки", 40.0),
    ("mouse", Mode::Mouse, "Mouse", "Мышь", 10.0),
    ("cross", Mode::Cross, "D-pad", "Крестовина", 40.0),
    ("other", Mode::Other, "Other stick", "Другой стик", 0.0),
];
/// The pointer, a second, with the stick at the edge and the usual `sens`.
const SPEED: f32 = 1200.0;

/// The trackpads' ids, as `finger` counts them.
const PADS: [&str; 2] = ["padr", "padl"];
/// Id, name, a few words of it.
const USES: [(&str, Use, &str, &str, &str, &str); 4] = [
    ("finger", Use::Finger, "Finger", "Палец", "a press touches", "нажатие касается"),
    ("mouse", Use::Mouse, "Mouse", "Мышь", "a press clicks", "нажатие кликает"),
    ("scroll", Use::Scroll, "Scroll", "Прокрутка", "a press: the wheel", "нажатие: колёсико"),
    ("none", Use::None, "Nothing", "Ничего", "turned off", "отключён"),
];

fn button(id: &str) -> Option<Btn> {
    BUTTONS.iter().find(|b| b.1 == id).map(|b| b.0)
}

impl Target {
    /// "none", "pad:a", "key:ctrl+KEY_C", "mouse:left".
    fn parse(s: &str) -> Option<Target> {
        if s == "none" {
            return Some(Target::Nothing);
        }
        if s == "ring" {
            return Some(Target::Ring);
        }
        let (kind, v) = s.split_once(':')?;
        match kind {
            "pad" => button(v).filter(|b| !paddle(*b)).map(Target::Pad),
            "mouse" => MOUSE.iter().find(|m| m.1 == v).map(|m| Target::Mouse(m.0)),
            "key" => {
                let (mods, key) = v.rsplit_once('+').unwrap_or(("", v));
                let mut all = Vec::new();
                for m in mods.split('+').filter(|m| !m.is_empty()) {
                    all.push(MODS.iter().find(|x| x.1 == m)?.0);
                }
                let k = KEYS.iter().find(|k| format!("{:?}", k.0) == key)?.0;
                if !all.contains(&k) {
                    all.push(k);
                }
                Some(Target::Keys(all))
            }
            _ => None,
        }
    }

    fn id(&self) -> String {
        match self {
            Target::Nothing => "none".into(),
            Target::Ring => "ring".into(),
            Target::Pad(b) => format!("pad:{}", BUTTONS.iter().find(|x| x.0 == *b).map_or("", |x| x.1)),
            Target::Mouse(k) => format!("mouse:{}", MOUSE.iter().find(|x| x.0 == *k).map_or("", |x| x.1)),
            Target::Keys(all) => {
                let (key, mods) = all.split_last().expect("a key");
                let mut s: String = mods.iter().filter_map(|m| MODS.iter().find(|x| x.0 == *m)).map(|m| format!("{}+", m.1)).collect();
                s.push_str(&format!("{key:?}"));
                format!("key:{s}")
            }
        }
    }

    fn name(&self, l: &Say) -> String {
        match self {
            Target::Nothing => l.t("Nothing", "Ничего").into(),
            Target::Ring => l.t("Hotkeys' menu", "Меню хоткеев").into(),
            Target::Pad(b) => l.button(*b),
            Target::Mouse(k) => MOUSE.iter().find(|x| x.0 == *k).map(|x| l.t(x.2, x.3).to_owned()).unwrap_or_default(),
            Target::Keys(all) => {
                let (key, mods) = all.split_last().expect("a key");
                let mut s: Vec<&str> = mods.iter().filter_map(|m| MODS.iter().find(|x| x.0 == *m)).map(|m| m.2).collect();
                s.extend(KEYS.iter().find(|x| x.0 == *key).map(|x| l.t(x.1, x.2)));
                format!("{} {}", l.t("Key", "Клавиша"), s.join(" + "))
            }
        }
    }
}

impl Target {
    /// As short as it goes: for a tag in the picture.
    fn short(&self, l: &Say) -> String {
        match self {
            Target::Nothing => l.t("off", "выкл").into(),
            Target::Ring => l.t("Menu", "Меню").into(),
            Target::Pad(b) => match b {
                Btn::Up => "\u{2191}".into(),
                Btn::Down => "\u{2193}".into(),
                Btn::Left => "\u{2190}".into(),
                Btn::Right => "\u{2192}".into(),
                _ => l.button(*b).split(' ').next().unwrap_or_default().to_owned(),
            },
            Target::Mouse(k) => match *k {
                KeyCode::BTN_LEFT => l.t("LMB", "ЛКМ"),
                KeyCode::BTN_RIGHT => l.t("RMB", "ПКМ"),
                KeyCode::BTN_MIDDLE => l.t("Wheel", "Колесо"),
                KeyCode::BTN_SIDE => l.t("Mouse back", "Мышь назад"),
                _ => l.t("Mouse fwd", "Мышь вперёд"),
            }
            .into(),
            Target::Keys(all) => {
                let one = |k: &KeyCode| match *k {
                    KeyCode::KEY_UP => "\u{2191}".to_owned(),
                    KeyCode::KEY_DOWN => "\u{2193}".to_owned(),
                    KeyCode::KEY_LEFT => "\u{2190}".to_owned(),
                    KeyCode::KEY_RIGHT => "\u{2192}".to_owned(),
                    KeyCode::KEY_GRAVE => "`".to_owned(),
                    k => KEYS.iter().find(|x| x.0 == k).map(|x| l.t(x.1, x.2).replace(l.t("Numpad", "Цифровая"), "Num")).unwrap_or_default(),
                };
                all.iter().map(one).collect::<Vec<_>>().join("+")
            }
        }
    }
}

/// A pressed button's id in the picture.
pub fn button_id(b: Btn) -> Option<&'static str> {
    BUTTONS.iter().find(|x| x.0 == b).map(|x| x.1)
}

// ------------------------------------------------------------- the engine

/// What programs are shown: worked out anew from what is held, so nothing
/// can stay pressed by itself.
#[derive(Debug, Clone, Default, PartialEq)]
struct Shown {
    pad: BTreeSet<u16>,
    /// LT, RT: 0..255.
    trig: [i32; 2],
    hat: [i32; 2],
    sticks: [[i32; 2]; 2],
    keys: Vec<KeyCode>,
    mouse: BTreeSet<u16>,
    /// Paddles that do here what they do anywhere.
    usual: BTreeSet<Btn>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    /// A button of the virtual pad.
    Pad(KeyCode, bool),
    /// LT (0) or RT (1).
    Trig(usize, i32),
    /// The d-pad, across (0) and down (1).
    Hat(usize, i32),
    /// A stick's axis: the left one's two, the right one's.
    Stick(usize, i32),
    Key(KeyCode, bool),
    Mouse(KeyCode, bool),
    /// A paddle's own action, the shell's.
    Usual(Btn, bool),
    /// The ring of hotkeys is open, or closed (true, true: one was chosen).
    Ring(bool, bool),
}

/// The ring while it is open: what is pointed at, and what was a moment ago
/// (the stick is let go of together with the button).
#[derive(Debug, Clone, Copy, Default)]
struct Pick {
    at: Option<usize>,
    last: Option<(usize, Instant)>,
}

/// So long ago still counts.
const LATE: Duration = Duration::from_millis(250);

/// A short press is known to be one when the button is up again: the
/// program gets one this long. Games look some thirty times a second.
const TAP: Duration = Duration::from_millis(60);

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    Plain,
    Hold,
    Double,
}

/// Where a button that does more than one thing is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Phase {
    #[default]
    Idle,
    /// Down; held for real if it still is by then.
    Down(Instant),
    /// Up after a short press; another may follow till then.
    Up(Instant),
    Held(What),
}

#[derive(Debug, Clone, Copy, Default)]
struct Go {
    phase: Phase,
    /// A short press, shown till then.
    tap: Option<Instant>,
    /// Turbo: when it turns, and whether it is the half without a press.
    beat: Option<Instant>,
    off: bool,
}

impl Go {
    /// This is held from now on.
    fn hold(&mut self, what: What, t: &Timing, now: Instant) {
        self.phase = Phase::Held(what);
        // It repeats what comes of holding the button.
        let held = if t.hold.is_some() { What::Hold } else { What::Plain };
        self.beat = t.turbo.filter(|_| what == held).map(|d| now + d);
        self.off = false;
    }

    fn turn(&mut self, on: bool, t: &Timing, now: Instant) {
        self.step(t, now);
        match (on, self.phase) {
            (true, Phase::Up(_)) => self.hold(What::Double, t, now),
            (true, _) => match t.hold.as_ref().or(t.double.as_ref()) {
                Some((_, long)) => self.phase = Phase::Down(now + *long),
                None => self.hold(What::Plain, t, now),
            },
            (false, phase) => {
                self.phase = Phase::Idle;
                self.beat = None;
                match (phase, &t.double) {
                    (Phase::Down(_), Some((_, long))) => self.phase = Phase::Up(now + *long),
                    (Phase::Down(_), None) => self.tap = Some(now + TAP),
                    _ => {}
                }
            }
        }
    }

    /// What became of it by now.
    fn step(&mut self, t: &Timing, now: Instant) {
        match self.phase {
            Phase::Down(at) if at <= now => self.hold(if t.hold.is_some() { What::Hold } else { What::Plain }, t, now),
            Phase::Up(at) if at <= now => {
                self.phase = Phase::Idle;
                self.tap = Some(now + TAP);
            }
            _ => {}
        }
        self.tap = self.tap.filter(|at| *at > now);
        if let (Some(at), Some(half)) = (self.beat, t.turbo)
            && at <= now
        {
            self.off = !self.off;
            // In step, unless it is far behind.
            self.beat = Some(if at + half > now { at + half } else { now + half });
        }
    }

    fn due(&self) -> Option<Instant> {
        let phase = match self.phase {
            Phase::Down(at) | Phase::Up(at) => Some(at),
            _ => None,
        };
        [phase, self.tap, self.beat].into_iter().flatten().min()
    }
}

#[derive(Debug, Default)]
pub struct Engine {
    map: Map,
    more: BTreeMap<Btn, Timing>,
    go: BTreeMap<Btn, Go>,
    steams: bool,
    steam_ui: bool,
    sticks: [Stick; 2],
    pads: [Pad; 2],
    gyro: Gyro,
    /// Thumbs on the trackpads; what turning makes of the stick, until when.
    thumbs: [bool; 2],
    turn: Option<([f32; 2], Instant)>,
    ring: Ring,
    pick: Option<Pick>,
    /// The stick that pointed, the thumb that did, are nobody's until they
    /// are back: what they did was for the ring.
    spent: [bool; 2],
    /// A hotkey chosen in the ring, pressed till then.
    hot: Option<(Target, Instant)>,
    /// Where the sticks are, and which ways they count as pushed.
    tilt: [[i32; 2]; 2],
    lean: [[i32; 2]; 2],
    /// Of the pointer's way, what is less than a step.
    rest_of: [f32; 2],
    /// Held, in the order pressed.
    down: Vec<Btn>,
    trig: [i32; 2],
    shown: Shown,
}

/// The virtual pad's code of a button (see `pad::btn_of` for X and Y).
fn code(b: Btn) -> Option<KeyCode> {
    Some(match b {
        Btn::A => KeyCode::BTN_SOUTH,
        Btn::B => KeyCode::BTN_EAST,
        Btn::X => KeyCode::BTN_NORTH,
        Btn::Y => KeyCode::BTN_WEST,
        Btn::L1 => KeyCode::BTN_TL,
        Btn::R1 => KeyCode::BTN_TR,
        Btn::L3 => KeyCode::BTN_THUMBL,
        Btn::R3 => KeyCode::BTN_THUMBR,
        Btn::Start => KeyCode::BTN_START,
        Btn::Select => KeyCode::BTN_SELECT,
        _ => return None,
    })
}

impl Engine {
    /// Another map. What is held is let go of: it would mean something else.
    pub fn set(&mut self, rules: Rules) -> Vec<Act> {
        (self.pads, self.gyro) = (rules.pads, rules.gyro);
        if rules.buttons == self.map && rules.more == self.more && rules.ring == self.ring && rules.sticks == self.sticks && (rules.steams, rules.steam_ui) == (self.steams, self.steam_ui) {
            return Vec::new();
        }
        let acts = self.rest();
        (self.map, self.more, self.sticks) = (rules.buttons, rules.more, rules.sticks);
        (self.steams, self.steam_ui, self.ring) = (rules.steams, rules.steam_ui, rules.ring);
        acts
    }

    /// The program in front hears Steam's copy of a pad Steam reads too.
    pub fn steams(&self) -> bool {
        self.steams
    }

    pub fn pad(&self, i: usize) -> Pad {
        self.pads[i]
    }

    pub fn steam_ui(&self) -> bool {
        self.steam_ui
    }

    pub fn maps(&self, b: Btn) -> bool {
        self.map.contains_key(&b) || self.more.contains_key(&b) || self.gyro.when == When::Button(b)
    }

    /// Has the gyroscope anything to do here, and does it now?
    pub fn gyro(&self) -> bool {
        self.gyro.when != When::Never
    }

    pub fn aims(&self) -> bool {
        match self.gyro.when {
            When::Never => false,
            When::Always => true,
            // Sooner than it is a press.
            When::Button(Btn::L2) => self.trig[0] > 64,
            When::Button(Btn::R2) => self.trig[1] > 64,
            When::Button(b) => self.holds(b),
            When::Touch(i) => self.thumbs[i],
        }
    }

    /// A thumb on a trackpad. True: it is the ring's, and nothing else.
    pub fn touched(&mut self, i: usize, at: Option<(f32, f32)>) -> bool {
        self.thumbs[i] = at.is_some();
        if i != self.ring.left as usize {
            return false;
        }
        if self.pick.is_some() {
            self.spent[1] = at.is_some();
            let (x, y) = at.unwrap_or_default();
            self.point(x, y, 0.35);
            return true;
        }
        let spent = self.spent[1];
        self.spent[1] &= at.is_some();
        spent
    }

    /// The layout has a ring of hotkeys; what is pointed at while it is open.
    pub fn ring(&self) -> Option<&Ring> {
        (!self.ring.items.is_empty()).then_some(&self.ring)
    }

    pub fn pointed(&self) -> Option<Option<usize>> {
        self.pick.map(|p| p.at)
    }

    fn point(&mut self, x: f32, y: f32, far: f32) {
        let Some(p) = &mut self.pick else { return };
        let mag = x.hypot(y);
        if mag > far {
            let i = crate::radial::item_at(x, y, self.ring.items.len());
            (p.at, p.last) = (Some(i), Some((i, Instant::now())));
        } else if mag < far * 0.6 {
            p.at = None;
        } else if let Some(i) = p.at {
            p.last = Some((i, Instant::now()));
        }
    }

    /// Opens the ring, or closes it and takes what was pointed at.
    fn turn_ring(&mut self) -> Option<Act> {
        let open = !self.ring.items.is_empty() && self.held().iter().any(|h| h.1 == Some(&Target::Ring));
        if open == self.pick.is_some() {
            return None;
        }
        if open {
            self.pick = Some(Pick::default());
            let (x, y, _) = self.at(!self.ring.left as usize);
            self.point(x, y, 0.5);
            return Some(Act::Ring(true, false));
        }
        let p = self.pick.take()?;
        self.spent[0] = self.at(!self.ring.left as usize).2 > 0.2;
        let i = p.at.or(p.last.filter(|l| l.1.elapsed() < LATE).map(|l| l.0));
        let to = i.and_then(|i| self.ring.items.get(i)).map(|x| x.1.clone());
        let chose = to.is_some();
        if let Some(to) = to {
            self.hot = Some((to, Instant::now() + TAP));
        }
        Some(Act::Ring(false, chose))
    }

    /// A stick is the ring's now.
    fn spent(&self, i: usize) -> bool {
        i == !self.ring.left as usize && (self.pick.is_some() || self.spent[0])
    }

    /// The pad was turned: to the right and up, degrees, in so long. How far
    /// the pointer goes, or what becomes of the stick.
    pub fn turned(&mut self, x: f32, y: f32, dt: f32) -> ((i32, i32), Vec<Act>) {
        let g = self.gyro;
        let y = if g.turned { y } else { -y };
        if !g.stick {
            return (self.go([x * COUNTS * g.sens, y * COUNTS * g.sens]), Vec::new());
        }
        if dt <= 0.0 {
            return ((0, 0), Vec::new());
        }
        let fast = x.hypot(y) / dt / FULL * g.sens;
        // Slower than that is a hand at rest.
        let tilt = if fast < 0.01 { [0.0; 2] } else {
            let k = (g.start + (1.0 - g.start) * fast).min(1.0) / x.hypot(y);
            [x * k, y * k]
        };
        // Between two reports it wavers: half of the one before.
        let was = self.turn.map_or(tilt, |t| t.0);
        self.turn = Some((std::array::from_fn(|i| (was[i] + tilt[i]) / 2.0), Instant::now() + LOST));
        ((0, 0), self.show())
    }

    /// The pointer goes so far: whole steps, the rest is kept.
    fn go(&mut self, by: [f32; 2]) -> (i32, i32) {
        let all = [self.rest_of[0] + by[0], self.rest_of[1] + by[1]];
        let whole = all.map(f32::trunc);
        self.rest_of = [all[0] - whole[0], all[1] - whole[1]];
        (whole[0] as i32, whole[1] as i32)
    }

    pub fn holds(&self, b: Btn) -> bool {
        self.down.contains(&b)
    }

    pub fn press(&mut self, b: Btn, down: bool) -> Vec<Act> {
        self.turn(b, down);
        self.show()
    }

    fn turn(&mut self, b: Btn, down: bool) {
        if down == self.holds(b) {
            return;
        }
        self.down.retain(|x| *x != b);
        if down {
            self.down.push(b);
        }
        if let Some(t) = self.more.get(&b) {
            self.go.entry(b).or_default().turn(down, t, Instant::now());
        }
    }

    /// When something comes of the time alone (see `tick`).
    pub fn due(&self) -> Option<Instant> {
        self.go.values().filter_map(Go::due).chain(self.turn.map(|t| t.1)).chain(self.hot.as_ref().map(|h| h.1)).min()
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Act> {
        self.turn = self.turn.filter(|t| t.1 > now);
        self.hot = self.hot.take().filter(|h| h.1 > now);
        for (b, g) in &mut self.go {
            if let Some(t) = self.more.get(b) {
                g.step(t, now);
            }
        }
        self.show()
    }

    /// The d-pad's axis, across (0) or down (1).
    pub fn hat(&mut self, i: usize, v: i32) -> Vec<Act> {
        let (neg, pos) = if i == 0 { (Btn::Left, Btn::Right) } else { (Btn::Up, Btn::Down) };
        for (b, on) in [(neg, v < 0), (pos, v > 0)] {
            self.turn(b, on);
        }
        self.show()
    }

    /// A lower trigger, 0..255: as a button it has some give.
    pub fn trigger(&mut self, i: usize, v: i32) -> Vec<Act> {
        let b = [Btn::L2, Btn::R2][i];
        self.trig[i] = v;
        let on = if self.holds(b) { v > 64 } else { v > 160 };
        self.turn(b, on);
        self.show()
    }

    /// A stick's axis (0, 1: the left one's; 2, 3), -32768..32767.
    pub fn stick(&mut self, axis: usize, v: i32) -> Vec<Act> {
        let i = axis / 2;
        self.tilt[i][axis % 2] = v;
        let (x, y, mag) = self.at(i);
        if self.spent(i) {
            self.spent[0] &= mag > 0.2;
            self.point(x, y, 0.5);
        }
        let was = self.lean[i];
        // Some give, both in how far and in which of the eight ways.
        let dead = self.sticks[i].dead.max(0.05) * if was == [0, 0] { 1.0 } else { 0.8 };
        let way = |v: f32, was: i32| {
            let share = if was == v.signum() as i32 { 0.33 } else { 0.43 };
            if mag >= dead && v.abs() > mag * share { v.signum() as i32 } else { 0 }
        };
        self.lean[i] = [way(x, was[0]), way(y, was[1])];
        self.show()
    }

    /// A stick of 1, and how far from the middle.
    fn at(&self, i: usize) -> (f32, f32, f32) {
        let [x, y] = self.tilt[i].map(|v| (v as f32 / 32767.0).clamp(-1.0, 1.0));
        (x, y, x.hypot(y))
    }

    /// Is the pointer on its way?
    pub fn moves(&self) -> bool {
        (0..2).any(|i| self.sticks[i].mode == Mode::Mouse && !self.spent(i) && self.at(i).2 > self.sticks[i].dead)
    }

    /// How far it went in so many seconds.
    pub fn moved(&mut self, dt: f32) -> (i32, i32) {
        let mut by = [0.0; 2];
        for i in (0..2).filter(|i| self.sticks[*i].mode == Mode::Mouse && !self.spent(*i)).collect::<Vec<_>>() {
            let (s, (x, y, mag)) = (self.sticks[i], self.at(i));
            if mag <= s.dead || mag == 0.0 {
                continue;
            }
            // Slow near the middle, to aim.
            let t = ((mag - s.dead) / (1.0 - s.dead)).clamp(0.0, 1.0).powf(1.8) * s.sens * SPEED * dt;
            by = [by[0] + x / mag * t, by[1] + y / mag * t];
        }
        self.go(by)
    }

    /// Nothing is held any more.
    pub fn rest(&mut self) -> Vec<Act> {
        self.down.clear();
        self.go.clear();
        (self.turn, self.hot) = (None, None);
        // Nothing comes of a ring that was taken away.
        self.pick = self.pick.map(|_| Pick::default());
        (self.tilt, self.lean, self.rest_of) = ([[0; 2]; 2], [[0; 2]; 2], [0.0; 2]);
        self.trig = [0; 2];
        self.show()
    }

    /// Buttons that do something now: what (None: what they are), and whether
    /// by how far a trigger is pulled.
    fn held(&self) -> Vec<(Btn, Option<&Target>, bool)> {
        let mut all = Vec::new();
        for b in &self.down {
            match (self.more.get(b), self.go.get(b)) {
                // Taken for aiming: not the shell's then.
                (None, _) if paddle(*b) && !self.map.contains_key(b) => {}
                (None, _) => all.push((*b, self.map.get(b), matches!(b, Btn::L2 | Btn::R2))),
                (Some(t), Some(Go { phase: Phase::Held(what), off: false, .. })) => match (what, &t.hold, &t.double) {
                    (What::Hold, Some((to, _)), _) | (What::Double, _, Some((to, _))) => all.push((*b, Some(to), false)),
                    _ => all.push((*b, self.map.get(b), false)),
                },
                _ => {}
            }
        }
        all.extend(self.go.iter().filter(|g| g.1.tap.is_some()).map(|g| (*g.0, self.map.get(g.0), false)));
        all
    }

    fn want(&self) -> Shown {
        let mut s = Shown::default();
        // Triggers go through by how far they are pulled.
        for (i, b) in [Btn::L2, Btn::R2].into_iter().enumerate() {
            let to = match self.map.get(&b) {
                // Not by how far: that has to be told first.
                _ if self.more.contains_key(&b) => continue,
                None => i,
                Some(Target::Pad(Btn::L2)) => 0,
                Some(Target::Pad(Btn::R2)) => 1,
                _ => continue,
            };
            s.trig[to] = s.trig[to].max(self.trig[i]);
        }
        for i in (0..2).filter(|i| !self.spent(*i)) {
            let [x, y] = self.lean[i];
            match self.sticks[i].mode {
                Mode::Same | Mode::Other => {
                    let to = if self.sticks[i].mode == Mode::Same { i } else { 1 - i };
                    let Stick { dead, sens, .. } = self.sticks[i];
                    let k = match self.at(i).2 {
                        _ if dead <= 0.0 && sens == 1.0 => 1.0,
                        mag if mag <= dead => 0.0,
                        // From nothing at the dead zone's edge.
                        mag => ((mag - dead) / (1.0 - dead) * sens).min(1.0) / mag,
                    };
                    for a in 0..2 {
                        let v = if k == 1.0 { self.tilt[i][a] } else { (self.tilt[i][a] as f32 * k) as i32 };
                        s.sticks[to][a] = (s.sticks[to][a] + v).clamp(-32768, 32767);
                    }
                }
                Mode::Cross => {
                    for (a, v) in [x, y].into_iter().enumerate() {
                        s.hat[a] = (s.hat[a] + v).clamp(-1, 1);
                    }
                }
                Mode::Keys([up, left, down, right]) => {
                    for (on, k) in [(y < 0, up), (x < 0, left), (y > 0, down), (x > 0, right)] {
                        // Both sticks may be the same keys.
                        if on && !s.keys.contains(&k) {
                            s.keys.push(k);
                        }
                    }
                }
                Mode::Mouse => {}
            }
        }
        if let Some((t, _)) = self.turn.filter(|_| self.aims()) {
            for a in 0..2 {
                s.sticks[1][a] = (s.sticks[1][a] + (t[a] * 32767.0) as i32).clamp(-32768, 32767);
            }
        }
        for (b, to, analog) in self.held() {
            s.hold(b, to, analog);
        }
        if let Some((to, _)) = &self.hot {
            s.hold(Btn::A, Some(to), false);
        }
        s
    }

    /// From what is shown to what should be.
    fn show(&mut self) -> Vec<Act> {
        let mut acts: Vec<Act> = self.turn_ring().into_iter().collect();
        let want = self.want();
        let was = std::mem::replace(&mut self.shown, want.clone());
        // Let go first, in reverse: the modifier last.
        acts.extend(was.keys.iter().rev().filter(|k| !want.keys.contains(k)).map(|k| Act::Key(*k, false)));
        acts.extend(was.mouse.difference(&want.mouse).map(|k| Act::Mouse(KeyCode(*k), false)));
        acts.extend(was.pad.difference(&want.pad).map(|k| Act::Pad(KeyCode(*k), false)));
        acts.extend(was.usual.difference(&want.usual).map(|b| Act::Usual(*b, false)));
        for i in 0..2 {
            if was.trig[i] != want.trig[i] {
                acts.push(Act::Trig(i, want.trig[i]));
            }
            if was.hat[i] != want.hat[i] {
                acts.push(Act::Hat(i, want.hat[i]));
            }
            for a in 0..2 {
                if was.sticks[i][a] != want.sticks[i][a] {
                    acts.push(Act::Stick(i * 2 + a, want.sticks[i][a]));
                }
            }
        }
        acts.extend(want.pad.difference(&was.pad).map(|k| Act::Pad(KeyCode(*k), true)));
        acts.extend(want.keys.iter().filter(|k| !was.keys.contains(k)).map(|k| Act::Key(*k, true)));
        acts.extend(want.mouse.difference(&was.mouse).map(|k| Act::Mouse(KeyCode(*k), true)));
        acts.extend(want.usual.difference(&was.usual).map(|b| Act::Usual(*b, true)));
        acts
    }
}

impl Shown {
    /// What comes of this button, held.
    fn hold(&mut self, b: Btn, to: Option<&Target>, analog: bool) {
        match to {
            None if paddle(b) => _ = self.usual.insert(b),
            None => self.pad(b, analog),
            Some(Target::Pad(to)) => self.pad(*to, analog),
            // The ring is not a press of anything.
            Some(Target::Nothing | Target::Ring) => {}
            Some(Target::Keys(all)) => {
                for k in all {
                    if !self.keys.contains(k) {
                        self.keys.push(*k);
                    }
                }
            }
            Some(Target::Mouse(k)) => _ = self.mouse.insert(k.0),
        }
    }

    /// This button held. `analog`: from a trigger, whose pull is in already.
    fn pad(&mut self, b: Btn, analog: bool) {
        match b {
            Btn::L2 | Btn::R2 if analog => {}
            Btn::L2 => self.trig[0] = 255,
            Btn::R2 => self.trig[1] = 255,
            Btn::Left => self.hat[0] = (self.hat[0] - 1).max(-1),
            Btn::Right => self.hat[0] = (self.hat[0] + 1).min(1),
            Btn::Up => self.hat[1] = (self.hat[1] - 1).max(-1),
            Btn::Down => self.hat[1] = (self.hat[1] + 1).min(1),
            b => self.pad.extend(code(b).map(|k| k.0)),
        }
    }
}

// --------------------------------------------------------------- the choices

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Layout {
    /// Whose the layout is: "auto" (or empty), "shell", "steam", "both".
    who: String,
    /// By a button's id, see `Target::parse`.
    buttons: BTreeMap<String, String>,
    /// What else they do.
    more: BTreeMap<String, More>,
    /// By the button a stick's press is ("l3", "r3").
    sticks: BTreeMap<String, Tilt>,
    /// The trackpads, see `PADS`.
    pads: BTreeMap<String, Rub>,
    gyro: Turning,
    ring: Circle,
}

/// The ring of hotkeys, as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Circle {
    left: bool,
    items: Vec<Hot>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Hot {
    name: String,
    to: String,
}

impl Hot {
    fn title(&self, l: &Say) -> String {
        match Target::parse(&self.to) {
            _ if !self.name.is_empty() => self.name.clone(),
            Some(t) => t.short(l),
            None => l.t("New line", "Новый пункт").to_owned(),
        }
    }
}

impl Circle {
    fn rule(&self) -> Ring {
        Ring { left: self.left, items: self.items.iter().filter_map(|h| Some((h.name.clone(), Target::parse(&h.to)?))).take(HOTS).collect() }
    }
}

/// Aiming by turning the pad, as it is kept: percents. `when`: "always", a
/// button's or a trackpad's id; none: never.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Turning {
    when: String,
    stick: bool,
    sens: Option<f64>,
    start: Option<f64>,
    turned: bool,
}

impl Turning {
    fn when(&self) -> When {
        match self.when.as_str() {
            "always" => When::Always,
            w => PADS.iter().position(|p| *p == w).map(When::Touch).or(button(w).map(When::Button)).unwrap_or_default(),
        }
    }

    fn sens(&self) -> f64 {
        self.sens.unwrap_or(100.0).clamp(10.0, 500.0)
    }

    fn start(&self) -> f64 {
        self.start.unwrap_or(20.0).clamp(0.0, 50.0)
    }

    fn rule(&self) -> Gyro {
        Gyro { when: self.when(), stick: self.stick, sens: self.sens() as f32 / 100.0, start: self.start() as f32 / 100.0, turned: self.turned }
    }

    /// In a few words.
    fn words(&self, l: &Say) -> String {
        let to = if self.stick { l.t("Right stick", "Правый стик") } else { l.t("Mouse", "Мышь") };
        match self.when() {
            When::Never => l.t("Off", "Выключен").to_owned(),
            When::Always => format!("{to}, {}", l.t("always", "всегда")),
            When::Button(b) => format!("{to}, {} {}", l.t("with", "пока держишь"), l.button(b)),
            When::Touch(i) => format!("{to}, {}: {}", l.t("touched", "касание"), pad_name(l, PADS[i]).to_lowercase()),
        }
    }
}

/// What else a button does, as it is kept: targets, times in ms, presses a
/// second.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct More {
    hold: Option<String>,
    hold_ms: Option<f64>,
    double: Option<String>,
    double_ms: Option<f64>,
    turbo: Option<f64>,
}

/// One of the two ways of pressing that are told by the time.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Hold,
    Double,
}

impl Way {
    const ALL: [(Way, &str); 2] = [(Way::Hold, "hold"), (Way::Double, "double")];

    /// "x:hold": the button's id and this.
    fn of(page: &str) -> Option<(&str, Way)> {
        let (b, way) = page.split_once(':')?;
        Some((b, Way::ALL.iter().find(|w| w.1 == way)?.0))
    }

    fn name(self, l: &Lang) -> &'static str {
        match self {
            Way::Hold => l.t("Held", "Удержание"),
            Way::Double => l.t("Pressed twice", "Двойное нажатие"),
        }
    }

    /// The longest that can be chosen.
    fn most(self) -> f64 {
        if self == Way::Hold { 1000.0 } else { 600.0 }
    }
}

impl More {
    fn way(&self, w: Way) -> Option<Target> {
        Target::parse(match w { Way::Hold => &self.hold, Way::Double => &self.double }.as_deref()?)
    }

    fn slot(&mut self, w: Way) -> (&mut Option<String>, &mut Option<f64>) {
        match w {
            Way::Hold => (&mut self.hold, &mut self.hold_ms),
            Way::Double => (&mut self.double, &mut self.double_ms),
        }
    }

    fn ms(&self, w: Way) -> f64 {
        let (ms, usual) = if w == Way::Hold { (self.hold_ms, 300.0) } else { (self.double_ms, 250.0) };
        ms.unwrap_or(usual).clamp(100.0, w.most())
    }

    fn timing(&self) -> Timing {
        let way = |w| self.way(w).map(|t| (t, Duration::from_millis(self.ms(w) as u64)));
        Timing { hold: way(Way::Hold), double: way(Way::Double), turbo: self.turbo.map(|n| Duration::from_secs_f64(0.5 / n.clamp(1.0, 20.0))) }
    }

    /// In a few words, after the plain press's.
    fn words(&self, l: &Say, name: impl Fn(&Target) -> String) -> Vec<String> {
        let hold = self.way(Way::Hold).map(|t| format!("{} {}", l.t("held:", "держать:"), name(&t)));
        let double = self.way(Way::Double).map(|t| format!("2×: {}", name(&t)));
        hold.into_iter().chain(double).chain(self.turbo.map(|_| l.t("turbo", "турбо").to_owned())).collect()
    }
}

/// A trackpad, as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Rub {
    mode: String,
    sens: Option<f64>,
    turned: bool,
}

impl Rub {
    fn of(&self) -> &'static (&'static str, Use, &'static str, &'static str, &'static str, &'static str) {
        USES.iter().find(|u| u.0 == self.mode).unwrap_or(&USES[0])
    }

    fn sens(&self) -> f64 {
        self.sens.unwrap_or(100.0).clamp(10.0, 400.0)
    }
}

/// A stick, as it is kept: percents; none: the mode's usual.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Tilt {
    mode: String,
    sens: Option<f64>,
    dead: Option<f64>,
}

impl Tilt {
    fn mode(&self) -> &'static (&'static str, Mode, &'static str, &'static str, f64) {
        MODES.iter().find(|m| m.0 == self.mode).unwrap_or(&MODES[0])
    }

    fn sens(&self) -> f64 {
        self.sens.unwrap_or(100.0).clamp(10.0, 300.0)
    }

    fn dead(&self) -> f64 {
        self.dead.unwrap_or(self.mode().4).clamp(0.0, 80.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct App {
    name: String,
    layout: Layout,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    all: Layout,
    /// By window class.
    apps: BTreeMap<String, App>,
    /// One's own, for any game.
    presets: Vec<kept::Kept>,
    /// What a preset, or a reset, took the place of: by window class.
    before: BTreeMap<String, kept::Before>,
}

fn file() -> PathBuf {
    crate::config::path().with_file_name("buttons.toml")
}

impl Store {
    fn load() -> Result<Store> {
        match std::fs::read_to_string(file()) {
            Ok(t) => toml::from_str(&t).context("buttons.toml"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self) -> Result<()> {
        let f = file();
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        // Whole or not at all: the daemon reads it any moment.
        let tmp = f.with_extension("toml.new");
        std::fs::write(&tmp, toml::to_string(self)?)?;
        std::fs::rename(&tmp, &f)?;
        Ok(())
    }

    fn layout_mut(&mut self, class: Option<&str>) -> &mut Layout {
        match class.filter(|c| self.apps.contains_key(*c)) {
            Some(c) => &mut self.apps.get_mut(c).expect("just seen").layout,
            None => &mut self.all,
        }
    }
}

impl Layout {
    fn map(&self) -> Map {
        self.buttons.iter().filter_map(|(b, t)| Some((button(b)?, Target::parse(t)?))).collect()
    }

    /// Changes what else a button does; nothing more: forgotten.
    fn other(&mut self, id: &str, f: impl FnOnce(&mut More) -> Result<()>) -> Result<()> {
        let mut m = self.more.get(id).cloned().unwrap_or_default();
        f(&mut m)?;
        if m.hold.is_none() && m.double.is_none() && m.turbo.is_none() {
            self.more.remove(id);
        } else {
            self.more.insert(id.to_owned(), m);
        }
        Ok(())
    }

    /// The button the ring is on, and whether its short press is its own.
    fn opener(&self) -> Option<(&'static str, bool)> {
        BUTTONS.iter().find_map(|b| {
            let plain = self.buttons.get(b.1).is_some_and(|t| t == "ring");
            let hold = self.more.get(b.1).is_some_and(|m| m.hold.as_deref() == Some("ring"));
            (plain || hold).then_some((b.1, !plain))
        })
    }

    /// The ring is on this button (None: on none).
    fn open_by(&mut self, id: Option<&str>, short: bool) {
        self.buttons.retain(|_, t| t != "ring");
        for m in self.more.values_mut() {
            for s in [&mut m.hold, &mut m.double] {
                s.take_if(|t| t == "ring");
            }
        }
        self.more.retain(|_, m| m.hold.is_some() || m.double.is_some() || m.turbo.is_some());
        match id {
            Some(id) if short => {
                let m = self.more.entry(id.to_owned()).or_default();
                // Sooner than other things held: one waits to see it.
                (m.hold, m.hold_ms) = (Some("ring".to_owned()), Some(200.0));
            }
            Some(id) => _ = self.buttons.insert(id.to_owned(), "ring".to_owned()),
            None => {}
        }
    }

    /// A paddle's usual action is not for repeating.
    fn turbos(&self, b: Btn, id: &str) -> bool {
        let hold = self.more.get(id).and_then(|m| m.hold.as_deref());
        // Nor is a menu.
        if hold.or(self.buttons.get(id).map(String::as_str)) == Some("ring") {
            return false;
        }
        !paddle(b) || self.buttons.contains_key(id) || self.more.get(id).is_some_and(|m| m.hold.is_some())
    }

    fn rules(&self) -> Rules {
        let more = self.more.iter().filter_map(|(id, m)| {
            let b = button(id)?;
            let mut t = m.timing();
            t.turbo = t.turbo.filter(|_| self.turbos(b, id));
            (t != Timing::default()).then_some((b, t))
        });
        let stick = |id: &str| self.sticks.get(id).map(|t| Stick { mode: t.mode().1, sens: t.sens() as f32 / 100.0, dead: t.dead() as f32 / 100.0 }).unwrap_or_default();
        let pad = |id: &str| self.pads.get(id).map(|r| Pad { mode: r.of().1, sens: r.sens() as f32 / 100.0, turned: r.turned }).unwrap_or_default();
        Rules { buttons: self.map(), more: more.collect(), sticks: ["l3", "r3"].map(stick), pads: PADS.map(pad), gyro: self.gyro.rule(), ring: self.ring.rule(), ..Default::default() }
    }
}

/// The window in front.
#[derive(Debug, Clone, PartialEq)]
struct Front {
    class: String,
    name: String,
    game: bool,
    /// Steam gives it a pad of its own.
    steam: bool,
    /// Started so that it sees Sony's pads itself.
    sony: bool,
}

/// Steam hides our pad from a program it has a layout for.
fn hidden_by_steam(env: &[u8]) -> bool {
    hidden(env, "0x045e/0x028e")
}

/// Is this pad one that SDL (and Wine with it) leaves alone there?
fn hidden(env: &[u8], pad: &str) -> bool {
    env.split(|b| *b == 0)
        .find_map(|kv| kv.strip_prefix(b"SDL_GAMECONTROLLER_IGNORE_DEVICES="))
        .is_some_and(|v| String::from_utf8_lossy(v).to_lowercase().split(',').any(|d| d.trim() == pad))
}

fn front() -> Option<Front> {
    let w: Value = serde_json::from_str(&crate::hypr::request_blocking("j/activewindow").ok()?).ok()?;
    let class = w["class"].as_str().filter(|c| !c.is_empty() && !crate::actions::is_launcher(c))?.to_owned();
    // Windows games have no .desktop file of that name: their own title.
    let title = || w["initialTitle"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    let name = crate::icons::name_of(&class).or_else(title).unwrap_or_else(|| class.clone());
    let env = w["pid"].as_i64().and_then(|p| std::fs::read(format!("/proc/{p}/environ")).ok()).unwrap_or_default();
    let (game, steam) = (crate::game::is_game(&w), hidden_by_steam(&env));
    let sony = game && !steam && !env.is_empty() && !hidden(&env, "0x054c/0x0ce6");
    Some(Front { game, steam, sony, class, name })
}

/// In some of its windows (Big Picture, the layouts' editor) Steam goes by
/// the pads it reads, in others it gives them the desktop layout. Which one
/// is in front it tells in its log.
fn steam_goes(log: &str) -> bool {
    log.lines().rev().find(|l| l.contains("OnFocusWindowChanged")).is_some_and(|l| l.trim_end().ends_with("AppID 769"))
}

fn steam_goes_now() -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Some(home) = std::env::var_os("HOME") else { return false };
    let path = std::path::Path::new(&home).join(".local/share/Steam/logs/controller_ui.txt");
    let tail = || -> std::io::Result<Vec<u8>> {
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(128 * 1024)))?;
        let mut b = Vec::new();
        f.read_to_end(&mut b)?;
        Ok(b)
    };
    tail().is_ok_and(|b| steam_goes(&String::from_utf8_lossy(&b)))
}

/// The map that holds now. Only games have one, and what was given its own;
/// the common one's trackpads hold everywhere: they are no part of a game's
/// pad, and one made a wheel is to scroll the desktop's windows too.
fn now(store: &Store, front: Option<&Front>) -> Rules {
    let common = || Rules { pads: store.all.rules().pads, ..Rules::default() };
    let Some(f) = front else { return common() };
    let layout = match store.apps.get(&f.class) {
        Some(a) => &a.layout,
        None if f.game => &store.all,
        None => return common(),
    };
    let mut rules = layout.rules();
    match layout.who.as_str() {
        "shell" => {}
        "steam" => rules = Rules::default(),
        // Steam's, with what it does not see.
        "both" => {
            rules.buttons.retain(|b, _| paddle(*b));
            rules.more.retain(|b, _| paddle(*b));
            rules.sticks = Default::default();
            rules.pads = Default::default();
            rules.gyro = Default::default();
        }
        _ if f.steam => rules = Rules::default(),
        _ => {}
    }
    rules
}

static WAKE: Mutex<Option<Sender<()>>> = Mutex::new(None);

/// The choices changed: look now.
pub fn poke() {
    if let Ok(w) = WAKE.lock()
        && let Some(w) = w.as_ref()
    {
        let _ = w.send(());
    }
}

pub fn spawn(pad: crate::pad::Handle) {
    let (tx, rx) = channel();
    let events = tx.clone();
    if let Ok(mut w) = WAKE.lock() {
        *w = Some(tx);
    }
    let watch = move || {
        loop {
            if let Ok(path) = crate::hypr::event_socket()
                && let Ok(s) = std::os::unix::net::UnixStream::connect(path)
            {
                for line in BufReader::new(s).lines() {
                    let Ok(line) = line else { break };
                    if line.starts_with("activewindowv2>>") && events.send(()).is_err() {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    };
    let follow = move || {
        let mut held = Rules::default();
        let mut store = Store::default();
        let mut read = None;
        loop {
            // Changed by lenta's copy of the page too, which can't poke.
            let at = std::fs::metadata(file()).and_then(|m| m.modified()).ok();
            let changed = at != read;
            if changed {
                read = at;
                match Store::load() {
                    Ok(s) => store = s,
                    // The old one holds on.
                    Err(e) => log::warn!("buttons: {e:#}"),
                }
            }
            let front = front();
            let mut map = now(&store, front.as_ref());
            let in_steam = front.as_ref().is_some_and(|f| f.class == "steam");
            map.steam_ui = in_steam && steam_goes_now();
            map.steams = map.steam_ui || front.as_ref().is_some_and(|f| f.steam);
            let sony = front.as_ref().is_some_and(|f| f.sony);
            if crate::sonypad::NATIVE.swap(sony, std::sync::atomic::Ordering::SeqCst) != sony {
                log::info!("sony pads are {}", if sony { "the game's" } else { "ours" });
            }
            if map != held {
                log::info!("buttons changed for the window in front: {}, more {}, sticks {:?}, pads {:?}, gyro {:?}", map.buttons.len(), map.more.len(), map.sticks.map(|s| s.mode), map.pads.map(|p| p.mode), map.gyro.when);
                pad.buttons(map.clone());
                held = map;
            }
            // Till the window in front changes or the file does.
            loop {
                // Steam tells a little later than the window comes.
                let wait = if in_steam { 250 } else { 1000 };
                match rx.recv_timeout(Duration::from_millis(wait)) {
                    Ok(()) => {
                        while rx.try_recv().is_ok() {}
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(_) if std::fs::metadata(file()).and_then(|m| m.modified()).ok() != read => break,
                    Err(_) if in_steam && steam_goes_now() != held.steam_ui => break,
                    Err(_) => {}
                }
            }
        }
    };
    for (name, f) in [("buttons-watch", Box::new(watch) as Box<dyn FnOnce() + Send>), ("buttons", Box::new(follow))] {
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
            log::warn!("{name}: {e}");
        }
    }
}

// ------------------------------------------------------------------ the page

pub fn ours(page: &str) -> bool {
    page == PAGE || page.starts_with(ONE)
}

fn broken(l: &Lang, e: anyhow::Error) -> Value {
    json!({ "title": title(l), "items": [{ "type": "text", "text": format!("{e:#}") }] })
}

fn title(l: &Lang) -> &'static str {
    l.t("Gamepad in games", "Геймпад в играх")
}

fn say(l: &Lang) -> Say {
    let look = crate::config::Config::load().pad_look;
    let style = match look.as_str() {
        "auto" if crate::steampad::here() => Style::Steam,
        "auto" if crate::sonypad::here() => Style::Ps,
        "auto" => Style::Xbox,
        id => Style::named(id),
    };
    Say { lang: Lang(l.0), style, auto: look == "auto" }
}

pub fn page(l: &Lang, page: &str) -> Value {
    match Store::load() {
        Ok(s) => page_of(&say(l), page, &s, front()),
        Err(e) => broken(l, e),
    }
}

fn page_of(l: &Say, page: &str, store: &Store, front: Option<Front>) -> Value {
    if kept::ours(page) {
        return kept::page(l, page, store, front.as_ref());
    }
    if page == MORE {
        return more_page(l, store);
    }
    let own = front.as_ref().and_then(|f| store.apps.get(&f.class));
    let layout = own.map_or(&store.all, |a| &a.layout);
    let whose = own.map_or_else(|| l.t("All games", "Все игры").to_owned(), |a| a.name.clone());
    if let Some(b) = page.strip_prefix(ONE).and_then(|id| BUTTONS.iter().find(|b| b.1 == id)) {
        return button_page(l, b, None, layout, &whose);
    }
    if let Some((id, way)) = page.strip_prefix(ONE).and_then(Way::of)
        && let Some(b) = BUTTONS.iter().find(|b| b.1 == id)
    {
        return button_page(l, b, Some(way), layout, &whose);
    }
    if let Some(id) = page.strip_prefix(ONE).filter(|id| PADS.contains(id)) {
        let mut p = pad_page(l, id, layout, &whose);
        if front.as_ref().is_some_and(|f| f.sony)
            && let Some(items) = p["items"].as_array_mut()
        {
            items.insert(1, json!({ "type": "text", "text": native_note(l) }));
        }
        return p;
    }
    if page == RING {
        return ring_page(l, layout, &whose);
    }
    if let Some(i) = page.strip_prefix(HOT).and_then(|i| i.parse::<usize>().ok()) {
        return hot_page(l, layout, i, &whose);
    }
    if page == GYRO {
        let mut p = gyro_page(l, layout, &whose, (crate::iio::here(), crate::iio::fast()));
        if front.as_ref().is_some_and(|f| f.sony)
            && let Some(items) = p["items"].as_array_mut()
        {
            items.insert(0, json!({ "type": "text", "text": native_note(l) }));
        }
        return p;
    }
    let map = layout.map();
    let mut spots: Vec<Value> = BUTTONS
        .iter()
        .filter(|b| has(l, b.0))
        .map(|(b, id, ..)| {
            let tilt = layout.sticks.get(*id).map(|t| { let m = t.mode(); if m.0 == "same" { l.t("tuned", "настроен") } else { l.t(m.2, m.3) }.to_owned() });
            let press = map.get(b).map(|t| t.short(l));
            let more = layout.more.get(*id).map(|m| m.words(l, |t| t.short(l))).unwrap_or_default();
            let now = tilt.into_iter().chain(press).chain(more).collect::<Vec<_>>().join(" / ");
            json!({ "value": id, "label": l.place(*b), "page": format!("{ONE}{id}"), "now": now })
        })
        .collect();
    if l.style != Style::Xbox {
        spots.extend(PADS.iter().rev().map(|id| {
            let now = layout.pads.get(*id).map_or("", |r| l.t(r.of().2, r.of().3));
            json!({ "value": id, "label": pad_name(l, id), "page": format!("{ONE}{id}"), "now": now })
        }));
    }
    let mut items = vec![json!({ "type": "board", "look": "pad", "style": l.style.id(), "id": "pad", "label": whose, "options": spots })];
    if let Some(f) = &front {
        let on = own.is_some();
        items.push(json!({ "type": "toggle", "id": "pin", "label": format!("{} {}", l.t("Own layout for", "Своя раскладка для"), f.name), "value": on,
            "hint": if on { l.t("Changes below are only for it", "Изменения ниже — только для неё") }
                    else if f.game { l.t("Now the common one holds", "Сейчас действует общая") }
                    else { l.t("Not a game: of the common one only the trackpads hold", "Это не игра: из общей действуют только трекпады") } }));
    }
    let who = if layout.who.is_empty() { "auto" } else { &layout.who };
    let steam = front.as_ref().is_some_and(|f| f.steam);
    items.push(json!({ "type": "choice", "id": "who", "label": l.t("Who rules the layout", "Кто управляет раскладкой"), "value": who,
        "hint": match &front {
            Some(f) if f.steam => l.t("Steam has a layout of its own for this game", "У Steam для этой игры своя раскладка"),
            Some(f) if f.game => l.t("Steam leaves this game's pad alone", "Steam не вмешивается в геймпад этой игры"),
            _ => "",
        },
        "options": [
            { "value": "auto", "label": l.t("Auto: Steam where it has a layout", "Авто: Steam, если у него есть раскладка") },
            { "value": "shell", "label": l.t("The shell", "Оболочка") },
            { "value": "steam", "label": l.t("Steam: the pad as it is", "Steam: геймпад без замен") },
            { "value": "both", "label": l.t("Both: Steam, and our paddles", "Вместе: Steam и наши лепестки") },
        ] }));
    if steam && who == "shell" {
        items.push(json!({ "type": "text", "text": l.t(
            "Steam's layout goes on top of this one. To have only this one, turn Steam Input off in the game's properties in Steam.",
            "Раскладка Steam наложится поверх этой. Чтобы осталась только эта, выключи Steam Input в свойствах игры в Steam.") }));
    } else if who == "steam" || (steam && who == "auto") {
        items.push(json!({ "type": "text", "text": l.t("Steam rules the layout now: what is changed below does not hold.", "Раскладкой сейчас управляет Steam: замены ниже не действуют.") }));
    } else if who == "both" {
        items.push(json!({ "type": "text", "text": l.t("Of the changes below only the paddles' hold.", "Из замен ниже действуют только лепестки.") }));
    }
    if front.as_ref().is_some_and(|f| f.sony) {
        items.push(json!({ "type": "text", "text": native_note(l) }));
    }
    items.push(json!({ "type": "link", "page": kept::KEPT, "label": l.t("Layout presets", "Пресеты раскладок"), "value": if store.presets.is_empty() { String::new() } else { format!("{}: {}", l.t("yours", "своих"), store.presets.len()) } }));
    items.push(json!({ "type": "link", "page": GYRO, "label": l.t("Aiming by turning the pad", "Прицел поворотом геймпада"), "value": layout.gyro.words(l) }));
    items.push(json!({ "type": "link", "page": RING, "label": l.t("Hotkeys in a ring", "Меню хоткеев по кругу"), "value": match layout.opener() {
        None => l.t("Off", "Выключено").to_owned(),
        Some((id, _)) => format!("{}, {}: {}", button(id).map(|b| l.button(b)).unwrap_or_default(), l.t("lines", "пунктов"), layout.ring.items.len()),
    } }));
    // Those in the picture are gone to from it; lenta has only the list.
    items.push(json!({ "type": "header", "instead": true, "text": format!("{}: {whose}", l.t("Buttons", "Кнопки")) }));
    let mut unseen = Vec::new();
    for (b, id, ..) in BUTTONS {
        let does = does(l, layout, b, id);
        let there = has(l, b);
        if !there && does.is_none() {
            continue;
        }
        let i = json!({ "type": "link", "page": format!("{ONE}{id}"), "label": l.place(b), "value": does.unwrap_or_else(|| as_is(l, b)), "instead": there });
        if there { items.push(i) } else { unseen.push(i) }
    }
    if l.style != Style::Xbox {
        items.push(json!({ "type": "header", "instead": true, "text": format!("{}: {whose}", l.t("Trackpads", "Трекпады")) }));
    }
    for id in PADS.iter().rev() {
        let r = layout.pads.get(*id);
        let i = |there: bool| json!({ "type": "link", "page": format!("{ONE}{id}"), "label": pad_name(l, id), "value": r.map_or(l.t("Finger", "Палец"), |r| l.t(r.of().2, r.of().3)), "instead": there });
        if l.style != Style::Xbox {
            items.push(i(true));
        } else if r.is_some() {
            unseen.push(i(false));
        }
    }
    if !unseen.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("Not on this pad", "Нет на этом геймпаде") }));
        items.extend(unseen);
    }
    if layout.bare() != Layout::default() {
        items.push(json!({ "type": "button", "id": "clear", "label": l.t("Everything as it was", "Вернуть всё как было"), "hint": l.t("Can be brought back in the presets", "Отменить можно в пресетах раскладок"), "text": l.t("Reset", "Сбросить"), "danger": true }));
    }
    items.push(json!({ "type": "link", "page": MORE, "label": l.t("The pad's picture, games' own layouts", "Вид геймпада и раскладки игр"), "value": if store.apps.is_empty() { String::new() } else { format!("{}: {}", l.t("games", "игр"), store.apps.len()) } }));
    json!({ "title": title(l), "items": items })
}

/// Does the pad as it is drawn have it?
fn has(l: &Say, b: Btn) -> bool {
    !lower(b) || l.style == Style::Steam
}

fn stick(b: Btn) -> bool {
    matches!(b, Btn::L3 | Btn::R3)
}

/// The game was started to see a Sony pad itself (see `native`).
fn native_note(l: &Lang) -> &'static str {
    l.t(
        "This game was started with the real DualSense: nothing here holds for that pad. To change it, choose \"Through the shell\" on the Gamepad tab of the game's page in lenta and start the game again.",
        "Игра запущена с настоящим DualSense: замены отсюда на нём не действуют. Чтобы действовали, выбери «Ведёт шелл» на вкладке «Геймпад» страницы игры в Lenta и запусти игру заново.",
    )
}

fn pad_name(l: &Say, id: &str) -> &'static str {
    match (l.style == Style::Ps, id == "padl") {
        (true, true) => l.t("Touchpad, its left half", "Левая половина тачпада"),
        (true, false) => l.t("Touchpad, its right half", "Правая половина тачпада"),
        (_, true) => l.t("Left trackpad", "Левый трекпад"),
        (_, false) => l.t("Right trackpad", "Правый трекпад"),
    }
}

fn ring_page(l: &Say, layout: &Layout, whose: &str) -> Value {
    let opener = layout.opener();
    let id = opener.map_or("", |o| o.0);
    let label = button(id).map_or_else(|| l.t("Off", "Выключено").to_owned(), |b| l.button(b));
    let spots: Vec<Value> = BUTTONS.iter().filter(|b| has(l, b.0) || id == b.1).map(|b| json!({ "value": b.1, "label": l.button(b.0) })).collect();
    let never = json!({ "value": "never", "label": l.t("Off", "Выключено") });
    let whens: Vec<Value> = std::iter::once(never.clone()).chain(spots.iter().cloned()).collect();
    let plain = if id.is_empty() { "never" } else { id };
    let mut items = vec![
        json!({ "type": "header", "text": l.t("Open while this is held", "Открыто, пока держишь") }),
        json!({ "type": "board", "look": "pad", "style": l.style.id(), "id": "held", "label": label, "value": id, "options": spots }),
        json!({ "type": "choice", "look": "tiles", "id": "plain", "value": plain, "options": [never] }),
        json!({ "type": "choice", "id": "when", "instead": true, "label": l.t("Open with", "Открывает"), "value": plain, "options": whens }),
    ];
    if let Some((_, short)) = opener {
        items.push(json!({ "type": "toggle", "id": "short", "label": l.t("Its short press stays", "Короткое нажатие оставить кнопке"), "value": short,
            "hint": if short { l.t("The menu opens a moment later", "Меню открывается чуть позже, короткое нажатие работает как обычно") }
                    else { l.t("The menu opens at once, the button does nothing else", "Меню открывается сразу, больше кнопка ничего не делает") } }));
        let right = l.style != Style::Xbox;
        items.push(json!({ "type": "header", "text": l.t("Chosen with", "Чем выбирать") }));
        items.push(json!({ "type": "choice", "look": "tiles", "id": "by", "value": if layout.ring.left { "left" } else { "other" }, "options": [
            { "value": "other", "label": l.t("Right stick", "Правый стик"), "note": if right { l.t("or the right trackpad", "или правый трекпад") } else { "" } },
            { "value": "left", "label": l.t("Left stick", "Левый стик"), "note": if right { l.t("or the left trackpad", "или левый трекпад") } else { "" } },
        ] }));
        items.push(json!({ "type": "text", "text": l.t(
            "Point at a line and let go of the button. Let go of the stick first to choose nothing. The game does not get the stick meanwhile.",
            "Наведи на пункт и отпусти кнопку. Чтобы ничего не выбрать, сначала отпусти стик. Пока меню открыто, игра этот стик не видит.") }));
    }
    items.push(json!({ "type": "header", "text": l.t("Lines, from the top clockwise", "Пункты: сверху и по часовой стрелке") }));
    for (i, h) in layout.ring.items.iter().enumerate() {
        items.push(json!({ "type": "link", "page": format!("{HOT}{i}"), "label": h.title(l), "value": Target::parse(&h.to).map_or_else(|| l.t("Nothing yet", "Не задано").to_owned(), |t| t.name(l)) }));
    }
    if layout.ring.items.len() < HOTS {
        items.push(json!({ "type": "button", "id": "add", "label": l.t("One more line", "Ещё один пункт"), "text": l.t("Add", "Добавить") }));
    }
    json!({ "title": format!("{}: {whose}", l.t("Hotkeys in a ring", "Меню хоткеев")), "items": items })
}

fn hot_page(l: &Say, layout: &Layout, i: usize, whose: &str) -> Value {
    let Some(h) = layout.ring.items.get(i) else { return ring_page(l, layout, whose) };
    let to = Target::parse(&h.to);
    let mut items = vec![json!({ "type": "input", "id": "name", "label": l.t("Name", "Название"), "value": h.name })];
    items.extend(target_items(l, How::Item, &to));
    items.push(json!({ "type": "header", "text": l.t("The line", "Пункт") }));
    let places: Vec<Value> = (0..layout.ring.items.len()).map(|n| json!({ "value": n, "label": (n + 1).to_string() })).collect();
    items.push(json!({ "type": "choice", "id": "place", "label": l.t("Its place", "Место по кругу"), "value": i, "options": places }));
    items.push(json!({ "type": "button", "id": "delete", "label": l.t("Take it out", "Убрать пункт"), "text": l.t("Delete", "Удалить"), "danger": true }));
    json!({ "title": format!("{}: {whose}", h.title(l)), "items": items })
}

/// How the pad is drawn, and who has a layout of their own.
fn more_page(l: &Say, store: &Store) -> Value {
    let mut items = Vec::new();
    items.push(json!({ "type": "header", "text": l.t("The picture and the names", "Картинка и названия кнопок") }));
    let auto = json!({ "value": "auto", "label": l.t("Auto", "Авто"), "note": l.t("by what is plugged in", "по подключённому") });
    let looks: Vec<Value> = std::iter::once(auto).chain(Style::ALL.iter().map(|s| json!({ "value": s.1, "label": s.2 }))).collect();
    items.push(json!({ "type": "choice", "look": "tiles", "id": LOOK, "label": l.t("The pad is drawn as", "Геймпад нарисован как"), "value": if l.auto { "auto" } else { l.style.id() }, "options": looks }));
    if !store.apps.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("With a layout of their own", "Со своей раскладкой") }));
        for (class, a) in &store.apps {
            items.push(json!({ "type": "button", "id": format!("unpin:{class}"), "label": a.name, "text": l.t("Forget", "Забыть") }));
        }
    }
    json!({ "title": l.t("The pad's picture, games' own layouts", "Вид геймпада и раскладки игр"), "items": items })
}

/// What a button, and the stick it is, does other than usual.
fn does(l: &Say, layout: &Layout, b: Btn, id: &str) -> Option<String> {
    let to = layout.buttons.get(id).and_then(|t| Target::parse(t));
    let more = layout.more.get(id).map(|m| m.words(l, |t| t.name(l))).unwrap_or_default();
    let plain = match (layout.sticks.get(id).map(Tilt::mode).filter(|m| m.0 != "same"), &to) {
        (None, None) if layout.sticks.contains_key(id) => l.t("Tuned", "Настроен").to_owned(),
        (None, None) if more.is_empty() => return None,
        (None, None) => as_is(l, b),
        (None, Some(t)) if stick(b) => format!("{} → {}", l.t("press", "нажатие"), t.name(l)),
        (None, Some(t)) => format!("→ {}", t.name(l)),
        (Some(m), None) => format!("→ {}", l.t(m.2, m.3)),
        (Some(m), Some(t)) => format!("→ {}, {} → {}", l.t(m.2, m.3), l.t("press", "нажатие"), t.name(l)),
    };
    Some(std::iter::once(plain).chain(more).collect::<Vec<_>>().join(", "))
}

/// `own`: the handheld has a gyroscope too, `fast`: a good one.
fn gyro_page(l: &Say, layout: &Layout, whose: &str, (own, fast): (bool, bool)) -> Value {
    let g = &layout.gyro;
    let when = g.when();
    let held: Vec<(&str, String)> = BUTTONS
        .iter()
        .filter(|b| has(l, b.0) || when == When::Button(b.0))
        .map(|b| (b.1, l.button(b.0)))
        .chain(PADS.iter().filter(|_| l.style != Style::Xbox).map(|p| (*p, format!("{} ({})", pad_name(l, p), l.t("touched", "касание")))))
        .collect();
    let plain = if when == When::Never { "never" } else { &g.when };
    let one = |v: &str, name: &str| json!({ "value": v, "label": name });
    let (never, always) = (l.t("Off", "Выключен"), l.t("Always", "Всегда"));
    let spots: Vec<Value> = held.iter().map(|(id, name)| one(id, name)).collect();
    let whens: Vec<Value> = [one("never", never), one("always", always)].into_iter().chain(spots.iter().cloned()).collect();
    let mut items = vec![
        json!({ "type": "header", "text": l.t("Works while this is held", "Работает, пока держишь") }),
        json!({ "type": "board", "look": "pad", "style": l.style.id(), "id": "held", "label": g.words(l), "value": g.when, "options": spots }),
        json!({ "type": "choice", "look": "tiles", "id": "plain", "value": plain, "options": [
            { "value": "never", "label": never }, { "value": "always", "label": always, "note": l.t("holding nothing", "ничего не зажимая") },
        ] }),
        json!({ "type": "choice", "id": "when", "instead": true, "label": l.t("Works", "Работает"), "value": plain,
            "options": whens }),
    ];
    if when != When::Never {
        items.push(json!({ "type": "header", "text": l.t("What it moves", "Что двигает") }));
        items.push(json!({ "type": "choice", "look": "tiles", "id": "to", "label": l.t("Moves", "Двигает"), "value": if g.stick { "other" } else { "mouse" }, "options": [
            { "value": "mouse", "label": l.t("Mouse", "Мышь"), "note": l.t("more exact", "точнее") },
            { "value": "other", "label": l.t("Right stick", "Правый стик"), "note": l.t("if the game takes no mouse", "если игре мешает мышь") },
        ] }));
        items.push(json!({ "type": "slider", "id": "sens", "label": l.t("Sensitivity", "Чувствительность"), "value": g.sens(), "min": 10, "max": 500, "step": 10, "unit": "%" }));
        if g.stick {
            items.push(json!({ "type": "slider", "id": "start", "label": l.t("The least tilt", "Начальный наклон"), "value": g.start(), "min": 0, "max": 50, "step": 5, "unit": "%",
                "hint": l.t("Up, if the game misses small turns; down, if it jumps", "Больше, если игра не замечает мелких движений; меньше, если прицел дёргается") }));
        }
        items.push(json!({ "type": "toggle", "id": "turned", "label": l.t("Up is down", "Перевернуть по вертикали"), "value": g.turned }));
        items.push(json!({ "type": "text", "text": l.t(
            "If it creeps by itself, put the pad on a table for two seconds: its gyroscope finds its nought.",
            "Если прицел ползёт сам, положи геймпад на стол на пару секунд: гироскоп найдёт свой ноль.") }));
    }
    items.push(json!({ "type": "text", "text": if own {
        l.t("Works with Steam Controller, DualSense, DualShock 4 and this handheld itself.", "Работает со Steam Controller, DualSense, DualShock 4 и самой приставкой.")
    } else {
        l.t("Works with Steam Controller, DualSense and DualShock 4.", "Работает со Steam Controller, DualSense и DualShock 4.")
    } }));
    if own && !fast {
        items.push(json!({ "type": "text", "text": l.t(
            "The handheld's own gyroscope measures too seldom, aiming goes by steps: the shell may not change that without its udev rule.",
            "Гироскоп самой приставки измеряет слишком редко, и прицел идёт рывками: без правила udev оболочке не разрешено это изменить.") }));
    }
    json!({ "title": format!("{}: {whose}", l.t("Gyroscope", "Гироскоп")), "items": items })
}

fn pad_page(l: &Say, id: &str, layout: &Layout, whose: &str) -> Value {
    let r = layout.pads.get(id).cloned().unwrap_or_default();
    let options: Vec<Value> = USES.iter().map(|u| json!({ "value": u.0, "label": l.t(u.2, u.3), "note": l.t(u.4, u.5) })).collect();
    let mut items = vec![json!({ "type": "choice", "look": "tiles", "id": "use", "label": l.t("Works as", "Работает как"), "value": r.of().0, "options": options })];
    if matches!(r.of().1, Use::Mouse | Use::Scroll) {
        items.push(json!({ "type": "slider", "id": "sens", "label": l.t("Sensitivity", "Чувствительность"), "value": r.sens(), "min": 10, "max": 400, "step": 10, "unit": "%",
            "hint": if r.of().1 == Use::Mouse { l.t("How far the pointer goes", "Насколько далеко идёт курсор") } else { l.t("How much it scrolls", "Насколько много прокручивает") } }));
    }
    match r.of().1 {
        Use::Scroll => items.push(json!({ "type": "toggle", "id": "turned", "label": l.t("The other way", "В обратную сторону"), "value": r.turned,
            "hint": l.t("Off: the page goes with the thumb, as on a phone", "Выключено: страница едет за пальцем, как на телефоне") })),
        Use::Finger => items.push(json!({ "type": "link", "page": "finger_set", "label": l.t("Speed, size and look of the circle", "Скорость, размер и вид кружка"), "value": "" })),
        _ => {}
    }
    // A DualSense's touchpad only clicks.
    if r.of().1 != Use::None && l.style != Style::Ps {
        items.push(json!({ "type": "text", "text": l.t(
            "How hard to press is set in Sticks.",
            "Сила нажатия настраивается на странице «Стики».") }));
    }
    json!({ "title": format!("{}: {whose}", pad_name(l, id)), "items": items })
}

/// A stick's own lines, over those of its press.
fn tilt_items(l: &Say, t: &Tilt) -> Vec<Value> {
    let mode = t.mode();
    let note = |id: &str| match id {
        "same" => l.t("not changed", "без замены"),
        "wasd" => l.t("walking", "ходьба"),
        "arrows" => l.t("keys", "клавиши"),
        "mouse" => l.t("the pointer, aiming", "курсор, прицел"),
        "cross" => l.t("of the pad", "геймпада"),
        _ => l.t("swapped", "поменять местами"),
    };
    let options: Vec<Value> = MODES.iter().map(|m| json!({ "value": m.0, "label": l.t(m.2, m.3), "note": note(m.0) })).collect();
    let mut items = vec![json!({ "type": "choice", "look": "tiles", "id": "stick", "label": l.t("Tilted", "Наклон"), "value": mode.0, "options": options })];
    // Of a key there is no more and no less.
    if matches!(mode.1, Mode::Mouse | Mode::Same | Mode::Other) {
        items.push(json!({ "type": "slider", "id": "sens", "label": l.t("Sensitivity", "Чувствительность"), "value": t.sens(), "min": 10, "max": 300, "step": 10, "unit": "%",
            "hint": if mode.1 == Mode::Mouse { l.t("How fast the pointer goes", "Насколько быстро идёт курсор") }
                    else { l.t("More: the game sees a full tilt sooner", "Больше: игра раньше видит полный наклон") } }));
    }
    items.push(json!({ "type": "slider", "id": "dead", "label": l.t("Dead zone", "Мёртвая зона"), "value": t.dead(), "min": 0, "max": 80, "step": 5, "unit": "%",
        "hint": if matches!(mode.1, Mode::Keys(_) | Mode::Cross) { l.t("How far to push for a key to be pressed", "Насколько отклонить, чтобы клавиша нажалась") }
                else { l.t("Closer to the middle it does nothing: helps against drift", "Ближе к центру стик молчит: помогает от дрейфа") } }));
    items
}

fn as_is(l: &Lang, b: Btn) -> String {
    if lower(b) { l.t("Nothing", "Ничего") } else if paddle(b) { l.t("Its usual action", "Обычное действие") } else { l.t("As it is", "Как есть") }.to_owned()
}

/// What else a button does: the lines over the choice of what it is.
fn more_items(l: &Say, b: &(Btn, &str, &str, &str), layout: &Layout) -> Vec<Value> {
    let m = layout.more.get(b.1).cloned().unwrap_or_default();
    let mut items = Vec::new();
    for (way, id) in Way::ALL {
        items.push(json!({ "type": "link", "page": format!("{ONE}{}:{id}", b.1), "label": way.name(l), "value": m.way(way).map_or_else(|| l.t("Nothing more", "Не задано").to_owned(), |t| format!("→ {}", t.name(l))) }));
    }
    if layout.turbos(b.0, b.1) {
        items.push(json!({ "type": "toggle", "id": "turbo", "label": l.t("Turbo", "Турбо"), "value": m.turbo.is_some(),
            "hint": if m.hold.is_some() { l.t("What it does when held is pressed again and again", "Действие удержания нажимается снова и снова") }
                    else { l.t("Held, it is pressed again and again", "Пока держишь, нажимается снова и снова") } }));
        if let Some(n) = m.turbo {
            items.push(json!({ "type": "slider", "id": "rate", "label": l.t("Presses a second", "Нажатий в секунду"), "value": n, "min": 2, "max": 20, "step": 1 }));
        }
    }
    items.push(json!({ "type": "header", "text": l.t("A plain press", "Обычное нажатие") }));
    if m.double.is_some() || m.hold.is_some() {
        items.push(json!({ "type": "text", "text": if m.double.is_some() {
            l.t("It comes a little late: first it has to be clear that no second press follows.", "Срабатывает с небольшой задержкой: сначала нужно понять, что второго нажатия не будет.")
        } else {
            l.t("It comes when the button is let go of.", "Срабатывает, когда кнопка отпущена.")
        } }));
    }
    items
}

/// What a target is chosen for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    /// A button's plain press, what else it does, a line of the ring.
    Plain(Btn),
    More,
    Item,
}

/// The pictures to choose a target in.
fn target_items(l: &Say, how: How, to: &Option<Target>) -> Vec<Value> {
    let same = || if let How::Plain(b) = how { as_is(l, b) } else { l.t("Nothing more", "Не задано").to_owned() };
    let kind = match to {
        None => "same",
        Some(Target::Nothing) => "none",
        Some(Target::Pad(_)) => "pad",
        Some(Target::Keys(_)) => "key",
        Some(Target::Mouse(_)) => "mouse",
        Some(Target::Ring) => "ring",
    };
    // The pictures; then the same as lists, for lenta.
    let label = to.as_ref().map_or_else(same, |t| t.name(l));
    let value = to.as_ref().map(Target::id).unwrap_or_default();
    let only = |kinds: &[&str]| if kinds.contains(&kind) { value.as_str() } else { "" };
    let mut keys: Vec<Value> = KEYS.iter().map(|k| json!({ "value": format!("key:{:?}", k.0), "label": l.t(k.1, k.2) })).collect();
    keys.extend(MOUSE.iter().map(|x| json!({ "value": format!("mouse:{}", x.1), "label": l.t(x.2, x.3) })));
    let pads: Vec<Value> = BUTTONS.iter().filter(|x| !paddle(x.0)).map(|x| json!({ "value": format!("pad:{}", x.1), "label": l.button(x.0) })).collect();
    let (key, with) = match to {
        Some(Target::Keys(all)) => all.split_last().map_or((None, &[][..]), |(k, m)| (Some(*k), m)),
        _ => (None, &[][..]),
    };
    let names: Vec<String> = with.iter().map(|m| format!("{m:?}")).collect();
    let mut items = Vec::new();
    items.push(json!({ "type": "board", "look": "keys", "id": "on_keys", "label": label, "value": only(&["key", "mouse"]), "with": names, "options": keys }));
    if let Some(key) = key {
        for (m, id, name) in MODS {
            items.push(json!({ "type": "toggle", "id": id, "label": format!("{} {name}", l.t("Together with", "Вместе с")), "value": with.contains(&m), "disabled": key == m }));
        }
    }
    let mut plain = match how {
        How::Plain(b) => vec![
            json!({ "value": "same", "label": l.t("As it is", "Как есть"), "note": if lower(b) { l.t("does nothing", "ничего не делает") } else if paddle(b) { l.t("its usual action", "обычное действие") } else { l.t("not changed", "без замены") } }),
            json!({ "value": "none", "label": l.t("Nothing", "Ничего"), "note": l.t("turned off", "отключена") }),
        ],
        How::More => vec![json!({ "value": "same", "label": same(), "note": l.t("only the plain press", "только обычное нажатие") })],
        How::Item => Vec::new(),
    };
    if how != How::Item {
        plain.push(json!({ "value": "ring", "label": l.t("Hotkeys' menu", "Меню хоткеев"), "note": l.t("in a ring, while held", "по кругу, пока держишь") }));
        items.push(json!({ "type": "choice", "look": "tiles", "id": "plain", "value": only(&["none", "ring"]).to_owned() + if to.is_none() { "same" } else { "" }, "options": plain }));
    }
    items.push(json!({ "type": "header", "text": l.t("Or another button of the pad", "Или другая кнопка геймпада") }));
    items.push(json!({ "type": "board", "look": "pad", "style": l.style.id(), "id": "on_pad", "label": label, "value": only(&["pad"]), "options": pads }));
    let lists = items.len();
    let mut kinds = vec![
        json!({ "value": "same", "label": same() }),
        json!({ "value": "pad", "label": if matches!(how, How::Plain(_)) { l.t("Another pad button", "Другая кнопка геймпада") } else { l.t("A pad button", "Кнопка геймпада") } }),
        json!({ "value": "key", "label": l.t("A key", "Клавиша") }),
        json!({ "value": "mouse", "label": l.t("A mouse button", "Кнопка мыши") }),
    ];
    if matches!(how, How::Plain(_)) {
        kinds.push(json!({ "value": "none", "label": l.t("Nothing", "Ничего") }));
    }
    if how != How::Item {
        kinds.push(json!({ "value": "ring", "label": l.t("Hotkeys' menu", "Меню хоткеев") }));
    }
    items.push(json!({ "type": "choice", "id": "kind", "label": l.t("Works as", "Работает как"), "value": kind, "options": kinds }));
    match to {
        Some(Target::Pad(_)) => {
            items.push(json!({ "type": "choice", "id": "to", "label": l.t("Button", "Кнопка"), "value": value, "options": pads }));
        }
        Some(Target::Mouse(_)) => {
            let options: Vec<Value> = MOUSE.iter().map(|x| json!({ "value": format!("mouse:{}", x.1), "label": l.t(x.2, x.3) })).collect();
            items.push(json!({ "type": "choice", "id": "to", "label": l.t("Button", "Кнопка"), "value": value, "options": options }));
        }
        Some(Target::Keys(_)) => {
            let options: Vec<Value> = KEYS.iter().map(|k| json!({ "value": format!("{:?}", k.0), "label": l.t(k.1, k.2) })).collect();
            items.push(json!({ "type": "choice", "id": "key", "label": l.t("Key", "Клавиша"), "value": key.map(|k| format!("{k:?}")), "options": options }));
        }
        _ => {}
    }
    for i in &mut items[lists..] {
        i["instead"] = json!(true);
    }
    items
}

fn button_page(l: &Say, b: &(Btn, &str, &str, &str), way: Option<Way>, layout: &Layout, whose: &str) -> Value {
    let more = layout.more.get(b.1).cloned().unwrap_or_default();
    let to = match way {
        None => layout.map().remove(&b.0),
        Some(w) => more.way(w),
    };
    let mut items = Vec::new();
    if let Some(w) = way {
        if to.is_some() {
            items.push(json!({ "type": "slider", "id": "ms", "label": if w == Way::Hold { l.t("Held for", "Сколько держать") } else { l.t("The second press within", "Второе нажатие не позже чем через") },
                "value": more.ms(w), "min": 100, "max": w.most(), "step": 50, "unit": l.t(" ms", " мс") }));
        }
    } else if stick(b.0) {
        items = tilt_items(l, &layout.sticks.get(b.1).cloned().unwrap_or_default());
        items.push(json!({ "type": "header", "text": format!("{} ({})", l.t("Pressed", "Нажатие"), b.1.to_uppercase()) }));
    }
    if way.is_none() {
        items.extend(more_items(l, b, layout));
    }
    items.extend(target_items(l, way.map_or(How::Plain(b.0), |_| How::More), &to));
    let title = match way {
        None => l.place(b.0),
        Some(w) => format!("{}, {}", l.button(b.0), w.name(l).to_lowercase()),
    };
    json!({ "title": format!("{title}: {whose}"), "items": items })
}

/// Another target for a button, as its page was asked.
fn changed(b: Btn, now: Option<Target>, id: &str, v: &Value) -> Result<Option<Target>> {
    let s = v.as_str().unwrap_or_default();
    Ok(match id {
        "kind" => match s {
            "same" => None,
            "none" => Some(Target::Nothing),
            "pad" => Some(Target::Pad(if paddle(b) { Btn::A } else { b })),
            "key" => Some(Target::Keys(vec![KeyCode::KEY_SPACE])),
            "mouse" => Some(Target::Mouse(KeyCode::BTN_LEFT)),
            "ring" => Some(Target::Ring),
            _ => anyhow::bail!("no such kind"),
        },
        "to" | "on_pad" => Some(Target::parse(s).context("no such button")?),
        "plain" => Target::parse(s).filter(|t| matches!(t, Target::Nothing | Target::Ring)),
        // Held together with it: as it was.
        "on_keys" => match (Target::parse(s).context("no such key")?, now) {
            (Target::Keys(new), Some(Target::Keys(mut all))) => {
                let k = *new.last().context("a key")?;
                all.pop();
                all.retain(|m| *m != k);
                all.push(k);
                Some(Target::Keys(all))
            }
            (t, _) => Some(t),
        },
        _ => {
            let Some(Target::Keys(mut all)) = now else { anyhow::bail!("not a key") };
            let key = all.pop().context("a key")?;
            if id == "key" {
                let k = KEYS.iter().find(|k| format!("{:?}", k.0) == s).context("no such key")?.0;
                all.retain(|m| *m != k);
                all.push(k);
            } else {
                let m = MODS.iter().find(|m| m.1 == id).context("no such line")?.0;
                let on = |x: KeyCode| if x == m { v.as_bool() == Some(true) } else { all.contains(&x) };
                all = MODS.iter().map(|m| m.0).filter(|x| *x != key && on(*x)).collect();
                all.push(key);
            }
            Some(Target::Keys(all))
        }
    })
}

fn change(store: &mut Store, front: Option<Front>, page: &str, id: &str, v: &Value) -> Result<()> {
    if kept::ours(page) {
        return kept::change(store, front.as_ref(), page, id, v);
    }
    let page = if page == MORE { PAGE } else { page };
    let class = front.as_ref().map(|f| f.class.clone());
    if let Some(p) = page.strip_prefix(ONE).filter(|p| PADS.contains(p)) {
        let layout = store.layout_mut(class.as_deref());
        let mut r = layout.pads.remove(p).unwrap_or_default();
        match id {
            "use" => (r.mode, r.sens) = (v.as_str().filter(|v| USES.iter().any(|u| u.0 == *v)).context("no such use")?.to_owned(), None),
            "sens" => r.sens = v.as_f64(),
            "turned" => r.turned = v.as_bool() == Some(true),
            _ => anyhow::bail!("no such line"),
        }
        if r.of().1 != Use::Finger {
            layout.pads.insert(p.to_owned(), r);
        }
        return Ok(());
    }
    if page == RING {
        let layout = store.layout_mut(class.as_deref());
        let opener = layout.opener();
        let s = v.as_str().unwrap_or_default();
        match id {
            "held" | "plain" | "when" if s == "never" => layout.open_by(None, false),
            "held" | "plain" | "when" => {
                button(s).context("no such button")?;
                layout.open_by(Some(s), opener.is_some_and(|o| o.1));
            }
            "short" => layout.open_by(opener.map(|o| o.0), v.as_bool() == Some(true)),
            "by" => layout.ring.left = s == "left",
            "add" => {
                anyhow::ensure!(layout.ring.items.len() < HOTS, "no more room");
                layout.ring.items.push(Hot::default());
            }
            _ => anyhow::bail!("no such line"),
        }
        return Ok(());
    }
    if let Some(i) = page.strip_prefix(HOT).and_then(|i| i.parse::<usize>().ok()) {
        let all = &mut store.layout_mut(class.as_deref()).ring.items;
        let n = all.len();
        let h = all.get_mut(i).context("no such line")?;
        match id {
            "name" => h.name = v.as_str().unwrap_or_default().trim().chars().take(24).collect(),
            "delete" => _ = all.remove(i),
            "place" => {
                let to = v.as_u64().map(|x| x as usize).filter(|x| *x < n).context("no such place")?;
                let h = all.remove(i);
                all.insert(to, h);
            }
            _ => {
                let to = changed(Btn::A, Target::parse(&h.to), id, v)?.filter(|t| !matches!(t, Target::Ring | Target::Nothing));
                h.to = to.map(|t| t.id()).unwrap_or_default();
            }
        }
        return Ok(());
    }
    if page == GYRO {
        let g = &mut store.layout_mut(class.as_deref()).gyro;
        let s = v.as_str().unwrap_or_default();
        match id {
            "held" | "plain" | "when" => {
                let when = if s == "never" { String::new() } else { s.to_owned() };
                let new = Turning { when, ..g.clone() };
                anyhow::ensure!(s == "never" || new.when() != When::Never, "no such button");
                *g = new;
            }
            // Each has its own measure.
            "to" => (g.stick, g.sens) = (s == "other", None),
            "sens" => g.sens = v.as_f64(),
            "start" => g.start = v.as_f64(),
            "turned" => g.turned = v.as_bool() == Some(true),
            _ => anyhow::bail!("no such line"),
        }
        return Ok(());
    }
    if let Some((b, way)) = page.strip_prefix(ONE).and_then(Way::of) {
        let btn = button(b).context("no such button")?;
        return store.layout_mut(class.as_deref()).other(b, |m| {
            if id == "ms" {
                *m.slot(way).1 = v.as_f64();
            } else {
                *m.slot(way).0 = changed(btn, m.way(way), id, v)?.map(|t| t.id());
            }
            Ok(())
        });
    }
    if let Some(b) = page.strip_prefix(ONE) {
        let btn = button(b).context("no such button")?;
        let layout = store.layout_mut(class.as_deref());
        if matches!(id, "turbo" | "rate") {
            return layout.other(b, |m| {
                m.turbo = if id == "rate" { v.as_f64() } else { (v.as_bool() == Some(true)).then_some(10.0) };
                Ok(())
            });
        }
        if stick(btn) && matches!(id, "stick" | "sens" | "dead") {
            let mut t = layout.sticks.remove(b).unwrap_or_default();
            match id {
                // Each has a dead zone of its own, and its own measure.
                "stick" => (t.mode, t.sens, t.dead) = (v.as_str().filter(|v| MODES.iter().any(|m| m.0 == *v)).context("no such mode")?.to_owned(), None, None),
                "sens" => t.sens = v.as_f64(),
                _ => t.dead = v.as_f64(),
            }
            if t.mode().0 != "same" || t.dead() > 0.0 || t.sens() != 100.0 {
                layout.sticks.insert(b.to_owned(), t);
            }
            return Ok(());
        }
        match changed(btn, layout.map().remove(&btn), id, v)? {
            Some(t) => layout.buttons.insert(b.to_owned(), t.id()),
            None => layout.buttons.remove(b),
        };
        return Ok(());
    }
    match id {
        "pin" => {
            let f = front.context("no app in front")?;
            if v.as_bool() == Some(true) {
                // It starts as what holds now.
                let layout = store.all.clone();
                store.apps.entry(f.class).or_insert(App { name: f.name, layout });
            } else if store.apps.contains_key(&f.class) {
                kept::remember(store, Some(&f.class));
                store.apps.remove(&f.class);
            }
        }
        "who" => store.layout_mut(class.as_deref()).who = v.as_str().filter(|v| matches!(*v, "auto" | "shell" | "steam" | "both")).context("no such choice")?.to_owned(),
        "clear" => {
            kept::remember(store, class.as_deref().filter(|c| store.apps.contains_key(*c)));
            let layout = store.layout_mut(class.as_deref());
            *layout = Layout { who: std::mem::take(&mut layout.who), ..Layout::default() };
        }
        id => {
            let class = id.strip_prefix("unpin:").context("no such line")?;
            store.apps.remove(class);
            store.before.remove(class);
        }
    }
    Ok(())
}

pub fn set(l: &Lang, on: &str, id: &str, v: &Value) -> Value {
    let front = front();
    let done = Store::load().and_then(|mut store| {
        if id == LOOK {
            crate::config::set(LOOK, toml_edit::value(match v.as_str() {
                Some("auto") => "auto",
                v => Style::named(v.unwrap_or_default()).id(),
            }))?;
            return Ok(store);
        }
        change(&mut store, front.clone(), on, id, v)?;
        store.save()?;
        Ok(store)
    });
    match done {
        // To the new line; from the one that is gone, or somewhere else.
        Ok(mut store) if on == RING && id == "add" => json!({ "open": format!("{HOT}{}", store.layout_mut(front.as_ref().map(|f| f.class.as_str())).ring.items.len() - 1) }),
        Ok(_) if on.starts_with(HOT) && matches!(id, "delete" | "place") => json!({ "back": true }),
        Ok(store) => kept::answer(l, on, id, &store).unwrap_or_else(|| page_of(&say(l), on, &store, front)),
        Err(e) => json!({ "error": format!("{}: {e:#}", l.t("Not saved", "Не сохранено")) }),
    }
}

pub fn press(l: &Lang, on: &str, id: &str) -> Value {
    set(l, on, id, &Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(map: &[(Btn, &str)]) -> Engine {
        let mut e = Engine::default();
        e.set(Rules { buttons: map.iter().map(|(b, t)| (*b, Target::parse(t).unwrap())).collect(), ..Default::default() });
        e
    }

    #[test]
    fn as_it_is_without_a_map() {
        let mut e = Engine::default();
        assert_eq!(e.press(Btn::X, true), [Act::Pad(KeyCode::BTN_NORTH, true)]);
        assert_eq!(e.hat(0, -1), [Act::Hat(0, -1)]);
        assert_eq!(e.hat(0, 1), [Act::Hat(0, 1)]);
        assert_eq!(e.trigger(1, 40), [Act::Trig(1, 40)]);
        assert_eq!(e.trigger(1, 200), [Act::Trig(1, 200)]);
        assert_eq!(e.rest(), [Act::Pad(KeyCode::BTN_NORTH, false), Act::Hat(0, 0), Act::Trig(1, 0)]);
        assert!(e.rest().is_empty());
    }

    #[test]
    fn two_holders_of_one_button() {
        let mut e = engine(&[(Btn::Paddle1, "pad:a")]);
        assert_eq!(e.press(Btn::A, true), [Act::Pad(KeyCode::BTN_SOUTH, true)]);
        assert!(e.press(Btn::Paddle1, true).is_empty());
        assert!(e.press(Btn::A, false).is_empty());
        assert_eq!(e.press(Btn::Paddle1, false), [Act::Pad(KeyCode::BTN_SOUTH, false)]);
    }

    #[test]
    fn keys_triggers_and_the_dpad() {
        let mut e = engine(&[(Btn::L2, "key:ctrl+KEY_C"), (Btn::R2, "pad:lt"), (Btn::Up, "mouse:right"), (Btn::B, "pad:rt"), (Btn::A, "none"), (Btn::Y, "pad:down")]);
        // A light pull is not a press.
        assert!(e.trigger(0, 100).is_empty());
        assert_eq!(e.trigger(0, 200), [Act::Key(KeyCode::KEY_LEFTCTRL, true), Act::Key(KeyCode::KEY_C, true)]);
        assert!(e.trigger(0, 100).is_empty());
        assert_eq!(e.trigger(0, 10), [Act::Key(KeyCode::KEY_C, false), Act::Key(KeyCode::KEY_LEFTCTRL, false)]);
        assert_eq!(e.trigger(1, 77), [Act::Trig(0, 77)]);
        assert_eq!(e.press(Btn::B, true), [Act::Trig(1, 255)]);
        assert_eq!(e.hat(1, -1), [Act::Mouse(KeyCode::BTN_RIGHT, true)]);
        assert_eq!(e.hat(1, 0), [Act::Mouse(KeyCode::BTN_RIGHT, false)]);
        assert!(e.press(Btn::A, true).is_empty());
        assert_eq!(e.press(Btn::Y, true), [Act::Hat(1, 1)]);
        // Another map lets go of everything.
        assert_eq!(e.set(Rules::default()), [Act::Trig(0, 0), Act::Trig(1, 0), Act::Hat(1, 0)]);
    }

    #[test]
    fn sticks_as_keys_mouse_and_themselves() {
        let with = |l: &str, r: &str| {
            let tilt = |m: &str| Tilt { mode: m.into(), ..Default::default() };
            let mut e = Engine::default();
            e.set(Layout { sticks: [("l3".to_owned(), tilt(l)), ("r3".to_owned(), tilt(r))].into(), ..Default::default() }.rules());
            e
        };
        let (w, d) = (KeyCode::KEY_W, KeyCode::KEY_D);
        let mut e = with("wasd", "mouse");
        assert!(e.stick(1, -9000).is_empty());
        assert_eq!(e.stick(1, -30000), [Act::Key(w, true)]);
        // Both at once on the diagonal, and no chatter at its edge.
        assert_eq!(e.stick(0, 20000), [Act::Key(d, true)]);
        assert!(e.stick(0, 12000).is_empty());
        assert_eq!(e.stick(0, 2000), [Act::Key(d, false)]);
        assert!(e.stick(1, -11500).is_empty());
        assert_eq!(e.stick(1, -9000), [Act::Key(w, false)]);
        // The pointer: not by a drift, by parts of a step too, and not after.
        e.stick(2, 2000);
        assert!(!e.moves() && e.moved(1.0) == (0, 0));
        assert!(e.stick(2, 32767).is_empty() && e.moves());
        assert_eq!(e.moved(0.5), (600, 0));
        e.stick(2, 12000);
        assert!((0..100).map(|_| e.moved(0.004).0).sum::<i32>() > 20);
        e.rest();
        assert!(!e.moves() && e.moved(1.0) == (0, 0));
        let mut e = with("other", "cross");
        assert_eq!(e.stick(0, 1234), [Act::Stick(2, 1234)]);
        assert_eq!(e.stick(3, 32767), [Act::Hat(1, 1)]);
        assert_eq!(e.rest(), [Act::Hat(1, 0), Act::Stick(2, 0)]);
        // As it is: every value as it came; with a dead zone, from nothing.
        let mut e = Engine::default();
        assert_eq!(e.stick(1, -32768), [Act::Stick(1, -32768)]);
        e.set(Rules { sticks: [Stick { dead: 0.5, ..Default::default() }, Stick::default()], ..Default::default() });
        assert!(e.stick(0, 16000).is_empty());
        assert!(matches!(e.stick(0, 24575)[..], [Act::Stick(0, v)] if (v - 16383).abs() < 20));
        assert_eq!(e.stick(0, 32767), [Act::Stick(0, 32767)]);
        // Twice as much of it, and no further than the edge.
        e.set(Rules { sticks: [Stick { sens: 2.0, ..Default::default() }, Stick::default()], ..Default::default() });
        assert!(matches!(e.stick(0, 8000)[..], [Act::Stick(0, v)] if (v - 16000).abs() < 3));
        assert!(matches!(e.stick(0, 30000)[..], [Act::Stick(0, v)] if v > 32700));
    }

    fn timed(b: Btn, plain: Option<&str>, m: More) -> Engine {
        let mut e = Engine::default();
        let id = BUTTONS.iter().find(|x| x.0 == b).unwrap().1.to_owned();
        let buttons = plain.map(|t| (id.clone(), t.to_owned())).into_iter().collect();
        e.set(Layout { buttons, more: [(id, m)].into(), ..Default::default() }.rules());
        e
    }

    fn after(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn short_or_held() {
        let (a, k) = (|on| Act::Pad(KeyCode::BTN_SOUTH, on), |on| Act::Key(KeyCode::KEY_E, on));
        let mut e = timed(Btn::A, None, More { hold: Some("key:KEY_E".into()), ..Default::default() });
        assert!(e.press(Btn::A, true).is_empty() && e.due().is_some());
        // Too early yet; then held as long as the button is.
        assert!(e.tick(after(200)).is_empty());
        assert_eq!(e.tick(after(310)), [k(true)]);
        assert!(e.due().is_none() && e.tick(after(5000)).is_empty());
        assert_eq!(e.press(Btn::A, false), [k(false)]);
        // Short: known when it is up, and long enough to be seen.
        e.press(Btn::A, true);
        assert_eq!(e.press(Btn::A, false), [a(true)]);
        assert!(e.tick(after(20)).is_empty());
        assert_eq!(e.tick(after(70)), [a(false)]);
        assert!(e.due().is_none());
        // Taken away meanwhile: nothing comes of it later.
        e.press(Btn::A, true);
        assert!(e.rest().is_empty() && e.due().is_none() && e.tick(after(1000)).is_empty());
        // Other buttons wait for nothing.
        assert_eq!(e.press(Btn::X, true), [Act::Pad(KeyCode::BTN_NORTH, true)]);
    }

    #[test]
    fn once_or_twice() {
        let (b, k) = (|on| Act::Pad(KeyCode::BTN_EAST, on), |on| Act::Key(KeyCode::KEY_Q, on));
        let double = More { double: Some("key:KEY_Q".into()), ..Default::default() };
        let mut e = timed(Btn::B, None, double.clone());
        e.press(Btn::B, true);
        assert!(e.press(Btn::B, false).is_empty());
        assert_eq!(e.press(Btn::B, true), [k(true)]);
        assert_eq!(e.press(Btn::B, false), [k(false)]);
        assert!(e.due().is_none());
        // Once, and no other came.
        e.press(Btn::B, true);
        e.press(Btn::B, false);
        assert_eq!(e.tick(after(260)), [b(true)]);
        assert_eq!(e.tick(after(330)), [b(false)]);
        // Held: the plain one, as long as it is.
        e.press(Btn::B, true);
        assert_eq!(e.tick(after(260)), [b(true)]);
        assert_eq!(e.press(Btn::B, false), [b(false)]);
        // With something for holding too.
        let mut e = timed(Btn::B, None, More { hold: Some("mouse:left".into()), ..double });
        e.press(Btn::B, true);
        assert_eq!(e.tick(after(310)), [Act::Mouse(KeyCode::BTN_LEFT, true)]);
        assert_eq!(e.press(Btn::B, false), [Act::Mouse(KeyCode::BTN_LEFT, false)]);
        assert!(e.due().is_none());
    }

    #[test]
    fn again_and_again() {
        let turbo = More { turbo: Some(10.0), ..Default::default() };
        let mut e = timed(Btn::R2, None, turbo.clone());
        // A trigger is all the way or not at all then.
        assert!(e.trigger(1, 100).is_empty());
        assert_eq!(e.trigger(1, 200), [Act::Trig(1, 255)]);
        assert_eq!(e.tick(after(51)), [Act::Trig(1, 0)]);
        assert!(e.tick(after(90)).is_empty());
        assert_eq!(e.tick(after(101)), [Act::Trig(1, 255)]);
        assert_eq!(e.trigger(1, 0), [Act::Trig(1, 0)]);
        assert!(e.due().is_none());
        // Only what comes of holding it.
        let mut e = timed(Btn::A, None, More { hold: Some("pad:x".into()), ..turbo.clone() });
        e.press(Btn::A, true);
        assert_eq!(e.tick(after(310)), [Act::Pad(KeyCode::BTN_NORTH, true)]);
        assert_eq!(e.tick(after(365)), [Act::Pad(KeyCode::BTN_NORTH, false)]);
        // The shell's own actions are not repeated, but come of a short press.
        let mut e = timed(Btn::Paddle1, None, turbo.clone());
        assert!(!e.maps(Btn::Paddle1));
        e = timed(Btn::Paddle1, None, More { hold: Some("key:KEY_M".into()), ..Default::default() });
        assert!(e.maps(Btn::Paddle1));
        e.press(Btn::Paddle1, true);
        assert_eq!(e.press(Btn::Paddle1, false), [Act::Usual(Btn::Paddle1, true)]);
        assert_eq!(e.tick(after(70)), [Act::Usual(Btn::Paddle1, false)]);
    }

    #[test]
    fn hotkeys_in_a_ring() {
        let l = Say { lang: Lang(true), style: Style::Ps, auto: false };
        let mut s = Store::default();
        let set = |s: &mut Store, page: &str, id: &str, v: Value| change(s, None, page, id, &v);
        for (i, k) in ["KEY_M", "KEY_I", "KEY_J", "KEY_K"].iter().enumerate() {
            set(&mut s, RING, "add", Value::Null).unwrap();
            set(&mut s, &format!("{HOT}{i}"), "on_keys", json!(format!("key:{k}"))).unwrap();
        }
        set(&mut s, "buttons:ring:0", "name", json!(" Карта ")).unwrap();
        set(&mut s, RING, "held", json!("rb")).unwrap();
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let engine = |s: &Store| { let mut e = Engine::default(); e.set(s.all.rules()); e };
        let key = |k, on| Act::Key(k, on);
        let mut e = engine(&s);
        assert_eq!(ring_words(e.ring().unwrap())[..2], ["Карта", "I"]);
        // Open at once; the stick is the ring's, the other one is not.
        assert_eq!(e.press(Btn::R1, true), [Act::Ring(true, false)]);
        assert!(e.stick(2, 30000).is_empty());
        assert_eq!(e.pointed(), Some(Some(1)));
        assert_eq!(e.stick(0, 30000), [Act::Stick(0, 30000)]);
        // Chosen: pressed shortly; the stick is the game's after it was back.
        assert_eq!(e.press(Btn::R1, false), [Act::Ring(false, true), key(KeyCode::KEY_I, true)]);
        assert!(e.stick(2, 29000).is_empty());
        assert_eq!(e.tick(after(70)), [key(KeyCode::KEY_I, false)]);
        e.stick(2, 0);
        assert_eq!(e.stick(2, 20000), [Act::Stick(2, 20000)]);
        e.rest();
        // The stick let go of together with the button; and well before it.
        e.press(Btn::R1, true);
        e.stick(3, -30000);
        e.stick(3, 0);
        assert_eq!(e.pointed(), Some(None));
        assert_eq!(e.press(Btn::R1, false)[1..], [key(KeyCode::KEY_M, true)]);
        e.rest();
        e.press(Btn::R1, true);
        e.stick(3, -30000);
        e.stick(3, 0);
        e.pick.as_mut().unwrap().last.as_mut().unwrap().1 -= Duration::from_millis(300);
        assert_eq!(e.press(Btn::R1, false), [Act::Ring(false, false)]);
        // By a thumb; which does nothing else till it is lifted.
        e.press(Btn::R1, true);
        assert!(e.touched(0, Some((0.0, 0.9))) && !e.touched(1, Some((0.0, 0.9))));
        assert_eq!(e.press(Btn::R1, false)[1..], [key(KeyCode::KEY_J, true)]);
        assert!(e.touched(0, Some((0.0, 0.5))) && e.touched(0, None) && !e.touched(0, Some((0.0, 0.5))));
        // Taken away by the shell: nothing is chosen.
        e.rest();
        e.press(Btn::R1, true);
        e.stick(2, 30000);
        assert_eq!(e.rest(), [Act::Ring(false, false)]);
        // With its short press kept.
        set(&mut s, RING, "short", json!(true)).unwrap();
        assert_eq!(s.all.opener(), Some(("rb", true)));
        let mut e = engine(&s);
        assert!(e.press(Btn::R1, true).is_empty());
        assert_eq!(e.press(Btn::R1, false), [Act::Pad(KeyCode::BTN_TR, true)]);
        e.rest();
        e.press(Btn::R1, true);
        assert_eq!(e.tick(after(210)), [Act::Ring(true, false)]);
        // On another button it is no more on that one; the pages.
        set(&mut s, RING, "held", json!("pl")).unwrap();
        assert_eq!((s.all.opener(), s.all.more.len()), (Some(("pl", true)), 1));
        assert!(page_of(&l, PAGE, &s, None).to_string().contains("пунктов: 4"));
        assert!(page_of(&l, RING, &s, None).to_string().contains("Карта"));
        let one = page_of(&l, "buttons:ring:1", &s, None);
        assert!(one["title"] == "I: Все игры" && !one.to_string().contains("Меню хоткеев"));
        set(&mut s, "buttons:ring:0", "place", json!(2)).unwrap();
        set(&mut s, "buttons:ring:0", "delete", Value::Null).unwrap();
        assert_eq!(s.all.ring.items.iter().map(|h| h.title(&l)).collect::<Vec<_>>(), ["J", "Карта", "K"]);
        set(&mut s, "buttons:pl", "plain", json!("ring")).unwrap();
        assert!(!s.all.turbos(Btn::Paddle1, "pl"));
        set(&mut s, RING, "plain", json!("never")).unwrap();
        assert_eq!(s.all.opener(), None);
        // With no lines there is nothing to open.
        s.all.ring.items.clear();
        s.all.open_by(Some("rb"), false);
        assert!(engine(&s).press(Btn::R1, true).is_empty());
    }

    #[test]
    fn turning_aims() {
        let l = Say { lang: Lang(true), style: Style::Ps, auto: false };
        let mut s = Store::default();
        let set = |s: &mut Store, id: &str, v: Value| change(s, None, GYRO, id, &v);
        let engine = |s: &Store| { let mut e = Engine::default(); e.set(s.all.rules()); e };
        assert!(!engine(&s).gyro());
        set(&mut s, "held", json!("lt")).unwrap();
        set(&mut s, "sens", json!(200)).unwrap();
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        // With the trigger, which stays what it is; by parts of a step too.
        let mut e = engine(&s);
        assert!(e.gyro() && !e.aims());
        assert_eq!(e.trigger(0, 90), [Act::Trig(0, 90)]);
        assert!(e.aims());
        assert_eq!(e.turned(1.0, 0.5, 0.004).0, (60, -30));
        assert!((59..=60).contains(&(0..100).map(|_| e.turned(0.01, 0.0, 0.004).0.0).sum::<i32>()));
        e.trigger(0, 0);
        assert!(!e.aims());
        // The stick: faster is further, and back when the button is up or
        // the pad says no more.
        set(&mut s, "to", json!("other")).unwrap();
        set(&mut s, "held", json!("lb")).unwrap();
        let mut e = engine(&s);
        e.press(Btn::L1, true);
        assert!(matches!(e.turned(0.3, 0.0, 0.004).1[..], [Act::Stick(2, v)] if (v - 19660).abs() < 20));
        assert_eq!(e.tick(Instant::now() + Duration::from_millis(70)), [Act::Stick(2, 0)]);
        assert!(e.due().is_none());
        e.turned(0.3, 0.0, 0.004);
        assert!(e.press(Btn::L1, false).contains(&Act::Stick(2, 0)));
        // A paddle that aims is not the shell's, a thumb will do as well.
        set(&mut s, "held", json!("pl")).unwrap();
        let mut e = engine(&s);
        assert!(e.maps(Btn::Paddle1) && e.press(Btn::Paddle1, true).is_empty() && e.aims());
        set(&mut s, "held", json!("padr")).unwrap();
        let mut e = engine(&s);
        e.touched(0, Some((0.0, 0.0)));
        assert!(e.aims());
        assert!(set(&mut s, "held", json!("guide")).is_err());
        assert!(page_of(&l, PAGE, &s, None).to_string().contains("\"page\":\"buttons:gyro\""));
        let page = page_of(&l, GYRO, &s, None);
        let lines = crate::settings::lines(&page, &[], None);
        assert!(lines.iter().any(|l| l.stop() == "held=padr"));
        assert!(!lines.iter().any(|l| l.key == "when"));
        set(&mut s, "plain", json!("never")).unwrap();
        assert_eq!(s.all.rules().gyro.when, When::Never);
    }

    #[test]
    fn what_else_is_kept() {
        let l = Say { lang: Lang(true), style: Style::Xbox, auto: false };
        let mut s = Store::default();
        let set = |s: &mut Store, page: &str, id: &str, v: Value| change(s, None, page, id, &v);
        set(&mut s, "buttons:b:hold", "on_keys", json!("key:KEY_E")).unwrap();
        set(&mut s, "buttons:b:hold", "ctrl", json!(true)).unwrap();
        set(&mut s, "buttons:b:hold", "ms", json!(400)).unwrap();
        set(&mut s, "buttons:b:double", "on_pad", json!("pad:x")).unwrap();
        set(&mut s, "buttons:b", "turbo", json!(true)).unwrap();
        set(&mut s, "buttons:b", "rate", json!(5)).unwrap();
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let t = s.all.rules().more.remove(&Btn::B).unwrap();
        assert_eq!(t.hold, Some((Target::parse("key:ctrl+KEY_E").unwrap(), Duration::from_millis(400))));
        assert_eq!((t.double, t.turbo), (Some((Target::Pad(Btn::X), Duration::from_millis(250))), Some(Duration::from_millis(100))));
        let p = page_of(&l, PAGE, &s, None).to_string();
        assert!(p.contains("Как есть, держать: Клавиша Ctrl + E, 2×: X, турбо"), "{p}");
        assert!(page_of(&l, "buttons:b:hold", &s, None)["title"] == "B, удержание: Все игры");
        assert!(set(&mut s, "buttons:b:thrice", "on_pad", json!("pad:x")).is_err());
        for (w, id, v) in [("b:hold", "plain", json!("same")), ("b:double", "kind", json!("same")), ("b", "turbo", json!(false))] {
            set(&mut s, &format!("buttons:{w}"), id, v).unwrap();
        }
        assert!(s.all.more.is_empty());
        // Steam's rules: only the paddles'.
        for b in ["a:hold", "pl:hold"] {
            set(&mut s, &format!("buttons:{b}"), "on_keys", json!("key:KEY_M")).unwrap();
        }
        s.all.who = "both".into();
        let f = Front { class: "g".into(), name: "G".into(), game: true, steam: true, sony: false };
        assert_eq!(now(&s, Some(&f)).more.keys().collect::<Vec<_>>(), [&Btn::Paddle1]);
    }

    #[test]
    fn a_stick_is_kept() {
        let mut s = Store::default();
        let set = |s: &mut Store, id: &str, v: Value| change(s, None, "buttons:r3", id, &v);
        set(&mut s, "stick", json!("mouse")).unwrap();
        set(&mut s, "sens", json!(150)).unwrap();
        set(&mut s, "dead", json!(20)).unwrap();
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(s.all.rules().sticks[1], Stick { mode: Mode::Mouse, sens: 1.5, dead: 0.2 });
        assert!(set(&mut s, "stick", json!("wheel")).is_err());
        set(&mut s, "stick", json!("same")).unwrap();
        assert!(s.all.sticks.is_empty());
    }

    #[test]
    fn a_trackpad_is_kept() {
        let mut s = Store::default();
        let set = |s: &mut Store, id: &str, v: Value| change(s, None, "buttons:padl", id, &v);
        set(&mut s, "use", json!("scroll")).unwrap();
        set(&mut s, "sens", json!(150)).unwrap();
        set(&mut s, "turned", json!(true)).unwrap();
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(s.all.rules().pads, [Pad::default(), Pad { mode: Use::Scroll, sens: 1.5, turned: true }]);
        assert!(set(&mut s, "use", json!("wheel")).is_err());
        set(&mut s, "use", json!("finger")).unwrap();
        assert!(s.all.pads.is_empty());
        // Said where none of it holds.
        let l = Say { lang: Lang(true), style: Style::Ps, auto: false };
        for (sony, page) in [(true, PAGE), (true, "buttons:padr"), (false, PAGE), (false, "buttons:padr")] {
            let f = Front { class: "g".into(), name: "G".into(), game: true, steam: false, sony };
            assert_eq!(page_of(&l, page, &s, Some(f)).to_string().contains(native_note(&l)), sony, "{page}");
        }
        // Where Steam rules they are fingers; on the desktop as in games.
        s.all.pads.insert("padr".into(), Rub { mode: "mouse".into(), ..Default::default() });
        let f = |game, steam| Front { class: "g".into(), name: "G".into(), game, steam, sony: false };
        let mode = |s: &Store, f: Front| now(s, Some(&f)).pads[0].mode;
        assert_eq!((mode(&s, f(true, false)), mode(&s, f(true, true)), mode(&s, f(false, false))), (Use::Mouse, Use::Finger, Use::Mouse));
        assert_eq!(now(&s, None).pads[0].mode, Use::Mouse);
    }

    #[test]
    fn targets_are_kept_as_they_are_read() {
        for t in ["none", "pad:menu", "mouse:back", "key:KEY_SPACE", "key:ctrl+shift+KEY_F5", "key:KEY_LEFTCTRL"] {
            assert_eq!(Target::parse(t).unwrap().id(), t);
        }
        for t in ["", "pad:pl", "pad:guide", "key:KEY_POWER", "key:super+KEY_A", "mouse:up"] {
            assert_eq!(Target::parse(t), None, "{t}");
        }
        for (i, k) in KEYS.iter().enumerate() {
            assert!(!KEYS[..i].iter().any(|x| x.0 == k.0), "{k:?} twice");
        }
    }

    #[test]
    fn every_target_has_a_place_in_the_pictures() {
        use crate::dummy::{Look, bare, places};
        assert_eq!(Target::Pad(Btn::A).short(&Say { lang: Lang(true), style: Style::Ps, auto: false }), "Крестик");
        let l = Say { lang: Lang(true), style: Style::Xbox, auto: false };
        let map = Layout { buttons: [("x".to_owned(), "key:ctrl+KEY_C".to_owned())].into(), ..Default::default() };
        let page = button_page(&l, &BUTTONS[2], None, &map, "");
        for (id, look) in [("on_keys", Look::Keys), ("on_pad", Look::Pad(Style::Xbox))] {
            let i = page["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap();
            let ids: Vec<&str> = i["options"].as_array().unwrap().iter().map(|o| o["value"].as_str().unwrap()).collect();
            let places: Vec<&str> = places(look).iter().map(|p| p.id).filter(|p| !p.is_empty()).collect();
            for t in &ids {
                assert!(Target::parse(t).is_some() && places.contains(&bare(t)), "{t}");
            }
            let lone: Vec<_> = places.iter().filter(|p| !ids.iter().any(|t| bare(t) == **p)).collect();
            assert!(if look == Look::Keys { lone.is_empty() } else { lone == [&"pl", &"pr"] }, "{lone:?}");
        }
        // Another key keeps what is held with it; the lists are only lenta's.
        let now = map.map().remove(&Btn::X);
        assert_eq!(changed(Btn::X, now.clone(), "on_keys", &json!("key:KEY_V")).unwrap().unwrap().id(), "key:ctrl+KEY_V");
        assert_eq!(changed(Btn::X, now.clone(), "on_keys", &json!("key:KEY_LEFTCTRL")).unwrap().unwrap().id(), "key:KEY_LEFTCTRL");
        assert_eq!(changed(Btn::X, now, "plain", &json!("same")).unwrap(), None);
        let lines = crate::settings::lines(&page, &[], None);
        assert!(!lines.iter().any(|l| l.key == "kind" || l.key == "key"));
        assert!(lines.iter().any(|l| l.stop() == "on_keys=key:KEY_C"));
    }

    #[test]
    fn whose_layout_it_is() {
        let f = |game, steam| Front { class: "g".into(), name: "G".into(), game, steam, sony: false };
        let buttons = BTreeMap::from([("a".to_owned(), "pad:b".to_owned()), ("pl".to_owned(), "key:KEY_M".to_owned())]);
        let mut s = Store { all: Layout { buttons, ..Default::default() }, ..Store::default() };
        assert_eq!(now(&s, Some(&f(true, false))).buttons.len(), 2);
        assert_eq!(now(&s, Some(&f(true, true))).buttons.len(), 0);
        assert_eq!(now(&s, Some(&f(false, false))).buttons.len(), 0);
        assert_eq!(now(&s, None).buttons.len(), 0);
        s.all.who = "both".into();
        assert_eq!(now(&s, Some(&f(true, true))).buttons.keys().collect::<Vec<_>>(), [&Btn::Paddle1]);
        s.all.who = "shell".into();
        assert_eq!(now(&s, Some(&f(true, true))).buttons.len(), 2);
        // Its own, changed apart from the common one; not a game either.
        change(&mut s, Some(f(false, false)), PAGE, "pin", &json!(true)).unwrap();
        change(&mut s, Some(f(false, false)), "buttons:a", "kind", &json!("key")).unwrap();
        change(&mut s, Some(f(false, false)), "buttons:a", "key", &json!("KEY_C")).unwrap();
        change(&mut s, Some(f(false, false)), "buttons:a", "ctrl", &json!(true)).unwrap();
        assert_eq!(s.apps["g"].layout.buttons["a"], "key:ctrl+KEY_C");
        assert_eq!(s.all.buttons["a"], "pad:b");
        assert_eq!(now(&s, Some(&f(false, false))).buttons.len(), 2);
        assert!(page_of(&Say { lang: Lang(true), style: Style::Xbox, auto: false }, PAGE, &s, Some(f(true, true))).to_string().contains("→ Клавиша Ctrl + C"));
        let back: Store = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        change(&mut s, None, PAGE, "unpin:g", &Value::Null).unwrap();
        assert!(s.apps.is_empty());
    }

    #[test]
    fn four_paddles_only_where_there_are() {
        let mut s = Store::default();
        let ids = |s: &Store, style| {
            let p = page_of(&Say { lang: Lang(true), style, auto: true }, PAGE, s, None);
            let links: Vec<String> = p["items"].as_array().unwrap().iter().filter_map(|i| i["page"].as_str()).map(str::to_owned).collect();
            (p["items"][0]["options"].as_array().unwrap().len(), links.contains(&"buttons:pl2".to_owned()))
        };
        assert_eq!(ids(&s, Style::Xbox), (18, false));
        assert_eq!(ids(&s, Style::Steam), (22, true));
        // One that was given something can still be found.
        change(&mut s, None, "buttons:pl2", "kind", &json!("none")).unwrap();
        assert_eq!(ids(&s, Style::Xbox), (18, true));
    }

    #[test]
    fn where_steam_goes_by_the_pad() {
        let of = |s: &str| format!("[x] Loaded Config\r\n[x] OnFocusWindowChanged to window type: {s}\r\n[x] Loaded Config for App ID 413080\r\n");
        let (desk, ui) = (of("k_nGameIDControllerConfigs_Desktop, AppID 413080"), of("k_nGameIDControllerConfigs_ClientUI, AppID 769"));
        assert!(steam_goes(&format!("{desk}{ui}")));
        assert!(!steam_goes(&format!("{ui}{desk}")));
        assert!(!steam_goes("nothing of it"));
    }

    #[test]
    fn steam_hides_our_pad() {
        assert!(hidden_by_steam(b"A=1\0SDL_GAMECONTROLLER_IGNORE_DEVICES=0x28de/0x11e0,0x045E/0x028E,0x1/0x2\0B=2"));
        assert!(!hidden_by_steam(b"SDL_GAMECONTROLLER_IGNORE_DEVICES=0x0b05/0x1b4c\0"));
        assert!(!hidden_by_steam(b"A=1"));
    }
}
