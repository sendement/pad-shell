//! Sheets that stick to the screen's edges: the apps menu, notifications and
//! the tray's lists, when they are set so. A sheet goes to the dock bar (or
//! to the bare edge) and to the sides it reaches, stands on the apps dock
//! where that is under all of it, and keeps off it where it is not.

use crate::dash::{self, Side};
use crate::edge::{self, Corners};
use egui::{Color32, Painter, Rangef, Rect, Vec2, pos2, vec2};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum At {
    Left,
    Right,
    /// Its middle, and to a side if that is near.
    Mid(f32),
}

/// What there is around, in points.
#[derive(Debug, Clone, Copy)]
pub struct Around {
    /// What the dock bar leaves of the monitor.
    pub area: Rect,
    /// Is there something to flow into at its top, at its bottom?
    pub joins: (bool, bool),
    /// The apps dock, logical px.
    pub foot: Option<dash::Foot>,
    /// Logical px to a point.
    pub z: f32,
}

impl Around {
    /// `size`: the monitor's, logical px.
    pub fn of(output: &str, size: Vec2, z: f32) -> Around {
        let ((top, bottom), joins) = crate::bar::edges(output);
        let area = Rect::from_min_max(pos2(0.0, top / z), pos2(size.x / z, (size.y - bottom) / z));
        Around { area, joins, foot: dash::foot(output), z }
    }

    /// Where the docks are: clicks there are theirs.
    pub fn taken(&self, size: Vec2) -> Vec<Rect> {
        let a = self.area * self.z;
        let mut out = vec![Rect::from_min_max(pos2(0.0, 0.0), pos2(size.x, a.top())), Rect::from_min_max(pos2(0.0, a.bottom()), pos2(size.x, size.y))];
        if let Some(f) = self.foot {
            out.push(match f.side {
                Side::Top => Rect::from_min_max(pos2(f.from, a.top()), pos2(f.to, a.top() + f.high)),
                Side::Bottom => Rect::from_min_max(pos2(f.from, a.bottom() - f.high), pos2(f.to, a.bottom())),
                Side::Left => Rect::from_min_max(pos2(0.0, a.top() + f.from), pos2(f.high, a.top() + f.to)),
                Side::Right => Rect::from_min_max(pos2(size.x - f.high, a.top() + f.from), pos2(size.x, a.top() + f.to)),
            });
        }
        out.retain(|r| r.width() > 0.5 && r.height() > 0.5);
        out
    }

