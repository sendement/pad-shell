//! Placing the dock's items: over the whole screen, the dock itself divided
//! into its parts, and in the middle a window with everything there is to
//! put on it. A finger or the mouse drags an item to its place (and off the
//! dock to take it away); the pad picks one with A, goes along the dock with
//! it, and puts it down with A again. Each change is saved at once.
//!
//! The control panel shows it (its surface, its input): `panel.rs` hands the
//! events over while it is open.

use crate::bar::{self, Plan};
use crate::chord::Btn;
use crate::config::{Align, BarSide, Config, PARTS};
use crate::panel::{ACCENT, DIM, FG, FOCUS, ROUND, TAP, line, toward};
use crate::sfx::Sound;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use std::collections::HashMap;
use std::time::Instant;

/// What can be chosen.
#[derive(Debug, Clone, Copy, PartialEq)]
enum F {
    /// In the window, by its number in `bar::ITEMS`.
    Item(usize),
    Parts(usize),
    Align(usize),
    Undo,
    Done,
    /// On the dock.
    On(&'static str),
}

/// An item taken: where it would go now (the part, before which of the
/// others there), or nowhere.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    id: &'static str,
    /// Taken off the dock, not out of the window.
    off_dock: bool,
    to: Option<(usize, usize)>,
    /// Under a finger or the mouse, there; else the pad has it.
    at: Option<Pos2>,
}

struct Press {
    id: i32,
    start: Pos2,
    on: Option<F>,
}

pub struct Editor {
    pub game: bool,
    /// Opened by itself, not from the settings: the panel goes with it.
    pub alone: bool,
    side: BarSide,
    before: Vec<BarSide>,
    focus: F,
    /// The pad (or the keys) was used last: show where it is.
    pad: bool,
    held: Option<Held>,
    press: Option<Press>,
    hover: Option<Pos2>,
    hits: Vec<(Rect, F)>,
    /// Where each item is drawn, on its way to its place.
    at: HashMap<&'static str, f32>,
    moving: bool,
    last: Instant,
    since: Instant,
    plan: Option<Plan>,
    trouble: Option<String>,
}

/// What came of a press.
#[derive(Debug, PartialEq)]
pub enum Did {
    Nothing,
    Sound(Sound),
    Close,
}

const IN: f32 = 0.2;
const WINDOW: egui::Vec2 = vec2(900.0, 450.0);
const COLUMNS: usize = 6;

impl Editor {
    pub fn new(game: bool, alone: bool, pad: bool) -> Editor {
        Editor {
            game,
            alone,
            side: Config::load().bar_side(game),
            before: Vec::new(),
            focus: F::Item(0),
            pad,
            held: None,
            press: None,
            hover: None,
            hits: Vec::new(),
            at: HashMap::new(),
            moving: true,
            last: Instant::now(),
            since: Instant::now(),
            plan: None,
            trouble: None,
        }
    }

    pub fn moving(&self) -> bool {
        self.moving || self.since.elapsed().as_secs_f32() < IN + 0.05
    }

    /// The dock as it would be with what is held put down.
    fn shown(&self) -> BarSide {
        let mut s = self.side.clone();
        match self.held {
            Some(Held { id, to: Some((part, n)), .. }) => s.put(id, part, n),
            Some(Held { id, to: None, off_dock: true, .. }) => s.take(id),
            _ => {}
        }
        s
    }

    fn change(&mut self, to: BarSide) {
        if to == self.side {
            return;
        }
        self.before.push(std::mem::replace(&mut self.side, to));
        self.save();
    }

    fn save(&mut self) {
        self.trouble = crate::lenta::bar_save(self.game, &self.side).err().map(|e| {
            log::warn!("dock: placing: {e:#}");
            format!("Не сохранилось: {e}")
        });
    }

    /// Put down where it is now.
    fn drop(&mut self) -> Did {
        let Some(h) = self.held else { return Did::Nothing };
        let to = self.shown();
        self.held = None;
        let kept = to.shows(h.id);
        self.change(to);
        Did::Sound(if h.to.is_some() || kept { Sound::Activate } else { Sound::Hide })
    }

