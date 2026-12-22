//! A trackpad that is something of the game's: a stick, keys to walk with, a
//! menu in a ring or a grid of buttons. The mouse, the wheel and the finger
//! are `finger`'s; here is only what their press does, if it was changed.

use super::*;
use crate::steampad::Feel;

#[derive(Debug, Clone, PartialEq)]
enum Does {
    /// The left one (0) or the right.
    Stick(usize),
    Cross,
    Keys([KeyCode; 4]),
    Ring(Ring),
    /// Columns, rows; line by line.
    Grid(usize, usize, Vec<Option<Target>>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Surface {
    /// None: what `finger` makes of it.
    does: Option<Does>,
    press: Option<Target>,
    sens: f32,
    dead: f32,
    /// The middle is where the thumb came down.
    float: bool,
    /// A cell needs no press, a line of the ring is taken by lifting.
    light: bool,
}

/// A thumb on it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct On {
    at: Option<(f32, f32)>,
    from: (f32, f32),
    /// As a stick's: of 1, before the dead zone.
    tilt: (f32, f32),
    lean: [i32; 2],
    /// The cell or the line under it, and the one held down.
    over: Option<usize>,
    held: Option<usize>,
    down: bool,
    /// Its way since the last click it felt.
    way: f32,
    /// It was there before the map changed: nobody's till it is lifted.
    stale: bool,
}

/// From the middle to a full tilt: the edges are hard to reach.
const REACH: f32 = 0.8;
/// The same where the middle is anywhere.
const NEAR: f32 = 0.6;
/// A cell is left only so far past its edge.
const GIVE: f32 = 0.08;
/// From the middle to the ring's lines.
const FAR: f32 = 0.35;

fn cell(x: f32, y: f32, cols: usize, rows: usize, was: Option<usize>) -> usize {
    let one = |v: f32, n: usize, was: Option<usize>| {
        let v = (v.clamp(-1.0, 1.0) + 1.0) / 2.0 * n as f32;
        let give = GIVE / 2.0 * n as f32;
        was.filter(|w| v > *w as f32 - give && v < *w as f32 + 1.0 + give).unwrap_or((v as usize).min(n - 1))
    };
    one(y, rows, was.map(|w| w / cols)) * cols + one(x, cols, was.map(|w| w % cols))
}

fn line(x: f32, y: f32, n: usize, was: Option<usize>) -> Option<usize> {
    let mag = x.hypot(y);
    if n == 0 || mag < FAR * if was.is_some() { 0.6 } else { 1.0 } {
        return None;
    }
    if was.is_none() {
        return Some(crate::radial::item_at(x, y, n));
    }
    // Another one only when it is well in it: a thumb trembles.
    let near = |a: f32| {
        let (s, c) = a.sin_cos();
        crate::radial::item_at(x * c - y * s, x * s + y * c, n)
    };
    let (a, b) = (near(-0.06), near(0.06));
    if a == b { Some(a) } else { was }
}

impl Surface {
    fn follow(&self, t: &mut On, x: f32, y: f32) {
        let far = if self.float { NEAR } else { REACH } / self.sens.max(0.05);
        let (mut dx, mut dy) = (x - t.from.0, y - t.from.1);
        let d = dx.hypot(dy);
        if d > far {
            (dx, dy) = (dx * far / d, dy * far / d);
            if self.float {
                // The middle comes along: the way back is short.
                t.from = (x - dx, y - dy);
            }
        }
        t.tilt = (dx / far, dy / far);
        t.lean = lean(t.tilt.0, t.tilt.1, t.lean, self.dead);
    }
}

/// Which of the eight ways, with some give in how far and in which.
pub(super) fn lean(x: f32, y: f32, was: [i32; 2], dead: f32) -> [i32; 2] {
    let mag = x.hypot(y);
    let dead = dead.max(0.05) * if was == [0, 0] { 1.0 } else { 0.8 };
    let way = |v: f32, was: i32| {
        let share = if was == v.signum() as i32 { 0.33 } else { 0.43 };
        if mag >= dead && v.abs() > mag * share { v.signum() as i32 } else { 0 }
    };
    [way(x, was[0]), way(y, was[1])]
}

impl Engine {
    /// The thumb on trackpad `i`, pressing so hard; `firm`: that is a press.
    /// True: nobody else is to hear of it.
    pub fn surface(&mut self, i: usize, at: Option<(f32, f32, f32)>, firm: f32) -> (bool, Vec<Act>) {
        let Some(s) = self.surfaces[i].take() else { return (false, Vec::new()) };
        let was = self.on[i];
        let mut t = was;
        match at {
            None => {
                if s.light
                    && let (Some(Does::Ring(ring)), Some(n)) = (&s.does, was.over)
                {
                    self.hot = Some((ring.items[n].1.clone(), Instant::now() + TAP));
                    self.chose = true;
                    self.feel.push((i, Feel::Press));
                }
                t = On::default();
            }
            Some(_) if was.stale => {}
            Some((x, y, press)) => {
                if was.at.is_none() {
                    t.from = if s.float { (x, y) } else { (0.0, 0.0) };
                }
                t.at = Some((x, y));
                t.down = press >= firm * if was.down { 0.6 } else { 1.0 };
                let (came, left) = (t.down && !was.down, was.down && !t.down);
                let mut clicks = s.press.is_some();
                match &s.does {
                    None => {}
                    Some(Does::Stick(_) | Does::Cross | Does::Keys(_)) => {
                        s.follow(&mut t, x, y);
                        let keys = !matches!(s.does, Some(Does::Stick(_)));
                        if keys && t.lean != was.lean && t.lean != [0, 0] {
                            self.feel.push((i, Feel::Step));
                        }
                        let from = was.at.unwrap_or((x, y));
                        t.way += (x - from.0).hypot(y - from.1);
                        if !keys && t.way >= self.notch {
                            t.way = 0.0;
                            self.feel.push((i, Feel::Move));
                        }
                    }
                    Some(does) => {
                        // Held, it stays the one it was: a thumb slips.
                        if was.held.is_none() || s.light || left {
                            t.over = match does {
                                Does::Grid(cols, rows, _) => Some(cell(x, y, *cols, *rows, was.over)),
                                Does::Ring(ring) => line(x, y, ring.items.len(), was.over),
                                _ => None,
                            };
                        }
                        if t.over.is_some() && t.over != was.over {
                            self.feel.push((i, Feel::Step));
                        }
                        if s.light {
                            t.held = t.over.filter(|_| matches!(does, Does::Grid(..)));
                        } else if came {
                            t.held = t.over;
                        } else if left {
                            t.held = None;
                        }
                        clicks = !s.light && t.over.is_some();
                    }
                }
                if clicks && came {
                    self.feel.push((i, Feel::Press));
                } else if clicks && left {
                    self.feel.push((i, Feel::Release));
                }
            }
        }
        self.on[i] = t;
        let takes = at.is_some() && (s.does.is_some() || t.stale);
        self.surfaces[i] = Some(s);
        (takes, self.show())
    }

