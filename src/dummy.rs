//! A pad, and a keyboard with a mouse, drawn to choose a button on: where
//! each of them is, what they look like, and which is next that way.

use crate::chord::Btn;
use crate::settings::Spot;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};

/// Whose pads it is like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    Xbox,
    Ps,
    /// Steam Controller of 2026.
    Steam,
}

impl Style {
    pub const ALL: [(Style, &str, &str); 3] = [(Style::Xbox, "xbox", "Xbox"), (Style::Ps, "ps", "PlayStation"), (Style::Steam, "steam", "Steam Controller")];

    pub fn named(id: &str) -> Style {
        Style::ALL.iter().find(|s| s.1 == id).map_or(Style::Xbox, |s| s.0)
    }

    pub fn id(self) -> &'static str {
        Style::ALL.iter().find(|s| s.0 == self).map_or("", |s| s.1)
    }

    /// Its main button: where it is in the picture, how big (from the middle).
    pub fn guide(self) -> (Pos2, f32) {
        (plan(self).guide, 11.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    Pad(Style),
    Keys,
    /// A trackpad in so many columns and rows.
    Grid(usize, usize),
}

impl Look {
    /// What it is drawn on, in its own units.
    pub fn size(self) -> Vec2 {
        match self {
            Look::Pad(_) => vec2(800.0, 300.0),
            Look::Keys => vec2(768.0, 194.0),
            Look::Grid(..) => vec2(480.0, 300.0),
        }
    }
}

/// A place in the picture: the rounding is half of the side for a circle.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub id: &'static str,
    pub cap: &'static str,
    pub at: Rect,
    pub round: f32,
    /// How much narrower its top is: at the right, below nought at the left.
    slant: f32,
    /// Where the words of what it does now go, how wide they may be.
    tag: (Pos2, Align2, f32),
}

/// What it is painted with.
pub struct Paint {
    pub fg: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub focus: Color32,
}

fn bx(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}

// ------------------------------------------------------------------ the pad

/// The middle of the front; of the other two views.
const FRONT: f32 = 240.0;
const ASIDE: f32 = 650.0;

/// Where things are on the front, from its middle (the left ones).
struct Plan {
    stick_l: Pos2,
    stick_r: Pos2,
    stick: f32,
    cross: Pos2,
    face: Pos2,
    /// Of "view" (the right one is its mirror).
    small: Pos2,
    guide: Pos2,
    /// The outline's right half, from the middle: the upper edge to the
    /// furthest right, and the lower one back.
    top: &'static [(f32, f32)],
    low: &'static [(f32, f32)],
}

#[rustfmt::skip]
fn plan(s: Style) -> Plan {
    let at = |x: f32, y: f32| pos2(FRONT + x, y);
    match s {
        Style::Xbox => Plan {
            stick_l: at(-116.0, 112.0), stick_r: at(56.0, 178.0), stick: 29.0, cross: at(-56.0, 178.0), face: at(116.0, 112.0), small: at(-27.0, 94.0), guide: at(0.0, 70.0),
            top: &[(0.0, 54.0), (48.0, 53.0), (86.0, 46.0), (122.0, 48.0), (151.0, 66.0), (171.0, 102.0), (190.0, 158.0), (204.0, 214.0), (209.0, 250.0)],
            low: &[(209.0, 250.0), (205.0, 272.0), (189.0, 288.0), (169.0, 285.0), (149.0, 262.0), (127.0, 238.0), (96.0, 227.0), (50.0, 226.0), (0.0, 226.0)],
        },
        Style::Ps => Plan {
            stick_l: at(-62.0, 168.0), stick_r: at(62.0, 168.0), stick: 29.0, cross: at(-128.0, 106.0), face: at(128.0, 106.0), small: at(-80.0, 64.0), guide: at(0.0, 176.0),
            top: &[(0.0, 50.0), (70.0, 50.0), (108.0, 47.0), (142.0, 53.0), (164.0, 78.0), (181.0, 124.0), (197.0, 186.0), (207.0, 238.0), (208.0, 256.0)],
            low: &[(208.0, 256.0), (204.0, 276.0), (190.0, 290.0), (172.0, 284.0), (156.0, 254.0), (138.0, 228.0), (110.0, 216.0), (60.0, 215.0), (0.0, 215.0)],
        },
        Style::Steam => Plan {
            stick_l: at(-60.0, 130.0), stick_r: at(60.0, 130.0), stick: 28.0, cross: at(-130.0, 98.0), face: at(130.0, 98.0), small: at(-74.0, 64.0), guide: at(0.0, 98.0),
            top: &[(0.0, 44.0), (70.0, 45.0), (124.0, 50.0), (156.0, 66.0), (174.0, 100.0), (190.0, 158.0), (204.0, 216.0), (210.0, 252.0)],
            low: &[(210.0, 252.0), (205.0, 276.0), (188.0, 292.0), (167.0, 288.0), (149.0, 266.0), (128.0, 250.0), (96.0, 246.0), (50.0, 246.0), (0.0, 246.0)],
        },
    }
}