    /// Onto the dock if it is not there, else away.
    fn flip(&mut self, id: &'static str) -> Did {
        let mut to = self.side.clone();
        let on = to.shows(id);
        if on {
            to.take(id);
        } else {
            to.put(id, to.part_of(id), usize::MAX);
        }
        self.change(to);
        Did::Sound(if on { Sound::ToggleOff } else { Sound::ToggleOn })
    }

    /// The pad takes it, to go along the dock with it.
    fn take(&mut self, id: &'static str, off_dock: bool) -> Did {
        let part = self.side.part_of(id);
        let to = self.side.spot(id).unwrap_or((part, self.side.group(part).len()));
        self.held = Some(Held { id, off_dock, to: Some(to), at: None });
        Did::Sound(Sound::Into)
    }

    fn act(&mut self, f: F, hand: bool) -> Did {
        match f {
            F::Item(i) if hand => self.flip(bar::ITEMS[i].0),
            F::Item(i) => self.take(bar::ITEMS[i].0, false),
            F::On(id) if hand => {
                self.focus = F::On(id);
                Did::Nothing
            }
            F::On(id) => self.take(id, true),
            F::Parts(n) => {
                let mut to = self.side.clone();
                if to.count() != n {
                    to.split(n);
                }
                self.change(to);
                Did::Sound(Sound::Activate)
            }
            F::Align(n) => {
                let mut to = self.side.clone();
                to.set_align(n, to.align(n).next());
                self.change(to);
                Did::Sound(Sound::Activate)
            }
            F::Undo => match self.before.pop() {
                Some(b) => {
                    self.side = b;
                    self.save();
                    Did::Sound(Sound::Out)
                }
                None => Did::Sound(Sound::Bad),
            },
            F::Done => Did::Close,
        }
    }

    /// The next place along the dock, or the next part.
    fn along(&mut self, by: i32, parts: bool) -> Did {
        let Some(Held { id, to: Some(to), .. }) = self.held else { return Did::Nothing };
        let next = step(&self.side, id, to, by, parts);
        if next == to {
            return Did::Nothing;
        }
        if let Some(h) = &mut self.held {
            h.to = Some(next);
        }
        Did::Sound(Sound::Navigate)
    }

    /// A button of the pad, or a key as one. `again`: held, repeated.
    pub fn button(&mut self, b: Btn, again: bool) -> Did {
        self.pad = true;
        self.hover = None;
        // Under a finger: that decides.
        if self.press.is_some() {
            return Did::Nothing;
        }
        if let Some(h) = self.held {
            return match b {
                Btn::Left => self.along(-1, false),
                Btn::Right => self.along(1, false),
                Btn::L1 if !again => self.along(-1, true),
                Btn::R1 if !again => self.along(1, true),
                Btn::A => self.drop(),
                Btn::B => {
                    self.held = None;
                    Did::Sound(Sound::Out)
                }
                Btn::X => {
                    self.held = None;
                    if self.side.shows(h.id) { self.flip(h.id) } else { Did::Sound(Sound::Out) }
                }
                _ => Did::Nothing,
            };
        }
        match b {
            Btn::Up | Btn::Down | Btn::Left | Btn::Right => {
                let was = self.focus;
                match self.hits.iter().find(|h| h.1 == was).map(|h| h.0) {
                    Some(from) => {
                        if let Some(f) = toward(&self.hits, from, b, |_| true) {
                            self.focus = *f;
                        }
                    }
                    None => self.focus = F::Item(0),
                }
                if self.focus == was { Did::Nothing } else { Did::Sound(Sound::Navigate) }
            }
            Btn::A => self.act(self.focus, false),
            Btn::X => match self.focus {
                F::Item(i) => self.flip(bar::ITEMS[i].0),
                F::On(id) => self.flip(id),
                _ => Did::Nothing,
            },
            Btn::Y => self.act(F::Undo, false),
            Btn::B | Btn::Start => Did::Close,
            _ => Did::Nothing,
        }
    }

    pub fn hover(&mut self, at: Option<Pos2>) {
        self.hover = at;
    }