    /// What the thumbs are to feel of it: a trackpad, and what.
    pub fn felt(&mut self) -> Vec<(usize, Feel)> {
        std::mem::take(&mut self.feel)
    }

    /// Nothing comes of the thumbs that are there.
    pub(super) fn off(&mut self) {
        self.on = self.on.map(|t| On { stale: t.at.is_some() || t.stale, ..On::default() });
        self.feel.clear();
    }

    /// The ring under a thumb: the trackpad and it.
    pub(super) fn menu(&self) -> Option<(&Ring, Option<usize>)> {
        let i = self.menu?;
        match &self.surfaces[i].as_ref()?.does {
            Some(Does::Ring(ring)) => Some((ring, self.on[i].over)),
            _ => None,
        }
    }

    /// Any that may open.
    pub fn rings(&self) -> bool {
        let rings = |s: &Surface| matches!(&s.does, Some(Does::Ring(r)) if !r.items.is_empty());
        !self.ring.items.is_empty() || self.surfaces.iter().flatten().any(rings)
    }

    /// Opens the ring of a touched trackpad and closes it: to be told before
    /// the buttons' ring, and after. There is one at a time.
    pub(super) fn turn_menu(&mut self) -> (Option<Act>, Option<Act>) {
        let open = |i: &usize| {
            self.pick.is_none() && self.on[*i].at.is_some() && matches!(&self.surfaces[*i], Some(Surface { does: Some(Does::Ring(r)), .. }) if !r.items.is_empty())
        };
        let now = self.menu.filter(open).or_else(|| (0..2).find(open));
        if now == self.menu {
            return (None, None);
        }
        let chose = std::mem::take(&mut self.chose);
        let shut = self.menu.map(|_| Act::Ring(false, chose));
        self.menu = now;
        (shut, now.map(|_| Act::Ring(true, false)))
    }

    pub(super) fn touching(&self, shown: &mut Shown) {
        for (s, t) in self.surfaces.iter().zip(&self.on) {
            let Some(s) = s.as_ref().filter(|_| t.at.is_some()) else { continue };
            match &s.does {
                None => {}
                Some(Does::Stick(to)) => {
                    let (x, y) = t.tilt;
                    let mag = x.hypot(y);
                    if mag > s.dead {
                        let k = (mag - s.dead) / (1.0 - s.dead) / mag * 32767.0;
                        for (a, v) in [x, y].into_iter().enumerate() {
                            let was = &mut shown.sticks[*to][a];
                            *was = (*was + (v * k) as i32).clamp(-32768, 32767);
                        }
                    }
                }
                Some(Does::Cross) => shown.walk(t.lean, None),
                Some(Does::Keys(keys)) => shown.walk(t.lean, Some(keys)),
                Some(Does::Ring(ring)) => {
                    if let Some(to) = t.held.and_then(|n| ring.items.get(n)) {
                        shown.hold(Btn::A, Some(&to.1), false);
                    }
                }
                Some(Does::Grid(_, _, cells)) => {
                    if let Some(to) = t.held.and_then(|n| cells.get(n)?.as_ref()) {
                        shown.hold(Btn::A, Some(to), false);
                    }
                }
            }
            if let Some(to) = s.press.as_ref().filter(|_| t.down) {
                shown.hold(Btn::A, Some(to), false);
            }
        }
    }
}

impl Shown {
    /// The d-pad, or these keys, that way.
    pub(super) fn walk(&mut self, [x, y]: [i32; 2], keys: Option<&[KeyCode; 4]>) {
        let Some([up, left, down, right]) = keys else {
            self.hat = [(self.hat[0] + x).clamp(-1, 1), (self.hat[1] + y).clamp(-1, 1)];
            return;
        };
        for (on, k) in [(y < 0, up), (x < 0, left), (y > 0, down), (x > 0, right)] {
            // Two sticks may be the same keys.
            if on && !self.keys.contains(k) {
                self.keys.push(*k);
            }
        }
    }
}

// ------------------------------------------------------------- as it is kept

/// A trackpad, as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Rub {
    /// See `USES`.
    pub(super) mode: String,
    pub(super) sens: Option<f64>,
    pub(super) turned: bool,
    dead: Option<f64>,
    float: bool,
    light: bool,
    /// What a press does; none: the usual.
    press: Option<String>,
    /// "3x2".
    grid: String,
    cells: Vec<Hot>,
    lines: Vec<Hot>,
}