/// From the front, from above, and the paddles as the hands feel them: the
/// left one at the left.
#[rustfmt::skip]
fn pad(s: Style) -> Vec<Place> {
    use egui::Align2 as A;
    let p = plan(s);
    let (c, f, d) = (p.cross, p.face, if s == Style::Xbox { 26.0 } else { 27.0 });
    let (sl, sr) = (p.stick_l, p.stick_r);
    let vm = [p.small, pos2(2.0 * FRONT - p.small.x, p.small.y)];
    let round = |id, cap, c: Pos2, r: f32, tag| Place { id, cap, at: Rect::from_center_size(c, Vec2::splat(r * 2.0)), round: r, slant: 0.0, tag };
    let arm = |id, d: Vec2, tag| Place { id, cap: "", at: Rect::from_center_size(c + d * 23.0, vec2(22.0, 22.0)), round: 5.0, slant: 0.0, tag };
    let flat = |id, cap, x: f32, y: f32, slant: f32| {
        let at = bx(x, y, 112.0, 34.0);
        Place { id, cap, at, round: 11.0, slant, tag: (at.center_bottom() - vec2(slant * 0.25, 9.5), A::CENTER_CENTER, at.width() - 12.0 - slant.abs()) }
    };
    let small = |id, at: Pos2, tag| {
        let size = match s { Style::Xbox => vec2(20.0, 20.0), Style::Ps => vec2(13.0, 21.0), Style::Steam => vec2(26.0, 14.0) };
        Place { id, cap: "", at: Rect::from_center_size(at, size), round: size.min_elem() / 2.0, slant: 0.0, tag }
    };
    // Room for the words differs with what is around.
    let mid = |p: Pos2, w: f32| (p, A::CENTER_CENTER, w);
    let (stick_l, stick_r, right, face_x, view, menu) = match s {
        Style::Xbox => (mid(sl - vec2(0.0, 40.0), 76.0), mid(sr + vec2(0.0, 38.0), 80.0), (c + vec2(39.0, 0.0), A::LEFT_CENTER, 42.0), (f + vec2(-44.0, 2.0), A::RIGHT_CENTER, 52.0),
            (vm[0] - vec2(14.0, 0.0), A::RIGHT_CENTER, 42.0), (vm[1] + vec2(14.0, -3.0), A::LEFT_CENTER, 36.0)),
        Style::Ps => (mid(sl + vec2(0.0, 38.0), 72.0), mid(sr + vec2(0.0, 38.0), 72.0), (c + vec2(39.0, 0.0), A::LEFT_CENTER, 62.0), (f + vec2(-46.0, 0.0), A::RIGHT_CENTER, 62.0),
            (vm[0] + vec2(13.0, 1.0), A::LEFT_CENTER, 56.0), (vm[1] - vec2(13.0, -1.0), A::RIGHT_CENTER, 56.0)),
        Style::Steam => (mid(sl + vec2(0.0, 38.0), 72.0), mid(sr + vec2(0.0, 38.0), 72.0), (c + vec2(40.0, -10.0), A::LEFT_CENTER, 44.0), (f + vec2(-46.0, -10.0), A::RIGHT_CENTER, 44.0),
            (vm[0] + vec2(18.0, 0.0), A::LEFT_CENTER, 46.0), (vm[1] - vec2(18.0, 0.0), A::RIGHT_CENTER, 46.0)),
    };
    let caps = if s == Style::Xbox { ["LB", "RB", "LT", "RT", "L", "R"] } else { ["L1", "R1", "L2", "R2", if s == Style::Ps { "L" } else { "L4" }, if s == Style::Ps { "R" } else { "R4" }] };
    // With the words of what it does under it: it is not high.
    let paddle = |id, cap, side: f32| {
        let (y, size) = if id == "pl2" || id == "pr2" { (212.0, vec2(48.0, 18.0)) } else if s == Style::Steam { (174.0, vec2(48.0, 18.0)) } else { (184.0, vec2(48.0, 27.0)) };
        let c = pos2(ASIDE + side * 46.0, y);
        Place { id, cap, at: Rect::from_center_size(c, size), round: 8.0, slant: 0.0, tag: mid(c + vec2(0.0, size.y / 2.0 + 10.0), 72.0) }
    };
    let mut all = vec![
        round("a", "A", f + vec2(0.0, d), 14.0, mid(f + vec2(0.0, d + 24.0), 54.0)),
        round("b", "B", f + vec2(d, 0.0), 14.0, (f + vec2(d + 20.0, 0.0), A::LEFT_CENTER, 62.0)),
        round("x", "X", f + vec2(-d, 0.0), 14.0, face_x),
        round("y", "Y", f + vec2(0.0, -d), 14.0, mid(f + vec2(0.0, -d - 23.0), 80.0)),
        flat("lb", caps[0], 507.0, 56.0, 0.0),
        flat("rb", caps[1], 681.0, 56.0, 0.0),
        flat("lt", caps[2], 507.0, 14.0, 24.0),
        flat("rt", caps[3], 681.0, 14.0, -24.0),
        round("l3", "L3", sl, p.stick, stick_l),
        round("r3", "R3", sr, p.stick, stick_r),
        arm("up", vec2(0.0, -1.0), mid(c + vec2(0.0, -43.0), 62.0)),
        arm("down", vec2(0.0, 1.0), mid(c + vec2(if s == Style::Xbox { 0.0 } else { -6.0 }, 43.0), 64.0)),
        arm("left", vec2(-1.0, 0.0), (c + vec2(-39.0, 0.0), A::RIGHT_CENTER, 66.0)),
        arm("right", vec2(1.0, 0.0), right),
        small("view", vm[0], view),
        small("menu", vm[1], menu),
        paddle("pl", caps[4], -1.0),
        paddle("pr", caps[5], 1.0),
    ];
    // The trackpads; the touchpad is one, its halves are two fingers'.
    let track = |id, side: f32| match s {
        Style::Ps => Place { id, cap: "", at: Rect::from_center_size(pos2(FRONT + side * 34.0, 86.0), vec2(66.0, 70.0)), round: 13.0, slant: 0.0, tag: mid(pos2(FRONT + side * 34.0, 85.0), 60.0) },
        _ => Place { id, cap: "", at: Rect::from_center_size(pos2(FRONT + side * 82.0, 202.0), Vec2::splat(62.0)), round: 12.0, slant: 0.0, tag: mid(pos2(FRONT + side * 82.0, 202.0), 58.0) },
    };
    if s != Style::Xbox {
        all.extend([track("padl", -1.0), track("padr", 1.0)]);
    }
    if s == Style::Steam {
        all.extend([paddle("pl2", "L5", -1.0), paddle("pr2", "R5", 1.0)]);
    }
    all
}