    pub fn down(&mut self, id: i32, at: Pos2) {
        if self.press.is_some() {
            return;
        }
        self.pad = false;
        // The pad had one: a hand is worth more.
        self.held = None;
        let on = self.hits.iter().rev().find(|h| h.0.contains(at)).map(|h| h.1);
        self.press = Some(Press { id, start: at, on });
    }

    pub fn drag(&mut self, id: i32, at: Pos2) {
        let Some(p) = self.press.as_ref().filter(|p| p.id == id) else { return };
        if self.held.is_none() && at.distance(p.start) > TAP {
            let (id, off_dock) = match p.on {
                Some(F::Item(i)) => (bar::ITEMS[i].0, false),
                Some(F::On(id)) => (id, true),
                _ => return,
            };
            self.held = Some(Held { id, off_dock, to: None, at: Some(at) });
        }
        let Some(mut h) = self.held else { return };
        h.at = Some(at);
        h.to = self.plan.as_ref().filter(|p| near(p, at)).map(|p| spot_at(&self.side, h.id, at.x, p.from, p.to, |s| p.lay(s)));
        self.held = Some(h);
    }

    pub fn up(&mut self, id: i32) -> Did {
        let Some(p) = self.press.take_if(|p| p.id == id) else { return Did::Nothing };
        if self.held.is_some() {
            return self.drop();
        }
        match p.on {
            Some(f) => {
                self.focus = f;
                self.act(f, true)
            }
            None => Did::Nothing,
        }
    }

    pub fn cancel(&mut self) {
        self.press = None;
        self.held = None;
    }

    /// `fade`: how much of it there is; `free`: the screen without the docks.
    pub fn draw(&mut self, ui: &mut egui::Ui, z: f32, output: &str, free: Rect, fade: f32) {
        let k = fade * (self.since.elapsed().as_secs_f32() / IN).clamp(0.0, 1.0);
        let p = ui.painter().clone();
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        self.hits.clear();
        self.plan = Plan::of(&p, ui.max_rect(), z, output, self.game);
        self.moving = false;
        let shown = self.shown();
        self.dock(&p, &shown, k, dt);
        self.window(&p, &shown, free, k);
        // What a finger holds, over all of it.
        if let Some(Held { id, at: Some(at), to, off_dock }) = self.held {
            // Clear of the finger.
            let c = at - vec2(0.0, if self.press.as_ref().is_some_and(|p| p.id == crate::panel::MOUSE) { 0.0 } else { 34.0 });
            let r = Rect::from_center_size(c, vec2(54.0, 54.0));
            let gone = to.is_none() && off_dock;
            p.rect_filled(r, 14.0, if gone { Color32::from_rgb(110, 48, 50) } else { ACCENT });
            p.rect_stroke(r, 14.0, Stroke::new(1.5, Color32::from_white_alpha(90)), StrokeKind::Inside);
            bar::mark(&p, id, c, 26.0, Color32::WHITE);
        }
    }