type Named = (&'static str, Use, &'static str, &'static str, &'static str, &'static str);

/// Id, what `finger` makes of it, name, a few words of it.
pub(super) const USES: [Named; 11] = [
    ("finger", Use::Finger, "Finger", "Палец", "a press touches", "нажатие касается"),
    ("mouse", Use::Mouse, "Mouse", "Мышь", "the pointer, aiming", "курсор, прицел"),
    ("scroll", Use::Scroll, "Scroll", "Прокрутка", "the wheel", "колёсико"),
    ("stickl", Use::Finger, "Left stick", "Левый стик", "walking", "ходьба"),
    ("stickr", Use::Finger, "Right stick", "Правый стик", "the camera", "камера"),
    ("wasd", Use::Finger, "WASD", "WASD", "walking by keys", "ходьба клавишами"),
    ("arrows", Use::Finger, "Arrows", "Стрелки", "keys", "клавиши"),
    ("cross", Use::Finger, "D-pad", "Крестовина", "of the pad", "геймпада"),
    ("ring", Use::Finger, "Radial menu", "Меню по кругу", "on the screen", "на экране"),
    ("grid", Use::Finger, "Grid", "Сетка", "actions by cells", "свои действия"),
    ("none", Use::None, "Nothing", "Ничего", "turned off", "отключён"),
];

const GRIDS: [(&str, usize, usize); 7] = [("2x1", 2, 1), ("1x2", 1, 2), ("2x2", 2, 2), ("3x2", 3, 2), ("2x3", 2, 3), ("3x3", 3, 3), ("4x3", 4, 3)];

/// What a press does by itself.
fn usual(id: &str) -> Option<Target> {
    Some(match id {
        "mouse" => Target::Mouse(KeyCode::BTN_LEFT),
        "scroll" => Target::Mouse(KeyCode::BTN_MIDDLE),
        "stickl" => Target::Pad(Btn::L3),
        "stickr" => Target::Pad(Btn::R3),
        _ => return None,
    })
}

pub(super) fn usual_name(l: &Say, id: &str) -> String {
    usual(id).map_or_else(|| l.t("Nothing", "Ничего").to_owned(), |t| t.name(l))
}

fn walks(id: &str) -> bool {
    matches!(id, "wasd" | "arrows" | "cross")
}

fn tilts(id: &str) -> bool {
    matches!(id, "stickl" | "stickr")
}

impl Rub {
    pub(super) fn of(&self) -> &'static Named {
        USES.iter().find(|u| u.0 == self.mode).unwrap_or(&USES[0])
    }

    #[cfg(test)]
    pub(super) fn named(mode: &str) -> Rub {
        Rub { mode: mode.into(), ..Rub::default() }
    }

    pub(super) fn lines(&self) -> usize {
        self.lines.len()
    }

    /// Is it what it is anyway?
    pub(super) fn plain(&self) -> bool {
        self.of().0 == "finger"
    }

    fn sens(&self) -> f64 {
        self.sens.unwrap_or(100.0).clamp(10.0, 400.0)
    }

    fn dead(&self) -> f64 {
        self.dead.unwrap_or(if walks(self.of().0) { 30.0 } else { 10.0 }).clamp(0.0, 80.0)
    }

    fn size(&self) -> &'static (&'static str, usize, usize) {
        GRIDS.iter().find(|g| g.0 == self.grid).unwrap_or(&GRIDS[2])
    }

    /// Its own; nothing: the usual.
    fn own(&self) -> Option<Target> {
        self.press.as_deref().and_then(Target::parse)
    }

    fn presses(&self) -> bool {
        !matches!(self.of().0, "finger" | "none" | "ring" | "grid")
    }

    /// For `finger`.
    pub(super) fn pad(&self) -> Pad {
        Pad { mode: self.of().1, sens: self.sens() as f32 / 100.0, turned: self.turned, quiet: self.surface(0).is_some_and(|s| s.does.is_none()) }
    }

    pub(super) fn surface(&self, i: usize) -> Option<Surface> {
        let to = |h: &Hot| Target::parse(&h.to);
        let id = self.of().0;
        let does = match id {
            "stickl" => Some(Does::Stick(0)),
            "stickr" => Some(Does::Stick(1)),
            "wasd" => Some(Does::Keys(WASD)),
            "arrows" => Some(Does::Keys(ARROWS)),
            "cross" => Some(Does::Cross),
            "ring" => Some(Does::Ring(Circle { left: i == 1, items: self.lines.clone() }.rule())),
            "grid" => {
                let (_, cols, rows) = *self.size();
                Some(Does::Grid(cols, rows, (0..cols * rows).map(|n| self.cells.get(n).and_then(to)).collect()))
            }
            // Theirs, unless the press is another.
            "mouse" | "scroll" if self.press.is_some() => None,
            _ => return None,
        };
        let press = self.presses().then(|| self.own().or_else(|| usual(id))).flatten().filter(|t| *t != Target::Nothing);
        Some(Surface { does, press, sens: self.sens() as f32 / 100.0, dead: self.dead() as f32 / 100.0, float: self.float, light: self.light })
    }

    /// In a few words.
    pub(super) fn words(&self, l: &Say) -> String {
        let u = self.of();
        let name = l.t(u.2, u.3);
        let list = |all: &[Hot]| all.iter().filter(|h| Target::parse(&h.to).is_some()).map(|h| h.title(l)).collect::<Vec<_>>().join(", ");
        let more = match u.0 {
            "ring" => list(&self.lines),
            "grid" => {
                let (_, c, r) = *self.size();
                let all = list(&self.cells[..self.cells.len().min(c * r)]);
                format!("{c}×{r}{}{all}", if all.is_empty() { "" } else { ", " })
            }
            _ => match self.own().filter(|_| self.presses()) {
                Some(t) => format!("{} → {}", l.t("press", "нажатие"), t.name(l)),
                None => String::new(),
            },
        };
        if more.is_empty() { name.to_owned() } else { format!("{name}: {more}") }
    }

    /// The cells keep their places in a grid of another size.
    fn resize(&mut self, id: &str) -> Result<()> {
        let (_, was, _) = *self.size();
        let (id, cols, rows) = *GRIDS.iter().find(|g| g.0 == id).context("no such grid")?;
        let old = std::mem::take(&mut self.cells);
        self.cells = (0..cols * rows).map(|n| Some(n % cols).filter(|x| *x < was).and_then(|x| old.get(n / cols * was + x)).cloned().unwrap_or_default()).collect();
        self.grid = id.to_owned();
        Ok(())
    }
}