/// A smooth line through these, left to right or back.
fn smooth(p: &[(f32, f32)]) -> Vec<Pos2> {
    let at = |i: isize| p[i.clamp(0, p.len() as isize - 1) as usize];
    let mut out = vec![pos2(p[0].0, p[0].1)];
    for i in 0..p.len() as isize - 1 {
        let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        for n in 1..=8 {
            let t = n as f32 / 8.0;
            let f = |a: f32, b: f32, c: f32, d: f32| 0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t);
            // Never past its own ends: the body is filled column by column.
            let was = out[out.len() - 1].x;
            let x = f(a.0, b.0, c.0, d.0).clamp(was.min(c.0), was.max(c.0));
            out.push(pos2(x, f(a.1, b.1, c.1, d.1)));
        }
    }
    out
}

/// The height of a line going right, at this x.
fn height(l: &[Pos2], x: f32) -> f32 {
    let i = l.partition_point(|p| p.x < x).clamp(1, l.len() - 1);
    let (a, b) = (l[i - 1], l[i]);
    if b.x - a.x < 1e-3 { b.y } else { a.y + (b.y - a.y) * ((x - a.x) / (b.x - a.x)).clamp(0.0, 1.0) }
}

// ------------------------------------------------- the keyboard and the mouse

const U: f32 = 30.0;
const DEAD: &str = "";

/// Rows of the keyboard: id, cap, width in keys; no id: only drawn, no cap
/// either: a gap.
#[rustfmt::skip]
const ROWS: [&[(&str, &str, f32)]; 6] = [
    &[("KEY_ESC", "Esc", 1.0), (DEAD, "", 1.0), ("KEY_F1", "F1", 1.0), ("KEY_F2", "F2", 1.0), ("KEY_F3", "F3", 1.0), ("KEY_F4", "F4", 1.0), (DEAD, "", 0.5),
      ("KEY_F5", "F5", 1.0), ("KEY_F6", "F6", 1.0), ("KEY_F7", "F7", 1.0), ("KEY_F8", "F8", 1.0), (DEAD, "", 0.5), ("KEY_F9", "F9", 1.0), ("KEY_F10", "F10", 1.0), ("KEY_F11", "F11", 1.0), ("KEY_F12", "F12", 1.0)],
    &[("KEY_GRAVE", "`", 1.0), ("KEY_1", "1", 1.0), ("KEY_2", "2", 1.0), ("KEY_3", "3", 1.0), ("KEY_4", "4", 1.0), ("KEY_5", "5", 1.0), ("KEY_6", "6", 1.0), ("KEY_7", "7", 1.0),
      ("KEY_8", "8", 1.0), ("KEY_9", "9", 1.0), ("KEY_0", "0", 1.0), ("KEY_MINUS", "-", 1.0), ("KEY_EQUAL", "=", 1.0), ("KEY_BACKSPACE", "Back", 2.0),
      (DEAD, "", 0.2), ("KEY_INSERT", "Ins", 1.0), ("KEY_HOME", "Home", 1.0), ("KEY_PAGEUP", "PgUp", 1.0)],
    &[("KEY_TAB", "Tab", 1.5), ("KEY_Q", "Q", 1.0), ("KEY_W", "W", 1.0), ("KEY_E", "E", 1.0), ("KEY_R", "R", 1.0), ("KEY_T", "T", 1.0), ("KEY_Y", "Y", 1.0), ("KEY_U", "U", 1.0),
      ("KEY_I", "I", 1.0), ("KEY_O", "O", 1.0), ("KEY_P", "P", 1.0), ("KEY_LEFTBRACE", "[", 1.0), ("KEY_RIGHTBRACE", "]", 1.0), ("KEY_BACKSLASH", "\\", 1.5),
      (DEAD, "", 0.2), ("KEY_DELETE", "Del", 1.0), ("KEY_END", "End", 1.0), ("KEY_PAGEDOWN", "PgDn", 1.0),
      (DEAD, "", 0.2), ("KEY_KP7", "7", 1.0), ("KEY_KP8", "8", 1.0), ("KEY_KP9", "9", 1.0)],
    &[("KEY_CAPSLOCK", "Caps", 1.75), ("KEY_A", "A", 1.0), ("KEY_S", "S", 1.0), ("KEY_D", "D", 1.0), ("KEY_F", "F", 1.0), ("KEY_G", "G", 1.0), ("KEY_H", "H", 1.0), ("KEY_J", "J", 1.0),
      ("KEY_K", "K", 1.0), ("KEY_L", "L", 1.0), ("KEY_SEMICOLON", ";", 1.0), ("KEY_APOSTROPHE", "'", 1.0), ("KEY_ENTER", "Enter", 2.25),
      (DEAD, "", 3.4), ("KEY_KP4", "4", 1.0), ("KEY_KP5", "5", 1.0), ("KEY_KP6", "6", 1.0)],
    &[("KEY_LEFTSHIFT", "Shift", 2.25), ("KEY_Z", "Z", 1.0), ("KEY_X", "X", 1.0), ("KEY_C", "C", 1.0), ("KEY_V", "V", 1.0), ("KEY_B", "B", 1.0), ("KEY_N", "N", 1.0), ("KEY_M", "M", 1.0),
      ("KEY_COMMA", ",", 1.0), ("KEY_DOT", ".", 1.0), ("KEY_SLASH", "/", 1.0), (DEAD, "Shift", 2.75),
      (DEAD, "", 1.2), ("KEY_UP", "\u{2191}", 1.0), (DEAD, "", 1.2), ("KEY_KP1", "1", 1.0), ("KEY_KP2", "2", 1.0), ("KEY_KP3", "3", 1.0)],
    &[("KEY_LEFTCTRL", "Ctrl", 1.5), (DEAD, "Win", 1.25), ("KEY_LEFTALT", "Alt", 1.25), ("KEY_SPACE", "Space", 6.0), (DEAD, "Alt", 1.25), (DEAD, "Win", 1.25), (DEAD, "Menu", 1.0), (DEAD, "Ctrl", 1.5),
      (DEAD, "", 0.2), ("KEY_LEFT", "\u{2190}", 1.0), ("KEY_DOWN", "\u{2193}", 1.0), ("KEY_RIGHT", "\u{2192}", 1.0), (DEAD, "", 0.2), ("KEY_KP0", "0", 2.0), (DEAD, ".", 1.0)],
];