    /// The dock with its parts, and the items where they would be.
    fn dock(&mut self, p: &Painter, shown: &BarSide, k: f32, dt: f32) {
        let Some(plan) = self.plan.take() else { return };
        plan.back(p);
        let mut q = p.clone();
        q.multiply_opacity(k);
        let (n, y) = (shown.count(), plan.bar.y_range());
        let cell = (plan.to - plan.from) / n as f32;
        let into = self.held.and_then(|h| h.to).map(|t| t.0);
        for i in 0..n {
            let x = plan.from + cell * i as f32;
            // The outer ones to the dock's very ends.
            let (a, b) = (if i == 0 { plan.bar.left() } else { x }, if i + 1 == n { plan.bar.right() } else { x + cell });
            let r = Rect::from_x_y_ranges(a..=b, y).shrink2(vec2(2.0, 1.5));
            let on = into == Some(i);
            q.rect_filled(r, 7.0, ACCENT.gamma_multiply(if on { 0.45 } else { 0.14 }));
            q.rect_stroke(r, 7.0, Stroke::new(1.0, FOCUS.gamma_multiply(if on { 1.0 } else { 0.45 })), StrokeKind::Inside);
            // Its number, as the window has it.
            let (at, by) = if plan.bottom { (r.top() - 7.0, Align2::CENTER_BOTTOM) } else { (r.bottom() + 7.0, Align2::CENTER_TOP) };
            q.text(pos2(x + cell / 2.0, at), by, (i + 1).to_string(), FontId::proportional(12.0), if on { FG } else { DIM });
        }
        let laid = plan.lay(shown);
        self.at.retain(|id, _| laid.iter().any(|l| l.0 == *id));
        for (id, to, w) in laid {
            let x = self.at.entry(id).or_insert(to);
            let d = to - *x;
            *x = if d.abs() < 0.5 { to } else { *x + d * (1.0 - (-dt * 18.0).exp()) };
            self.moving |= *x != to;
            let x = *x;
            let r = Rect::from_x_y_ranges(x - plan.gap * 0.4..=x + w + plan.gap * 0.4, y).shrink2(vec2(0.0, 2.0));
            let held = self.held.is_some_and(|h| h.id == id && h.to.is_some());
            if held {
                q.rect_filled(r, 7.0, ACCENT);
                q.rect_stroke(r, 7.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);
            } else if self.held.is_none() {
                self.ring(&q, r, F::On(id), 7.0);
            }
            plan.paint(p, id, x);
            // Where it will be, not where it flies.
            self.hits.push((Rect::from_x_y_ranges(to - plan.gap / 2.0..=to + w + plan.gap / 2.0, y), F::On(id)));
        }
        self.plan = Some(plan);
    }

    /// The mouse over it, or the pad on it.
    fn ring(&self, p: &Painter, r: Rect, f: F, round: f32) {
        if self.hover.is_some_and(|h| r.contains(h)) && self.press.is_none() {
            p.rect_filled(r, round, Color32::from_white_alpha(18));
        }
        if self.pad && self.focus == f && self.held.is_none() {
            p.rect_stroke(r.expand(1.0), round + 1.0, Stroke::new(2.5, FOCUS), StrokeKind::Outside);
        }
    }

    fn hit(&mut self, p: &Painter, r: Rect, f: F, round: f32) {
        self.ring(p, r, f, round);
        self.hits.push((r, f));
    }