// ------------------------------------------------------------------ the pages

/// A page past a trackpad's own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Part {
    Whole,
    Press,
    Cell(usize),
    Line(usize),
}

/// "buttons:padl:cell:3": the trackpad and the part of it.
pub(super) fn part(page: &str) -> Option<(&'static str, Part)> {
    let mut all = page.strip_prefix(ONE)?.split(':');
    let id = all.next()?;
    let pad = PADS.into_iter().find(|p| *p == id)?;
    Some((pad, match (all.next(), all.next()) {
        (None, _) => Part::Whole,
        (Some("press"), None) => Part::Press,
        (Some("cell"), Some(n)) => Part::Cell(n.parse().ok()?),
        (Some("line"), Some(n)) => Part::Line(n.parse().ok()?),
        _ => return None,
    }))
}

/// How the trackpads feel: the same for everything.
const CLICKS: &str = "pad_clicks";
const CLICKS_MOVE: &str = "pad_clicks_move";
const CLICKS_WAY: &str = "pad_click_way";
/// One's own strengths, in the order of `Config::own_clicks`.
const OWN: [(&str, Feel, &str, &str); 5] = [
    ("pad_click_move", Feel::Move, "Moving", "Движение пальца"),
    ("pad_click_wheel", Feel::Wheel, "A step of scrolling", "Шаг прокрутки"),
    ("pad_click_step", Feel::Step, "Another cell, line or way", "Смена клетки, пункта, направления"),
    ("pad_click_press", Feel::Press, "Pressing", "Нажатие"),
    ("pad_click_release", Feel::Release, "Letting go", "Отпускание"),
];

pub fn clicks_items(l: &Lang, header: bool) -> Vec<Value> {
    let cfg = crate::config::Config::load();
    let one = |v: &str, name: &str| json!({ "value": v, "label": name });
    let mut items = Vec::new();
    if header {
        items.push(json!({ "type": "header", "text": l.t("Clicks under the thumb", "Щелчки под пальцем") }));
    }
    items.push(json!({ "type": "choice", "look": "tiles", "id": CLICKS, "label": l.t("How strong", "Сила щелчков"), "value": cfg.pad_clicks, "options": [
        one("off", l.t("Off", "Выключены")), one("weak", l.t("Weak", "Слабые")), one("medium", l.t("Medium", "Средние")), one("strong", l.t("Strong", "Сильные")), one("own", l.t("My own", "Свои")),
    ] }));
    match cfg.pad_clicks.as_str() {
        "off" => {}
        "own" => {
            for ((id, _, en, ru), v) in OWN.into_iter().zip(cfg.own_clicks()) {
                items.push(json!({ "type": "slider", "id": id, "label": l.t(en, ru), "value": v.round(), "min": 0, "max": 100, "step": 5, "unit": "%" }));
            }
            items.push(json!({ "type": "slider", "id": CLICKS_WAY, "label": l.t("Moving: a click every", "Движение: щелчок через каждые"), "value": cfg.pad_click_way.round(), "min": 2, "max": 25, "step": 1, "unit": "%",
                "hint": l.t("Of the trackpad's width; less: more often", "От ширины трекпада: меньше — чаще") }));
            items.push(json!({ "type": "text", "text": l.t("0% is no click. The controller clicks as you change them.", "0% — без щелчка. Пока меняешь силу, контроллер щёлкает для примера.") }));
        }
        _ => items.push(json!({ "type": "toggle", "id": CLICKS_MOVE, "label": l.t("While moving too", "И при движении"), "value": cfg.pad_clicks_move,
            "hint": l.t("Off: only presses, cells and lines of a menu are felt", "Выключено: чувствуются только нажатия, клетки и пункты меню") })),
    }
    items.push(json!({ "type": "text", "text": l.t("For all trackpads at once, on a Steam Controller. A DualSense's touchpad cannot do it.", "Сразу для всех трекпадов, на Steam Controller. Тачпад DualSense так не умеет.") }));
    items
}