const MOUSE: Rect = Rect { min: pos2(666.0, 30.0), max: pos2(762.0, 188.0) };

fn keys() -> Vec<Place> {
    let key = |id, cap, at: Rect| Place { id, cap, at, round: 5.0, slant: 0.0, tag: (at.center(), Align2::CENTER_CENTER, at.width()) };
    let mut out = Vec::new();
    for (n, row) in ROWS.iter().enumerate() {
        let (mut x, y) = (0.0, if n == 0 { 0.0 } else { n as f32 * U + 8.0 });
        for (id, cap, w) in *row {
            if !cap.is_empty() {
                out.push(key(*id, *cap, bx(x * U, y, w * U, U).shrink(1.5)));
            }
            x += w;
        }
    }
    let m = MOUSE;
    let half = m.width() / 2.0;
    out.extend([
        key("left", "ЛКМ", bx(m.left() + 4.0, m.top() + 4.0, half - 15.0, 60.0)),
        key("middle", "", bx(m.center().x - 8.0, m.top() + 14.0, 16.0, 40.0)),
        key("right", "ПКМ", bx(m.center().x + 11.0, m.top() + 4.0, half - 15.0, 60.0)),
        key("forward", "Вперёд", bx(m.left() + 4.0, m.top() + 74.0, 48.0, 22.0)),
        key("back", "Назад", bx(m.left() + 4.0, m.top() + 100.0, 48.0, 22.0)),
    ]);
    out
}

/// The left Super key: it cannot be chosen, only told of.
pub fn super_key() -> Rect {
    bx(1.5 * U, 5.0 * U + 8.0, 1.25 * U, U).shrink(1.5)
}

/// The trackpad, and the names of its cells, line by line.
const PAD: Rect = Rect { min: pos2(20.0, 10.0), max: pos2(460.0, 290.0) };
const CELLS: [&str; 12] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11"];

fn grid(cols: usize, rows: usize) -> Vec<Place> {
    let size = PAD.size() / vec2(cols as f32, rows as f32);
    let one = |(n, id): (usize, &&'static str)| {
        let at = Rect::from_min_size(PAD.min + size * vec2((n % cols) as f32, (n / cols) as f32), size).shrink(3.0);
        Place { id, cap: "", at, round: 10.0, slant: 0.0, tag: (at.center(), Align2::CENTER_CENTER, at.width() - 10.0) }
    };
    CELLS.iter().take(cols * rows).enumerate().map(one).collect()
}

pub fn places(look: Look) -> Vec<Place> {
    match look {
        Look::Pad(s) => pad(s),
        Look::Keys => keys(),
        Look::Grid(cols, rows) => grid(cols, rows),
    }
}

/// "pad:a", "key:ctrl+KEY_C", "mouse:left": the place's own id ("a").
pub fn bare(value: &str) -> &str {
    let v = value.split_once(':').map_or(value, |v| v.1);
    v.rsplit_once('+').map_or(v, |v| v.1)
}

// ----------------------------------------------------------------- next to it