    fn window(&mut self, p: &Painter, shown: &BarSide, free: Rect, k: f32) {
        let mut p = p.clone();
        // Out of the way of what is being carried along the dock.
        p.multiply_opacity(k * if self.held.is_some() { 0.8 } else { 1.0 });
        let r = Rect::from_center_size(free.center(), WINDOW.min(free.size() - vec2(32.0, 24.0)));
        crate::glass::filled(&p, r, ROUND, crate::theme::get().panel());
        p.rect_stroke(r, ROUND, Stroke::new(1.0, Color32::from_white_alpha(26)), StrokeKind::Inside);
        let c = r.shrink2(vec2(22.0, 16.0));
        let bold = |p: &Painter, at: Pos2, t: &str| line(p, at, Align2::LEFT_TOP, t, 14.0, FG, c.width());
        // The head.
        line(&p, c.left_top(), Align2::LEFT_TOP, if self.game { "Док в игровом профиле" } else { "Док в профиле ПК" }, 19.0, FG, c.width() - 260.0);
        let button = |s: &mut Editor, right: f32, w: f32, words: &str, f: F, main: bool, live: bool| {
            let b = Rect::from_min_size(pos2(right - w, c.top() - 4.0), vec2(w, 34.0));
            p.rect_filled(b, 10.0, if main { ACCENT } else { Color32::from_white_alpha(16) });
            p.text(b.center(), Align2::CENTER_CENTER, words, FontId::proportional(14.0), if live { FG } else { DIM.gamma_multiply(0.6) });
            s.hit(&p, b, f, 10.0);
        };
        let can = !self.before.is_empty();
        button(self, c.right(), 100.0, "Готово", F::Done, true, true);
        button(self, c.right() - 110.0, 110.0, "Вернуть", F::Undo, false, can);
        let words = match (&self.trouble, self.plan.is_some()) {
            (Some(t), _) => t.as_str(),
            (_, false) => "Док выключен",
            _ if self.pad && self.held.is_some() => "◀ ▶ место    LB RB часть    A поставить    X убрать    B отмена",
            _ if self.pad => "A взять и поставить на док    X убрать или вернуть    Y отменить    B готово",
            _ => "Перетащите элемент на док, с дока в сторону: убрать. Нажатие ставит и убирает",
        };
        line(&p, c.left_top() + vec2(0.0, 32.0), Align2::LEFT_TOP, words, 13.0, if self.trouble.is_some() { Color32::from_rgb(255, 120, 110) } else { DIM }, c.width());
        // The items.
        let gap = 10.0;
        let rows = bar::ITEMS.len().div_ceil(COLUMNS);
        let top = c.top() + 62.0;
        let below = 20.0 + 30.0 + 14.0 + 24.0 + 52.0;
        let h = ((c.bottom() - top - below - gap * (rows - 1) as f32) / rows as f32).clamp(56.0, 110.0);
        let w = (c.width() - gap * (COLUMNS - 1) as f32) / COLUMNS as f32;
        for (i, (id, _, ru)) in bar::ITEMS.iter().enumerate() {
            let t = Rect::from_min_size(pos2(c.left() + (w + gap) * (i % COLUMNS) as f32, top + (h + gap) * (i / COLUMNS) as f32), vec2(w, h));
            let on = shown.shows(id);
            let held = self.held.is_some_and(|x| x.id == *id);
            p.rect_filled(t, 14.0, if held { ACCENT.gamma_multiply(0.6) } else if on { ACCENT.gamma_multiply(0.3) } else { Color32::from_white_alpha(12) });
            bar::mark(&p, id, pos2(t.center().x, t.top() + h * 0.3), (h * 0.26).min(26.0), if on { FG } else { DIM });
            let mut job = egui::text::LayoutJob::simple(ru.to_string(), FontId::proportional(12.5), if on { FG } else { DIM }, w - 14.0);
            job.halign = egui::Align::Center;
            job.wrap.max_rows = 2;
            let g = p.layout_job(job);
            p.galley(pos2(t.center().x, t.top() + h * 0.72 - g.size().y / 2.0), g, FG);
            if on {
                let m = t.right_top() + vec2(-14.0, 14.0);
                p.circle_filled(m, 7.5, ACCENT);
                p.add(egui::Shape::line(vec![m + vec2(-3.2, 0.2), m + vec2(-0.8, 2.6), m + vec2(3.4, -2.4)], Stroke::new(1.6, Color32::WHITE)));
            }
            self.hit(&p, t, F::Item(i), 14.0);
        }
        // How many parts.
        let y = top + (h + gap) * rows as f32 - gap + 20.0;
        bold(&p, pos2(c.left(), y + 6.0), "Частей");
        for n in 1..=PARTS {
            let b = Rect::from_min_size(pos2(c.left() + 76.0 + 48.0 * (n - 1) as f32, y), vec2(42.0, 30.0));
            let on = shown.count() == n;
            p.rect_filled(b, 9.0, if on { ACCENT } else { Color32::from_white_alpha(14) });
            p.text(b.center(), Align2::CENTER_CENTER, n.to_string(), FontId::proportional(14.0), if on { FG } else { DIM });
            self.hit(&p, b, F::Parts(n), 9.0);
        }
        // Each part and how it is aligned, side by side as they are.
        let y = y + 30.0 + 14.0;
        bold(&p, pos2(c.left(), y), "Выравнивание в каждой части");
        let (y, n) = (y + 24.0, shown.count());
        let w = (c.width() - 8.0 * (n - 1) as f32) / n as f32;
        for i in 0..n {
            let b = Rect::from_min_size(pos2(c.left() + (w + 8.0) * i as f32, y), vec2(w, 52.0));
            p.rect_filled(b, 10.0, Color32::from_white_alpha(14));
            p.text(b.left_top() + vec2(9.0, 6.0), Align2::LEFT_TOP, (i + 1).to_string(), FontId::proportional(11.0), DIM);
            let a = shown.align(i);
            // Three little items, lying so.
            let (all, m) = (46.0, 12.0);
            let x = match a {
                Align::Left => b.left() + m,
                Align::Center => b.center().x - all / 2.0,
                Align::Right => b.right() - m - all,
            };
            for j in 0..3 {
                p.rect_filled(Rect::from_min_size(pos2(x + 16.0 * j as f32, b.bottom() - 27.0), vec2(14.0, 7.0)), 3.0, FOCUS);
            }
            let words = match a {
                Align::Left => "слева",
                Align::Center => "по центру",
                Align::Right => "справа",
            };
            p.text(pos2(b.center().x, b.bottom() - 3.0), Align2::CENTER_BOTTOM, words, FontId::proportional(11.5), DIM);
            self.hit(&p, b, F::Align(i), 10.0);
        }
    }
}