/// Changes one of `clicks_items` and lets it be felt; None: it is not one.
pub fn set_clicks(id: &str, v: &Value) -> Option<Result<()>> {
    let own = OWN.iter().find(|o| o.0 == id);
    let to = match id {
        CLICKS => match v.as_str().filter(|v| matches!(*v, "off" | "weak" | "medium" | "strong" | "own")) {
            Some(v) => toml_edit::value(v),
            None => return Some(Err(anyhow::anyhow!("no such choice"))),
        },
        CLICKS_MOVE => toml_edit::value(v.as_bool() == Some(true)),
        CLICKS_WAY => toml_edit::value(v.as_f64().unwrap_or(7.0).clamp(2.0, 25.0).round()),
        _ if own.is_some() => toml_edit::value(v.as_f64().unwrap_or(65.0).clamp(0.0, 100.0).round()),
        _ => return None,
    };
    let done = crate::config::set(id, to);
    let what = match id {
        CLICKS => Some(Feel::Press),
        _ => own.map(|o| o.1),
    };
    if done.is_ok()
        && let Some(what) = what
        && let Some(gain) = crate::config::Config::load().clicks().of(what)
    {
        crate::steampad::try_out(what, gain);
    }
    Some(done)
}

pub(super) fn page(l: &Say, id: &str, part: Part, layout: &Layout, whose: &str) -> Value {
    let r = layout.pads.get(id).cloned().unwrap_or_default();
    let title = |s: String| format!("{}, {}: {whose}", pad_name(l, id), s.to_lowercase());
    match part {
        Part::Whole => whole(l, id, &r, whose),
        Part::Press => json!({ "title": title(l.t("a press", "нажатие").into()), "items": target_items(l, How::Press(r.of().0), &r.own()) }),
        Part::Cell(n) => {
            let h = r.cells.get(n).cloned().unwrap_or_default();
            let mut items = vec![json!({ "type": "input", "id": "name", "label": l.t("Name", "Название"), "value": h.name })];
            items.extend(target_items(l, How::Cell, &Target::parse(&h.to)));
            json!({ "title": title(format!("{} {}", l.t("cell", "клетка"), n + 1)), "items": items })
        }
        Part::Line(n) => match r.lines.get(n) {
            Some(_) => hot_items(l, &r.lines, n, whose),
            None => whole(l, id, &r, whose),
        },
    }
}

fn whole(l: &Say, id: &str, r: &Rub, whose: &str) -> Value {
    let mode = r.of().0;
    let at = |part: &str| format!("{ONE}{id}:{part}");
    let options: Vec<Value> = USES.iter().map(|u| json!({ "value": u.0, "label": l.t(u.2, u.3), "note": l.t(u.4, u.5) })).collect();
    let mut items = vec![json!({ "type": "choice", "look": "tiles", "id": "use", "label": l.t("Works as", "Работает как"), "value": mode, "options": options })];
    match mode {
        "grid" => {
            let (size, cols, rows) = *r.size();
            let sizes: Vec<Value> = GRIDS.iter().map(|g| json!({ "value": g.0, "label": format!("{} × {}", g.1, g.2) })).collect();
            items.push(json!({ "type": "header", "text": l.t("Cells", "Клетки") }));
            items.push(json!({ "type": "choice", "id": "grid", "label": l.t("Across and down", "Столбцов и строк"), "value": size, "options": sizes }));
            let cells: Vec<(String, String, String)> = (0..cols * rows).map(|n| {
                let h = r.cells.get(n).filter(|h| Target::parse(&h.to).is_some());
                (at(&format!("cell:{n}")), format!("{} {}", l.t("Cell", "Клетка"), n + 1), h.map(|h| h.title(l)).unwrap_or_default())
            }).collect();
            let spots: Vec<Value> = cells.iter().enumerate().map(|(n, (page, name, now))| json!({ "value": n.to_string(), "label": name, "page": page, "now": now })).collect();
            items.push(json!({ "type": "board", "look": "grid", "cols": cols, "rows": rows, "id": "cells", "label": pad_name(l, id), "options": spots }));
            items.extend(cells.iter().map(|(page, name, now)| json!({ "type": "link", "instead": true, "page": page, "label": name, "value": if now.is_empty() { l.t("Nothing yet", "Не задано") } else { now } })));
            items.push(json!({ "type": "toggle", "id": "light", "label": l.t("Without a press", "Без нажатия"), "value": r.light,
                "hint": if r.light { l.t("A touch is enough, the action holds while the thumb is on the cell", "Хватает касания, действие держится, пока палец на клетке") }
                        else { l.t("The thumb finds the cell, a press does it and holds it", "Палец находит клетку, нажатие срабатывает и удерживается") } }));
        }
        "ring" => {
            items.push(json!({ "type": "header", "text": l.t("Lines, from the top clockwise", "Пункты: сверху и по часовой стрелке") }));
            for (n, h) in r.lines.iter().enumerate() {
                items.push(json!({ "type": "link", "page": at(&format!("line:{n}")), "label": h.title(l), "value": Target::parse(&h.to).map_or_else(|| l.t("Nothing yet", "Не задано").to_owned(), |t| t.name(l)) }));
            }
            if r.lines.len() < HOTS {
                items.push(json!({ "type": "button", "id": "add", "label": l.t("One more line", "Ещё один пункт"), "text": l.t("Add", "Добавить") }));
            }
            items.push(json!({ "type": "toggle", "id": "light", "label": l.t("Chosen by lifting the thumb", "Выбирать, отпустив палец"), "value": r.light,
                "hint": if r.light { l.t("Back to the middle first to choose nothing", "Чтобы ничего не выбрать, сначала вернись к центру") }
                        else { l.t("A touch opens the menu, a press does the line and holds it", "Касание открывает меню, нажатие выполняет пункт и удерживает его") } }));
        }
        _ => {}
    }
    if matches!(mode, "mouse" | "scroll") || tilts(mode) {
        items.push(json!({ "type": "slider", "id": "sens", "label": l.t("Sensitivity", "Чувствительность"), "value": r.sens(), "min": 10, "max": 400, "step": 10, "unit": "%",
            "hint": match mode {
                "mouse" => l.t("How far the pointer goes", "Насколько далеко идёт курсор"),
                "scroll" => l.t("How much it scrolls", "Насколько много прокручивает"),
                _ => l.t("More: a full tilt is nearer to the middle", "Больше: полный наклон ближе к центру"),
            } }));
    }
    if walks(mode) || tilts(mode) {
        items.push(json!({ "type": "slider", "id": "dead", "label": l.t("Dead zone", "Мёртвая зона"), "value": r.dead(), "min": 0, "max": 80, "step": 5, "unit": "%",
            "hint": l.t("So near to the middle it does nothing", "Настолько близко к центру ничего не происходит") }));
        items.push(json!({ "type": "toggle", "id": "float", "label": l.t("The middle is where the thumb lands", "Центр там, куда лёг палец"), "value": r.float,
            "hint": l.t("Off: the middle of the trackpad", "Выключено: центр самого трекпада") }));
    }
    match mode {
        "scroll" => items.push(json!({ "type": "toggle", "id": "turned", "label": l.t("The other way", "В обратную сторону"), "value": r.turned,
            "hint": l.t("Off: the page goes with the thumb, as on a phone", "Выключено: страница едет за пальцем, как на телефоне") })),
        "finger" => items.push(json!({ "type": "link", "page": "finger_set", "label": l.t("Speed, size and look of the circle", "Скорость, размер и вид кружка"), "value": "" })),
        _ => {}
    }
    if r.presses() {
        items.push(json!({ "type": "link", "page": at("press"), "label": l.t("A press on it", "Нажатие на трекпад"), "value": r.own().map_or_else(|| usual_name(l, mode), |t| format!("→ {}", t.name(l))) }));
    }
    if !matches!(mode, "finger" | "mouse" | "scroll" | "none") {
        items.push(json!({ "type": "text", "text": l.t(
            "In games only: with the common layout the trackpad is a finger on the desktop.",
            "Только в играх: в общей раскладке на рабочем столе трекпад остаётся пальцем.") }));
    }
    if mode != "none" {
        items.extend(clicks_items(l, true));
        // A DualSense's touchpad only clicks.
        if l.style != Style::Ps {
            items.push(json!({ "type": "text", "text": l.t("How hard to press is set in Sticks.", "Сила нажатия настраивается на странице «Стики».") }));
        }
    }
    json!({ "title": format!("{}: {whose}", pad_name(l, id)), "items": items })
}