/// The nearest that way; straight ahead comes before aside.
pub fn toward(all: &[(String, Rect)], from: &str, way: Btn) -> Option<String> {
    let a = all.iter().find(|s| s.0 == from)?.1;
    let (ahead, side) = match way {
        Btn::Left => (vec2(-1.0, 0.0), vec2(0.0, 1.0)),
        Btn::Right => (vec2(1.0, 0.0), vec2(0.0, 1.0)),
        Btn::Up => (vec2(0.0, -1.0), vec2(1.0, 0.0)),
        _ => (vec2(0.0, 1.0), vec2(1.0, 0.0)),
    };
    let half = |r: Rect, d: Vec2| (r.size() * d).length() / 2.0;
    let cost = |b: Rect| {
        let d = b.center() - a.center();
        let on = d.dot(ahead);
        // Beside it, not that way.
        if on <= half(a, ahead).min(half(b, ahead)) * 0.6 {
            return None;
        }
        let off = d.dot(side).abs();
        // Less than their whole sides: those of a diamond are not in line.
        let gap = (off - (half(a, side) + half(b, side)) * 0.6).max(0.0);
        // Further aside than ahead: another way's.
        (gap <= on * 2.0).then_some(on + gap * 3.5 + off * 0.2)
    };
    let next = all.iter().filter(|s| s.0 != from).filter_map(|s| Some((cost(s.1)?, &s.0)));
    next.min_by(|x, y| x.0.total_cmp(&y.0)).map(|s| s.1.clone())
}

// ---------------------------------------------------------------- the drawing

const BODY: Color32 = Color32::from_rgb(43, 48, 62);
const EDGE: Color32 = Color32::from_rgb(86, 94, 116);
const KEY: Color32 = Color32::from_rgb(60, 67, 86);
const GONE: Color32 = Color32::from_rgb(48, 53, 68);

/// The picture from `o`, so many times bigger. `spots`: what can be chosen
/// and what it does; `value`: the one chosen already, `with`: held together
/// with it; `near`: the one the list below is at.
pub struct Picture<'a> {
    pub look: Look,
    pub o: Pos2,
    pub k: f32,
    pub spots: &'a [Spot],
    pub value: &'a str,
    pub with: &'a [String],
    pub near: Option<&'a str>,
}