/// Over the dock, or so near that it is meant.
fn near(p: &Plan, at: Pos2) -> bool {
    let far = p.bar.height() * 0.5 + 44.0;
    (at.y - p.bar.center().y).abs() < far + if p.bottom { 34.0 } else { 0.0 }
}

/// The place in the part at `x` where the item would lie the nearest to it.
fn spot_at(side: &BarSide, id: &str, x: f32, from: f32, to: f32, lay: impl Fn(&BarSide) -> Vec<(&'static str, f32, f32)>) -> (usize, usize) {
    let n = side.count();
    let part = (((x - from) / (to - from) * n as f32).max(0.0) as usize).min(n - 1);
    let others = side.group(part).iter().filter(|i| **i != id).count();
    let off = |k: usize| {
        let mut s = side.clone();
        s.put(id, part, k);
        lay(&s).iter().find(|l| l.0 == id).map_or(f32::INFINITY, |l| (l.1 + l.2 / 2.0 - x).abs())
    };
    let best = (0..=others).map(|k| (off(k), k)).min_by(|a, b| a.0.total_cmp(&b.0)).map_or(0, |b| b.1);
    (part, best)
}

/// From one place on the dock to the next: every place of every part in
/// turn, or the start of the part beside.
fn step(side: &BarSide, id: &str, (part, n): (usize, usize), by: i32, parts: bool) -> (usize, usize) {
    let all: Vec<(usize, usize)> = (0..side.count())
        .flat_map(|p| (0..=side.group(p).iter().filter(|i| **i != id).count()).map(move |k| (p, k)))
        .filter(|s| !parts || s.1 == 0)
        .collect();
    let now = if parts { (part, 0) } else { (part, n) };
    let Some(i) = all.iter().position(|s| *s == now) else { return (part, n) };
    let to = i as i32 + by;
    if to < 0 || to >= all.len() as i32 { (part, n) } else { all[to as usize] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side() -> BarSide {
        BarSide { items: ["start", "clock", "tray", "battery"].map(String::from).to_vec(), ..Default::default() }
    }

    #[test]
    fn along_the_dock() {
        // Left: start; middle: clock; right: tray, battery.
        let s = side();
        let mut at = (0, 0);
        let mut seen = vec![at];
        loop {
            let to = step(&s, "notes", at, 1, false);
            if to == at {
                break;
            }
            at = to;
            seen.push(at);
        }
        assert_eq!(seen, [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1), (2, 2)]);
        // One of the dock's own is not counted among the others.
        assert_eq!(step(&s, "tray", (2, 1), 1, false), (2, 1));
        assert_eq!(step(&s, "notes", (2, 1), -1, true), (1, 0));
        assert_eq!(step(&s, "notes", (0, 1), -1, true), (0, 1));
    }

    #[test]
    fn dropped_where_it_is_let_go() {
        let s = side();
        // Items 40 wide, one after another from the left of parts 300 wide.
        let lay = |s: &BarSide| {
            (0..3).flat_map(|p| s.group(p).into_iter().enumerate().map(move |(k, id)| (id, 300.0 * p as f32 + 50.0 * k as f32, 40.0))).collect::<Vec<_>>()
        };
        let at = |x| spot_at(&s, "notes", x, 0.0, 900.0, lay);
        assert_eq!(at(10.0), (0, 0));
        assert_eq!(at(280.0), (0, 1));
        assert_eq!(at(660.0), (2, 1));
        assert_eq!(at(-50.0), (0, 0));
        assert_eq!(at(2000.0), (2, 2));
        assert_eq!(spot_at(&s, "tray", 890.0, 0.0, 900.0, lay), (2, 1));
    }
}