/// A cell, a press, a line: what it does now.
fn target(to: &str, id: &str, v: &Value) -> Result<String> {
    let t = changed(Btn::A, Target::parse(to), id, v)?.filter(|t| !matches!(t, Target::Ring | Target::Nothing));
    Ok(t.map(|t| t.id()).unwrap_or_default())
}

pub(super) fn change(layout: &mut Layout, pad: &str, part: Part, id: &str, v: &Value) -> Result<()> {
    let mut r = layout.pads.get(pad).cloned().unwrap_or_default();
    let on = v.as_bool() == Some(true);
    match part {
        Part::Whole => match id {
            "use" => {
                let to = v.as_str().filter(|v| USES.iter().any(|u| u.0 == *v)).context("no such use")?;
                let mode = if to == "finger" { String::new() } else { to.to_owned() };
                // Each has a measure of its own, and a press; what was put in
                // the cells and the lines waits for them.
                r = Rub { mode, grid: r.grid, cells: r.cells, lines: r.lines, ..Rub::default() };
                if to == "ring" && r.lines.is_empty() {
                    r.lines = layout.ring.items.clone();
                }
            }
            "sens" => r.sens = v.as_f64(),
            "dead" => r.dead = v.as_f64(),
            "turned" => r.turned = on,
            "float" => r.float = on,
            "light" => r.light = on,
            "grid" => r.resize(v.as_str().unwrap_or_default())?,
            "add" => {
                anyhow::ensure!(r.lines.len() < HOTS, "no more room");
                r.lines.push(Hot::default());
            }
            _ => anyhow::bail!("no such line"),
        },
        Part::Press => r.press = changed(Btn::A, r.own(), id, v)?.filter(|t| *t != Target::Ring).map(|t| t.id()),
        Part::Cell(n) => {
            let (_, cols, rows) = *r.size();
            anyhow::ensure!(n < cols * rows, "no such cell");
            if r.cells.len() <= n {
                r.cells.resize(n + 1, Hot::default());
            }
            let h = &mut r.cells[n];
            if id == "name" { h.rename(v) } else { h.to = target(&h.to, id, v)? }
        }
        Part::Line(n) => change_hot(&mut r.lines, n, id, v)?,
    }
    // What was put in it is kept while it is a finger.
    if r == Rub::default() { layout.pads.remove(pad) } else { layout.pads.insert(pad.to_owned(), r) };
    Ok(())
}