impl Picture<'_> {
    fn pos(&self, p: Pos2) -> Pos2 {
        self.o + p.to_vec2() * self.k
    }

    fn rect(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.pos(r.min), self.pos(r.max))
    }

    /// Where those that can be chosen are: the spot, its rect, its rounding.
    /// and its outline so far from it, if it is not a plain rect.
    pub fn spots(&self) -> Vec<(usize, Rect, f32, Option<Vec<Pos2>>)> {
        let places = places(self.look);
        let at = |s: &Spot| places.iter().find(|p| p.id == bare(&s.id)).map(|p| (self.rect(p.at), p.round * self.k, self.outline(p, 3.0)));
        self.spots.iter().enumerate().filter_map(|(i, s)| at(s).map(|(r, round, line)| (i, r, round, line))).collect()
    }

    /// With a slant.
    fn slanted(&self, place: &Place, out: f32) -> Vec<Pos2> {
        let (r, cut) = (self.rect(place.at).expand(out), place.slant * self.k);
        let round = place.round * self.k + out;
        let top = (r.left() + (-cut).max(0.0), r.right() - cut.max(0.0));
        let c = [pos2(top.0, r.top()), pos2(top.1, r.top()), r.right_bottom(), r.left_bottom()];
        let mut line = Vec::new();
        for i in 0..4 {
            let (a, m, b) = (c[(i + 3) % 4], c[i], c[(i + 1) % 4]);
            let (from, to) = (m + (a - m).normalized() * round, m + (b - m).normalized() * round);
            for n in 0..=8 {
                let t = n as f32 / 8.0;
                line.push((from + (m - from) * t).lerp(m + (to - m) * t, t));
            }
        }
        line
    }

    /// Words no wider than this, in a size that shrinks a little for it.
    fn words(&self, p: &Painter, at: Pos2, align: Align2, text: &str, size: f32, c: Color32, width: f32) -> Rect {
        let mut size = size * self.k;
        let lay = |size: f32| p.layout_no_wrap(text.to_owned(), FontId::proportional(size), c);
        let mut g = lay(size);
        if g.size().x > width * self.k {
            size = (size * width * self.k / g.size().x).max(size * 0.72);
            g = lay(size);
        }
        if g.size().x > width * self.k {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), c);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width * self.k);
            g = p.layout_job(job);
        }
        let r = align.anchor_size(at, g.size());
        p.galley(r.min, g, c);
        r
    }

    pub fn draw(&self, p: &Painter, c: &Paint) {
        match self.look {
            Look::Pad(s) => self.pad_body(p, c, s),
            Look::Keys => self.mouse_body(p),
            Look::Grid(..) => {
                p.rect(self.rect(PAD.expand(8.0)), 22.0 * self.k, BODY, Stroke::new(1.5 * self.k, EDGE), StrokeKind::Inside);
            }
        }
        for place in places(self.look) {
            let spot = self.spots.iter().find(|s| bare(&s.id) == place.id && !place.id.is_empty());
            let r = self.rect(place.at);
            let round = place.round * self.k;
            let on = spot.is_some() && !self.value.is_empty() && bare(self.value) == place.id;
            let with = self.with.iter().any(|w| w == place.id);
            let now = spot.map_or("", |s| s.now.as_str());
            let (fill, fg) = match () {
                _ if on => (c.accent, Color32::WHITE),
                _ if with || !now.is_empty() => (c.accent.gamma_multiply(0.5), Color32::WHITE),
                _ if spot.is_some() => (KEY, c.fg),
                _ => (GONE, c.dim.gamma_multiply(0.45)),
            };
            let edge = Stroke::new(1.0, Color32::from_white_alpha(if spot.is_some() { 46 } else { 16 }));
            // What is under it does not show through.
            for fill in [GONE, fill] {
                if let Some(line) = self.outline(&place, 0.0) {
                    p.add(Shape::convex_polygon(line, fill, edge));
                } else if round * 2.0 > r.width() - 0.5 && (r.width() - r.height()).abs() < 0.5 {
                    p.circle(r.center(), round, fill, edge);
                } else {
                    p.rect(r, round, fill, edge, StrokeKind::Inside);
                }
            }
            if matches!(place.id, "l3" | "r3") {
                p.circle_stroke(r.center(), round * 0.7, Stroke::new(1.2, Color32::from_white_alpha(40)));
            }
            self.mark(p, &place, r, fg);
            if spot.is_some() && self.near == Some(place.id) {
                let pen = Stroke::new(1.6, c.focus.gamma_multiply(0.75));
                if let Some(line) = self.outline(&place, 3.3) {
                    p.add(Shape::closed_line(line, pen));
                } else {
                    p.rect_stroke(r.expand(2.5), round + 2.5, pen, StrokeKind::Outside);
                }
            }
        }
        // Over the rest, or a neighbour would cover them.
        if let Look::Pad(_) | Look::Grid(..) = self.look {
            for place in places(self.look) {
                if let Some(s) = self.spots.iter().find(|s| bare(&s.id) == place.id && !s.now.is_empty()) {
                    self.tag(p, &place, &s.now, c);
                }
            }
        }
    }

    /// What is written or drawn on it.
    fn mark(&self, p: &Painter, place: &Place, r: Rect, fg: Color32) {
        let (m, k) = (r.center(), self.k);
        let st = Stroke::new(1.5 * k, fg);
        let turn = |d: Vec2| {
            let (a, b) = (d * 4.0 * k, d.rot90() * 4.5 * k);
            p.add(Shape::convex_polygon(vec![m + a, m - a + b, m - a - b], fg, Stroke::NONE));
        };
        match (self.look, place.id) {
            (Look::Pad(_), "up") => turn(vec2(0.0, -1.0)),
            (Look::Pad(_), "down") => turn(vec2(0.0, 1.0)),
            (Look::Pad(_), "left") => turn(vec2(-1.0, 0.0)),
            (Look::Pad(_), "right") => turn(vec2(1.0, 0.0)),
            (Look::Pad(Style::Ps), "view" | "menu") => {
                for y in [-4.0, 0.0, 4.0] {
                    p.line_segment([m + vec2(-2.5, y) * k, m + vec2(2.5, y) * k], st);
                }
            }
            (Look::Pad(_), "view") => {
                for d in [-1.5, 1.5] {
                    p.rect_stroke(Rect::from_center_size(m + Vec2::splat(d * k), vec2(7.0, 6.0) * k), 1.0, Stroke::new(1.2 * k, fg), StrokeKind::Middle);
                }
            }
            (Look::Pad(_), "menu") => {
                for y in [-3.5, 0.0, 3.5] {
                    p.line_segment([m + vec2(-4.5, y) * k, m + vec2(4.5, y) * k], st);
                }
            }
            (Look::Pad(Style::Ps), "a") => {
                for x in [-5.5, 5.5] {
                    p.line_segment([m + vec2(x, -5.5) * k, m + vec2(-x, 5.5) * k], st);
                }
            }
            (Look::Pad(Style::Ps), "b") => {
                p.circle_stroke(m, 6.5 * k, st);
            }
            (Look::Pad(Style::Ps), "x") => {
                p.rect_stroke(Rect::from_center_size(m, Vec2::splat(11.5 * k)), 1.0, st, StrokeKind::Middle);
            }
            (Look::Pad(Style::Ps), "y") => {
                p.add(Shape::closed_line([(0.0, -7.5), (7.0, 4.5), (-7.0, 4.5)].map(|(x, y)| m + vec2(x, y) * k).to_vec(), st));
            }
            (Look::Keys, "middle") => {
                for y in [-9.0, -3.0, 3.0, 9.0] {
                    p.line_segment([m + vec2(-4.0, y) * k, m + vec2(4.0, y) * k], st);
                }
            }
            (Look::Pad(_), _) => {
                // Above its tag, if that is inside it too.
                let inside = place.at.contains(place.tag.0) && self.spots.iter().any(|s| bare(&s.id) == place.id && !s.now.is_empty());
                let wide = inside && place.at.height() < 30.0;
                if !wide {
                    let up = if inside { place.at.height() * 0.2 } else { 0.0 };
                    self.words(p, m - vec2(place.slant * 0.25, up) * k, Align2::CENTER_CENTER, place.cap, 13.0, fg, place.at.width());
                }
            }
            (Look::Grid(..), _) => {
                if self.spots.iter().any(|s| s.id == place.id && s.now.is_empty()) {
                    self.words(p, m, Align2::CENTER_CENTER, "+", 18.0, fg.gamma_multiply(0.5), place.at.width());
                }
            }
            (Look::Keys, _) => {
                let size = if place.cap.chars().count() > 1 { 10.5 } else { 13.0 };
                self.words(p, m, Align2::CENTER_CENTER, place.cap, size, fg, place.at.width() - 4.0);
            }
        }
    }

    /// What it does now, beside it.
    fn tag(&self, p: &Painter, place: &Place, now: &str, c: &Paint) {
        let (at, align, width) = place.tag;
        let inside = place.at.contains(at);
        if inside {
            // "RB → Shift" in one line where there is no room for two.
            let one = place.at.height() < 30.0;
            let text = if one { format!("{}  {now}", place.cap) } else { now.to_owned() };
            let at = if one { place.at.center() } else { at };
            let size = if let Look::Grid(..) = self.look { 16.0 } else { 11.0 };
            self.words(p, self.pos(at), align, &text, size, Color32::WHITE, width);
            return;
        }
        let i = p.add(Shape::Noop);
        let r = self.words(p, self.pos(at), align, now, 11.0, Color32::WHITE, width);
        let (r, round) = (r.expand2(vec2(5.0, 1.5) * self.k), 5.0 * self.k);
        p.set(i, Shape::Vec(vec![Shape::rect_filled(r, round, GONE), Shape::rect_filled(r, round, c.accent.gamma_multiply(0.5))]));
    }

    /// What is between two lines (both to the right), edge and all; `at`
    /// puts it in the picture.
    fn between(&self, p: &Painter, top: &[Pos2], low: &[Pos2], at: impl Fn(Pos2) -> Pos2, fill: Color32) {
        let mut xs: Vec<f32> = top.iter().chain(low).map(|p| p.x).collect();
        xs.sort_by(f32::total_cmp);
        xs.dedup_by(|a, b| *a - *b < 0.05);
        let mut mesh = egui::Mesh::default();
        for (i, x) in xs.iter().enumerate() {
            for l in [top, low] {
                mesh.colored_vertex(self.pos(at(pos2(*x, height(l, *x)))), fill);
            }
            if i > 0 {
                let n = i as u32 * 2;
                mesh.add_triangle(n - 2, n - 1, n);
                mesh.add_triangle(n - 1, n + 1, n);
            }
        }
        p.add(Shape::mesh(mesh));
        let line = top.iter().chain(low.iter().rev()).map(|q| self.pos(at(*q))).collect();
        p.add(Shape::closed_line(line, Stroke::new(1.5 * self.k, EDGE)));
    }

    fn pad_body(&self, p: &Painter, c: &Paint, s: Style) {
        let k = self.k;
        let plan = plan(s);
        // Both halves of a line, going right.
        let whole = |half: &[(f32, f32)]| {
            let mut half = smooth(half);
            if half[0].x > half[half.len() - 1].x {
                half.reverse();
            }
            let left = half.iter().skip(1).rev().map(|p| pos2(-p.x, p.y));
            left.chain(half.iter().copied()).collect::<Vec<Pos2>>()
        };
        let (top, low) = (whole(plan.top), whole(plan.low));
        let front = |q: Pos2| pos2(FRONT + q.x, q.y);
        // The bumpers' edges behind the front.
        let hump = smooth(&[(82.0, 60.0), (88.0, 42.0), (110.0, 36.0), (136.0, 41.0), (154.0, 56.0), (164.0, 84.0)]);
        let base = [pos2(82.0, 84.0), pos2(164.0, 84.0)];
        self.between(p, &hump, &base, front, GONE);
        let mirror = |l: &[Pos2]| l.iter().rev().map(|p| pos2(-p.x, p.y)).collect::<Vec<Pos2>>();
        self.between(p, &mirror(&hump), &mirror(&base), front, GONE);
        self.between(p, &top, &low, front, BODY);
        let dark = Color32::from_rgb(37, 41, 54);
        let thin = Stroke::new(k, EDGE.gamma_multiply(0.6));
        match s {
            Style::Xbox => {
                p.circle_filled(self.pos(plan.cross), 38.0 * k, dark);
            }
            Style::Ps => {
                // The touchpad, and the edges of the grips.
                let pad = self.rect(Rect::from_min_max(pos2(FRONT - 68.0, 50.0), pos2(FRONT + 68.0, 122.0)));
                p.rect(pad, 14.0 * k, dark, thin, StrokeKind::Inside);
            }
            Style::Steam => {
                for size in [vec2(26.0, 72.0), vec2(72.0, 26.0)] {
                    p.rect_filled(self.rect(Rect::from_center_size(plan.cross, size)), 6.0 * k, dark);
                }
                p.rect_filled(self.rect(Rect::from_center_size(pos2(FRONT, 208.0), vec2(28.0, 13.0))), 6.5 * k, GONE);
            }
        }
        for at in [plan.stick_l, plan.stick_r] {
            p.circle_filled(self.pos(at), (plan.stick + 4.0) * k, dark);
        }
        p.circle(self.pos(plan.guide), 11.0 * k, GONE, thin);
        // The edge with the bumpers on it, and the triggers behind it; its
        // sides are theirs.
        let lid = whole(&[(0.0, 40.0), (40.0, 38.0), (90.0, 34.0), (143.0, 34.0)]);
        let floor = whole(&[(143.0, 86.0), (140.0, 95.0), (131.0, 102.0), (116.0, 104.0), (40.0, 104.0), (0.0, 104.0)]);
        self.between(p, &lid, &floor, |q| pos2(ASIDE + q.x, q.y), BODY);
        // From behind: the same, smaller.
        self.between(p, &top, &low, |q| pos2(ASIDE + q.x * 0.5, 142.0 + (q.y - 44.0) * 0.5), BODY);
        for (y, t) in [(122.0, "бамперы и курки"), (286.0, "лепестки сзади")] {
            self.words(p, self.pos(pos2(ASIDE, y)), Align2::CENTER_CENTER, t, 11.0, c.dim.gamma_multiply(0.8), 200.0);
        }
    }

    /// Of one that is not a plain rect, so many points out of it.
    fn outline(&self, place: &Place, out: f32) -> Option<Vec<Pos2>> {
        if place.slant != 0.0 {
            return Some(self.slanted(place, out));
        }
        // A Steam Controller's trackpads lie at an angle.
        let turn = match (self.look, place.id) {
            (Look::Pad(Style::Steam), "padl") => 0.17,
            (Look::Pad(Style::Steam), "padr") => -0.17,
            _ => return None,
        };
        let rot = egui::emath::Rot2::from_angle(turn);
        let (c, round) = (self.pos(place.at.center()), place.round * self.k + out);
        let flat = place.at.width() / 2.0 * self.k + out - round;
        let corners = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
        let line = corners.into_iter().enumerate().flat_map(|(n, (x, y))| {
            (0..=6).map(move |i| {
                let a = (n as f32 + i as f32 / 6.0) * std::f32::consts::FRAC_PI_2;
                c + rot * (vec2(x, y) * flat + Vec2::angled(a) * round)
            })
        });
        Some(line.collect())
    }

    fn mouse_body(&self, p: &Painter) {
        for (by, col) in [(1.5, EDGE), (0.0, BODY)] {
            p.rect_filled(self.rect(MOUSE.expand(by)), 34.0 * self.k, col);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const LOOKS: [Look; 7] = [Look::Grid(2, 1), Look::Grid(2, 3), Look::Grid(4, 3), Look::Pad(Style::Xbox), Look::Pad(Style::Ps), Look::Pad(Style::Steam), Look::Keys];

    fn live(look: Look) -> Vec<(String, Rect)> {
        places(look).into_iter().filter(|p| !p.id.is_empty()).map(|p| (p.id.to_owned(), p.at)).collect()
    }

    #[test]
    fn every_place_can_be_walked_to() {
        for look in LOOKS {
            let all = live(look);
            for (start, _) in &all {
                let mut seen = BTreeSet::from([start.clone()]);
                let mut next = vec![start.clone()];
                while let Some(at) = next.pop() {
                    for way in [Btn::Left, Btn::Right, Btn::Up, Btn::Down] {
                        if let Some(to) = toward(&all, &at, way).filter(|t| seen.insert(t.clone())) {
                            next.push(to);
                        }
                    }
                }
                let lost: Vec<&String> = all.iter().map(|s| &s.0).filter(|s| !seen.contains(*s)).collect();
                assert!(lost.is_empty(), "from {start}: {lost:?}");
            }
        }
    }

    #[test]
    fn the_next_one_is_the_one_seen_there() {
        let (pad, keys) = (live(Look::Pad(Style::Xbox)), live(Look::Keys));
        let to = |all: &[(String, Rect)], from: &str, way| toward(all, from, way).unwrap_or_default();
        for (from, way, want) in [("y", Btn::Down, "a"), ("x", Btn::Right, "b"), ("a", Btn::Up, "y"), ("up", Btn::Down, "down"), ("left", Btn::Right, "right"),
            ("lt", Btn::Down, "lb"), ("lb", Btn::Right, "rb"), ("pl", Btn::Right, "pr"), ("l3", Btn::Left, ""), ("a", Btn::Right, "b")] {
            assert_eq!(to(&pad, from, way), want, "{from} {way:?}");
        }
        for (from, way, want) in [("KEY_W", Btn::Down, "KEY_S"), ("KEY_A", Btn::Right, "KEY_S"), ("KEY_D", Btn::Up, "KEY_E"), ("KEY_V", Btn::Down, "KEY_SPACE"),
            ("KEY_ESC", Btn::Right, "KEY_F1"), ("KEY_KP6", Btn::Right, "forward"), ("left", Btn::Right, "middle"), ("KEY_1", Btn::Left, "KEY_GRAVE")] {
            assert_eq!(to(&keys, from, way), want, "{from} {way:?}");
        }
    }

    #[test]
    fn nothing_lies_on_another() {
        for look in LOOKS {
            let all = places(look);
            let whole = Rect::from_min_size(Pos2::ZERO, look.size());
            for (i, a) in all.iter().enumerate() {
                assert!(whole.contains_rect(a.at), "{} out", a.id);
                for b in &all[i + 1..] {
                    // Circles may have corners in common.
                    let ring = a.round * 2.0 >= a.at.width() && b.round * 2.0 >= b.at.width();
                    let apart = if ring { a.at.center().distance(b.at.center()) > a.round + b.round } else { !a.at.shrink(0.1).intersects(b.at) };
                    assert!(apart, "{} on {}", a.id, b.id);
                }
            }
        }
    }

    #[test]
    fn the_front_is_on_the_body() {
        for (s, id, _) in Style::ALL {
            let pl = plan(s);
            let (top, mut low) = (smooth(pl.top), smooth(pl.low));
            low.reverse();
            assert!(top.windows(2).chain(low.windows(2)).all(|w| w[0].x <= w[1].x), "{id} turns back");
            for p in pad(s).iter().filter(|p| p.at.right() < 500.0) {
                let r = p.at;
                for c in [r.left_center(), r.right_center(), r.center_top(), r.center_bottom()] {
                    let x = (c.x - FRONT).abs();
                    assert!(x < 200.0 && c.y > height(&top, x) && c.y < height(&low, x), "{id}: {} {c:?}", p.id);
                }
            }
        }
    }

    #[test]
    fn a_value_names_its_place() {
        assert_eq!((bare("pad:a"), bare("key:ctrl+shift+KEY_F5"), bare("mouse:left"), bare("lt"), bare("none")), ("a", "KEY_F5", "left", "lt", "none"));
    }
}