    /// The place of a sheet so big, at the bottom or the top. `round`: its
    /// corners, points; `m`: how far it keeps off what it does not stick to.
    pub fn seat(&self, size: Vec2, at: At, bottom: bool, corners: Corners, round: f32, m: f32) -> Seat {
        let (a, z) = (self.area, self.z);
        let w = size.x.min(a.width());
        let (mut left, mut right) = (at == At::Left, at == At::Right);
        let mut x = match at {
            At::Left => a.left(),
            At::Right => a.right() - w,
            At::Mid(c) => {
                let x = c - w / 2.0;
                // A gap too small for two corners is no gap.
                (left, right) = (x < a.left() + round * 1.5, x + w > a.right() - round * 1.5);
                if left { a.left() } else if right { a.right() - w } else { x }
            }
        };
        let mut on = if bottom { self.joins.1 } else { self.joins.0 };
        let mut off = if on { 0.0 } else { m };
        let mut room = [x - a.left(), a.right() - x - w];
        let mut far = m;
        let mut on_dock = None;
        let mut on_bar = on;
        if let Some(f) = self.foot.filter(|f| f.side.flat()) {
            let (from, to, high) = (f.from / z, f.to / z, f.high / z);
            let ends = [f.from < 0.5, to > a.width() - 0.5];
            if (f.side == Side::Bottom) != bottom {
                far += high + f.gap / z;
            } else if from < x + w && to > x {
                on_bar = false;
                on = f.joins && from <= x + 0.5 && to >= x + w - 0.5;
                off = high + if on { 0.0 } else { m };
                if on {
                    on_dock = Some(Rangef::new(x * z, (x + w) * z));
                    let half = |v: f32, end: bool| if end { v } else { v / 2.0 };
                    room = [half(x - from, ends[0]), half(to - x - w, ends[1])];
                }
            } else if to <= x {
                room[0] = (x - to) / 2.0;
            } else {
                room[1] = (from - x - w) / 2.0;
            }
        }
        let tall = size.y.min(a.height() - off - far).max(1.0);
        let mut y = if bottom { a.bottom() - off - tall } else { a.top() + off };
        if let Some(f) = self.foot.filter(|f| !f.side.flat()) {
            let (from, to, high) = (a.top() + f.from / z, a.top() + f.to / z, f.high / z);
            let lefts = f.side == Side::Left;
            let into = if lefts { a.left() + high - x } else { x + w - (a.right() - high) };
            let beside = from < y + tall && to > y;
            if beside && into > -m {
                let covers = f.joins && from <= y + 0.5 && to >= y + tall - 0.5;
                // Along the dock from its start, and on past its end: up
                // against it all the same, the dock's end flowing into it.
                let after = f.joins && from <= y + 0.5 && !covers;
                let by = into + if covers || after { 0.0 } else { m };
                x += if lefts { by } else { -by };
                *(if lefts { &mut left } else { &mut right }) = covers;
                if covers || after {
                    on_dock = Some(Rangef::new((y - a.top()) * z, (y + tall - a.top()) * z));
                }
                // The dock fills the corner by the bar there.
                room[if lefts { 0 } else { 1 }] = if after { 0.0 } else { m / 2.0 };
            } else if (if bottom { to > a.bottom() - round } else { from < a.top() + round }) && into <= 0.0 {
                // It stands in that corner: half of what is between.
                room[if lefts { 0 } else { 1 }] = -into / 2.0;
            }
        }
        // Never off the screen.
        x = x.clamp(a.left(), (a.right() - w).max(a.left()));
        y = y.max(a.top());
        let rect = Rect::from_min_size(pos2(x, y), vec2(w, tall));
        let past = if bottom { rect.top() - a.top() } else { a.bottom() - rect.bottom() } - (far - m);
        let free = Rangef::new(if on_bar && left { rect.right() * z } else { f32::NEG_INFINITY }, if on_bar && right { rect.left() * z } else { f32::INFINITY });
        Seat { rect, bottom, on, left, right, corners, round, room: room.map(|v| v.max(0.0)), past, off, free, on_dock }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seat {
    /// As big as it gets, points.
    pub rect: Rect,
    pub bottom: bool,
    /// It sticks to the edge it is at, to the sides.
    pub on: bool,
    pub left: bool,
    pub right: bool,
    corners: Corners,
    round: f32,
    /// For flares along the edge, at its left and its right.
    room: [f32; 2],
    /// Beyond its far side.
    past: f32,
    /// What it stands off the bar (or the screen's edge).
    off: f32,
    /// What it leaves the bar's corners (across), and what it takes of the
    /// apps dock's length; logical px.
    free: Rangef,
    on_dock: Option<Rangef>,
}

impl Seat {
    /// So high from its edge.
    pub fn grown(&self, h: f32) -> Rect {
        let mut r = self.rect;
        if self.bottom { r.min.y = r.max.y - h } else { r.max.y = r.min.y + h }
        r
    }

    /// The whole sheet slid so far (0..1) out of its edge: to be clipped by
    /// [`Seat::grown`].
    pub fn slid(&self, k: f32) -> Rect {
        let by = (1.0 - k) * self.rect.height();
        self.rect.translate(vec2(0.0, if self.bottom { by } else { -by }))
    }

    /// How round its corners are (nw, ne, se, sw).
    pub fn rad(&self, r: Rect) -> [f32; 4] {
        let k = if self.corners == Corners::Square { 0.0 } else { self.round.min(r.height() / 2.0).min(r.width() / 2.0) };
        let at = |near: bool, side: bool| if side || (near && self.on) { 0.0 } else { k };
        [at(!self.bottom, self.left), at(!self.bottom, self.right), at(self.bottom, self.right), at(self.bottom, self.left)]
    }

    /// Flares: the corner, where its open side is, how big.
    fn flares(&self, r: Rect) -> Vec<(egui::Pos2, Vec2, f32)> {
        let mut out = Vec::new();
        if self.corners != Corners::Out {
            return out;
        }
        let into = if self.bottom { -1.0 } else { 1.0 };
        let (near, far) = if self.bottom { (r.bottom(), r.top()) } else { (r.top(), r.bottom()) };
        for (i, x, dx, side) in [(0, r.left(), 1.0, self.left), (1, r.right(), -1.0, self.right)] {
            if side {
                out.push((pos2(x, far), vec2(dx, into), self.round.min(self.past).min(r.width() / 2.0)));
                if !self.on {
                    out.push((pos2(x, near), vec2(dx, -into), self.round.min(self.off / 2.0)));
                }
            } else if self.on {
                out.push((pos2(x, near), vec2(-dx, into), self.round.min(self.room[i]).min(r.height() / 2.0)));
            }
        }
        out
    }

    pub fn paint(&self, p: &Painter, r: Rect, fill: Color32) {
        if r.height() < 0.5 {
            return;
        }
        let r = edge::snap(p, r);
        edge::body(p, r, self.rad(r), fill);
        for (at, into, rad) in self.flares(r) {
            edge::flare(p, at, into, rad, fill);
        }
    }

    /// Those who draw the docks leave it its corners, till [`leave`].
    pub fn sit(&self, who: &'static str, output: &str) {
        sit(who, output, self.free, self.on_dock.map(|r| (r, true)));
    }
}

/// The same by hand: what is left of the bar's corners (across), and what of
/// the apps dock's length has the sheet on it (true) or beside it; logical px.
pub fn sit(who: &'static str, output: &str, free: Rangef, dock: Option<(Rangef, bool)>) {
    let new = Sitting { output: output.to_owned(), free, dock };
    let mut all = SITTING.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_default();
    if all.get(who) != Some(&new) {
        all.insert(who, new);
        stir();
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Sitting {
    output: String,
    free: Rangef,
    dock: Option<(Rangef, bool)>,
}

static SITTING: Mutex<Option<HashMap<&'static str, Sitting>>> = Mutex::new(None);

fn stir() {
    crate::bar::redraw();
    dash::redraw();
}

pub fn leave(who: &'static str) {
    let was = SITTING.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|s| s.remove(who));
    if was.is_some() {
        stir();
    }
}

fn sitting<T>(f: impl FnOnce(&mut dyn Iterator<Item = &Sitting>) -> T) -> T {
    let all = SITTING.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut all.iter().flat_map(|a| a.values()))
}

/// Where the dock bar has its corners to itself (across, logical px).
pub fn free(output: &str) -> Rangef {
    sitting(|all| all.filter(|s| s.output == output).fold(Rangef::EVERYTHING, |a, s| a.intersection(s.free)))
}

/// What of the apps dock's length is under a sheet (or beside it: false),
/// logical px.
pub fn on_dock(output: &str) -> Option<(Rangef, bool)> {
    sitting(|all| all.filter(|s| s.output == output).find_map(|s| s.dock))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dash::Foot;

    fn around(foot: Option<Foot>) -> Around {
        Around { area: Rect::from_min_max(pos2(0.0, 40.0), pos2(1280.0, 720.0)), joins: (true, true), foot, z: 1.0 }
    }

    fn seat(a: Around, size: Vec2, at: At, bottom: bool) -> Seat {
        a.seat(size, at, bottom, Corners::Out, 16.0, 10.0)
    }

    const FOOT: Foot = Foot { side: Side::Bottom, from: 400.0, to: 880.0, high: 68.0, gap: 0.0, zone: true, joins: true };

    #[test]
    fn a_sheet_in_a_corner_flows_along_both_edges() {
        let s = seat(around(None), vec2(400.0, 300.0), At::Left, false);
        assert_eq!(s.rect, Rect::from_min_size(pos2(0.0, 40.0), vec2(400.0, 300.0)));
        assert_eq!(s.rad(s.rect), [0.0, 0.0, 16.0, 0.0]);
        let f = s.flares(s.rect);
        assert_eq!(f, vec![(pos2(0.0, 340.0), vec2(1.0, 1.0), 16.0), (pos2(400.0, 40.0), vec2(1.0, 1.0), 16.0)]);
        // The bar's own corner there is not drawn.
        assert_eq!((s.free.min, s.free.max), (400.0, f32::INFINITY));
        // Near enough to a side it goes to it.
        let s = seat(around(None), vec2(340.0, 300.0), At::Mid(1100.0), false);
        assert!(s.right && s.rect.right() == 1280.0);
    }

    #[test]
    fn the_apps_dock_is_stood_on_or_kept_off() {
        let on = seat(around(Some(FOOT)), vec2(400.0, 300.0), At::Mid(640.0), true);
        assert!(on.on && on.rect.bottom() == 652.0 && on.on_dock.is_some() && on.free == Rangef::EVERYTHING);
        let wider = seat(around(Some(FOOT)), vec2(700.0, 300.0), At::Mid(640.0), true);
        assert!(!wider.on && wider.rect.bottom() == 642.0);
        let past = seat(around(Some(FOOT)), vec2(300.0, 300.0), At::Right, true);
        assert!(past.on && past.right && past.rect.bottom() == 720.0);
        // From the other edge it stops short of it.
        let down = seat(around(Some(FOOT)), vec2(700.0, 2000.0), At::Left, false);
        assert!(down.rect.bottom() <= 642.0);
        // At a side: only the middle of it is the dock's.
        let side = Foot { side: Side::Left, from: 180.0, to: 480.0, ..FOOT };
        let s = seat(around(Some(side)), vec2(400.0, 600.0), At::Left, false);
        assert!(!s.left && s.on && s.rect.left() == 78.0);
        let s = seat(around(Some(Foot { from: 0.0, to: 680.0, ..side })), vec2(400.0, 600.0), At::Left, false);
        assert!(s.left && s.rect.left() == 68.0 && s.on_dock.is_some());
        // From the bar down past the dock's end: up against it, the dock
        // flowing into it; its own corner below the dock round.
        let s = seat(around(Some(Foot { from: 0.0, to: 300.0, ..side })), vec2(400.0, 600.0), At::Left, false);
        assert!(!s.left && s.rect.left() == 68.0 && s.on_dock == Some(Rangef::new(0.0, 600.0)));
        assert_eq!(s.rad(s.rect)[3], 16.0);
        assert!(s.flares(s.rect).iter().all(|f| f.2 == 0.0 || f.0.x != 68.0 || f.0.y != 40.0));
    }

    #[test]
    fn it_comes_out_of_its_edge() {
        let s = seat(around(None), vec2(400.0, 300.0), At::Right, true);
        assert_eq!(s.grown(30.0), Rect::from_min_max(pos2(880.0, 690.0), pos2(1280.0, 720.0)));
        assert_eq!(s.slid(0.1).top(), 690.0);
    }
}