/// One of the lines of a ring.
pub(super) fn change_hot(all: &mut Vec<Hot>, i: usize, id: &str, v: &Value) -> Result<()> {
    let n = all.len();
    let h = all.get_mut(i).context("no such line")?;
    match id {
        "name" => h.rename(v),
        "delete" => _ = all.remove(i),
        "place" => {
            let to = v.as_u64().map(|x| x as usize).filter(|x| *x < n).context("no such place")?;
            let h = all.remove(i);
            all.insert(to, h);
        }
        _ => h.to = target(&h.to, id, v)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(mode: &str, f: impl FnOnce(&mut Rub)) -> Engine {
        let mut r = Rub { mode: mode.into(), ..Default::default() };
        f(&mut r);
        let mut all = Layout::default();
        all.pads.insert("padl".into(), r);
        let mut e = Engine::default();
        e.set(all.rules());
        e.notch = 0.14;
        e
    }

    fn hot(to: &str) -> Hot {
        Hot { name: String::new(), to: to.into() }
    }

    fn touch(e: &mut Engine, x: f32, y: f32, press: f32) -> Vec<Act> {
        let (takes, acts) = e.surface(1, Some((x, y, press)), 0.5);
        assert!(takes);
        acts
    }

    fn lift(e: &mut Engine) -> Vec<Act> {
        e.surface(1, None, 0.5).1
    }

    #[test]
    fn walking() {
        let mut e = pad("wasd", |_| {});
        assert!(touch(&mut e, 0.1, 0.0, 0.0).is_empty(), "in the dead zone");
        assert_eq!(touch(&mut e, 0.0, -0.6, 0.0), [Act::Key(KeyCode::KEY_W, true)]);
        assert_eq!(touch(&mut e, 0.5, -0.5, 0.0), [Act::Key(KeyCode::KEY_D, true)]);
        assert_eq!(e.felt().len(), 2);
        assert_eq!(lift(&mut e), [Act::Key(KeyCode::KEY_D, false), Act::Key(KeyCode::KEY_W, false)]);
        // The other one is nobody's here.
        assert_eq!(e.surface(0, Some((0.0, -1.0, 1.0)), 0.5), (false, vec![]));
        let mut e = pad("cross", |_| {});
        assert_eq!(touch(&mut e, -0.7, 0.0, 0.0), [Act::Hat(0, -1)]);
        assert_eq!(lift(&mut e), [Act::Hat(0, 0)]);
    }

    #[test]
    fn a_stick_and_its_press() {
        let mut e = pad("stickr", |_| {});
        assert_eq!(touch(&mut e, 0.9, 0.0, 0.0), [Act::Stick(2, 32767)]);
        assert!(e.felt().is_empty());
        touch(&mut e, 1.0, 0.0, 0.0);
        assert!(e.felt().is_empty());
        touch(&mut e, 0.9, 0.0, 0.0);
        assert_eq!(e.felt(), [(1, Feel::Move)]);
        assert_eq!(touch(&mut e, 0.9, 0.0, 0.6), [Act::Pad(KeyCode::BTN_THUMBR, true)]);
        // Some give.
        assert!(touch(&mut e, 0.9, 0.0, 0.4).is_empty());
        assert_eq!(lift(&mut e), [Act::Pad(KeyCode::BTN_THUMBR, false), Act::Stick(2, 0)]);
        // From where the thumb lands; the middle comes along.
        let mut e = pad("stickl", |r| (r.float, r.dead, r.press) = (true, Some(0.0), Some("key:KEY_C".into())));
        assert!(touch(&mut e, 0.5, 0.0, 0.0).is_empty());
        assert_eq!(touch(&mut e, 0.8, 0.0, 0.0), [Act::Stick(0, 16383)]);
        assert_eq!(touch(&mut e, -0.5, 0.0, 1.0), [Act::Stick(0, -32767), Act::Key(KeyCode::KEY_C, true)]);
        assert_eq!(touch(&mut e, 0.1, 0.0, 1.0), [Act::Stick(0, 0)]);
    }

    #[test]
    fn a_grid() {
        let set = |r: &mut Rub| (r.grid, r.cells) = ("2x2".into(), vec![hot("key:KEY_1"), hot("key:KEY_2"), hot(""), hot("pad:x")]);
        let mut e = pad("grid", set);
        assert!(touch(&mut e, -0.5, -0.5, 0.1).is_empty());
        assert_eq!(touch(&mut e, -0.5, -0.5, 0.9), [Act::Key(KeyCode::KEY_1, true)]);
        // Held, the thumb may slip; then it is where it is.
        assert!(touch(&mut e, 0.5, -0.5, 0.9).is_empty());
        assert_eq!(touch(&mut e, 0.5, -0.5, 0.0), [Act::Key(KeyCode::KEY_1, false)]);
        assert_eq!(touch(&mut e, 0.5, 0.5, 0.0), []);
        assert_eq!(touch(&mut e, 0.5, 0.5, 0.9), [Act::Pad(KeyCode::BTN_NORTH, true)]);
        assert_eq!(e.rest(), [Act::Pad(KeyCode::BTN_NORTH, false)]);
        // Till it is lifted nothing more comes of it.
        assert!(touch(&mut e, 0.5, 0.5, 0.9).is_empty());
        lift(&mut e);
        assert_eq!(touch(&mut e, 0.5, 0.5, 0.9), [Act::Pad(KeyCode::BTN_NORTH, true)]);
        let mut e = pad("grid", |r| { set(r); r.light = true });
        assert_eq!(touch(&mut e, -0.5, -0.5, 0.0), [Act::Key(KeyCode::KEY_1, true)]);
        assert!(touch(&mut e, 0.03, -0.5, 0.0).is_empty(), "at the edge");
        assert_eq!(touch(&mut e, 0.3, -0.5, 0.0), [Act::Key(KeyCode::KEY_1, false), Act::Key(KeyCode::KEY_2, true)]);
        assert_eq!(cell(1.0, 1.0, 4, 3, None), 11);
        assert_eq!(cell(-1.0, 0.0, 3, 3, None), 3);
    }

    #[test]
    fn a_ring() {
        let set = |r: &mut Rub| r.lines = vec![hot("key:KEY_1"), hot("key:KEY_2"), hot("key:KEY_3"), hot("key:KEY_4")];
        let mut e = pad("ring", set);
        assert!(e.rings() && e.ring().is_none());
        assert_eq!(touch(&mut e, 0.0, 0.0, 0.0), [Act::Ring(true, false)]);
        assert_eq!((e.ring().unwrap().items.len(), e.pointed()), (4, Some(None)));
        // In the middle there is nothing to press.
        assert!(touch(&mut e, 0.0, 0.0, 0.9).is_empty() && touch(&mut e, 0.9, 0.0, 0.0).is_empty());
        assert_eq!(e.pointed(), Some(Some(1)));
        assert_eq!(touch(&mut e, 0.9, 0.0, 0.9), [Act::Key(KeyCode::KEY_2, true)]);
        assert_eq!(lift(&mut e), [Act::Ring(false, false), Act::Key(KeyCode::KEY_2, false)]);
        assert_eq!(e.pointed(), None);
        let mut e = pad("ring", |r| { set(r); r.light = true });
        touch(&mut e, 0.0, 0.9, 0.0);
        assert_eq!(lift(&mut e), [Act::Ring(false, true), Act::Key(KeyCode::KEY_3, true)]);
        assert_eq!(e.tick(Instant::now() + TAP * 2), [Act::Key(KeyCode::KEY_3, false)]);
        // An empty one does not open.
        assert!(touch(&mut pad("ring", |_| {}), 0.5, 0.0, 0.9).is_empty());
    }

    #[test]
    fn another_press_of_a_mouse() {
        let mut e = pad("mouse", |_| {});
        assert!(!e.pad(1).quiet && e.surface(1, Some((0.0, 0.0, 1.0)), 0.5) == (false, vec![]));
        let mut e = pad("mouse", |r| r.press = Some("pad:rt".into()));
        assert!(e.pad(1).quiet && e.pad(1).mode == Use::Mouse);
        assert_eq!(e.surface(1, Some((0.0, 0.0, 1.0)), 0.5), (false, vec![Act::Trig(1, 255)]));
        // "Nothing" is another one too.
        let mut e = pad("scroll", |r| r.press = Some("none".into()));
        assert!(e.pad(1).quiet && e.surface(1, Some((0.0, 0.0, 1.0)), 0.5) == (false, vec![]));
    }

    #[test]
    fn how_it_is_felt() {
        let mut c = crate::config::Config { pad_clicks: "weak".into(), pad_clicks_move: false, ..Default::default() };
        assert_eq!((c.clicks().of(Feel::Move), c.clicks().of(Feel::Press)), (None, Some(-12)));
        (c.pad_clicks, c.pad_click_wheel, c.pad_click_press) = ("own".into(), 0.0, 100.0);
        assert_eq!([Feel::Move, Feel::Wheel, Feel::Press].map(|f| c.clicks().of(f)), [Some(-9), None, Some(6)]);
        c.pad_clicks = "off".into();
        assert_eq!(c.clicks().of(Feel::Press), None);
    }

    #[test]
    fn its_pages() {
        let l = Say { lang: Lang(false), style: Style::Steam, auto: false };
        let mut y = Layout::default();
        let mut set = |page: &str, id: &str, v: Value| {
            let (pad, part) = part(&format!("{ONE}{page}")).unwrap();
            change(&mut y, pad, part, id, &v).unwrap();
            assert!(!page_items(&l, pad, part, &y).is_empty());
            y.clone()
        };
        set("padl", "use", json!("grid"));
        set("padl:cell:3", "on_keys", json!("key:KEY_Q"));
        // It stays below and at the right of the first.
        let y1 = set("padl", "grid", json!("3x3"));
        assert_eq!(y1.pads["padl"].cells[4].to, "key:KEY_Q");
        assert_eq!(y1.pads["padl"].words(&l), "Grid: 3×3, Q");
        let y2 = set("padl", "use", json!("finger"));
        assert!(y2.pads["padl"].plain() && y2.rules().surfaces[1].is_none() && y2.rules().pads[1] == Pad::default());
        set("padr", "use", json!("ring"));
        set("padr", "add", Value::Null);
        set("padr:line:0", "on_keys", json!("key:KEY_E"));
        let y3 = set("padr:line:0", "delete", Value::Null);
        assert!(y3.pads["padr"].lines.is_empty());
        set("padr", "use", json!("stickr"));
        let y4 = set("padr:press", "plain", json!("none"));
        assert_eq!(y4.rules().surfaces[0].as_ref().unwrap().press, None);
        let kept: Layout = toml::from_str(&toml::to_string(&y4).unwrap()).unwrap();
        assert_eq!(kept, y4);
        assert!(part("buttons:padl:hold").is_none() && part("buttons:x").is_none());
    }

    fn page_items(l: &Say, pad: &str, part: Part, y: &Layout) -> Vec<Value> {
        page(l, pad, part, y, "x")["items"].as_array().unwrap().clone()
    }
}
