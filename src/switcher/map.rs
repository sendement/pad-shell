//! The map of a canvas (hypr/shell/canvas.lua): the task view's desk seen
//! from far above, its windows small but where they are. The fingers go over
//! it, a window is put down elsewhere, and the chosen one grows to the screen.

use super::grid::{GKind, Spot};
use super::*;

/// A canvas's plane, in logical px of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plane {
    /// Where the screen looks: its top left corner.
    pub cam: (f32, f32),
    /// What of the screen windows have: left, top, width, height.
    pub room: (f32, f32, f32, f32),
    /// The gap between two of them.
    pub gap: f32,
    /// The tiles, by window address.
    pub tiles: HashMap<String, Tile>,
    /// Floating windows put away for another monitor's sake: where they
    /// belong, from the corner of all the monitors.
    pub away: HashMap<String, (f32, f32)>,
    /// Tiles as big as the monitor: they have the full screen once it looks
    /// right at them.
    pub full: std::collections::HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tile {
    pub at: (f32, f32),
    pub size: (f32, f32),
}

/// As canvas.lua writes them down: by workspace.
pub fn read(text: &str) -> HashMap<i64, Plane> {
    let mut all: HashMap<i64, Plane> = HashMap::new();
    for l in text.lines() {
        let v: Vec<&str> = l.split_whitespace().collect();
        let Some(id) = v.get(1).and_then(|s| s.parse().ok()) else { continue };
        let n = |i: usize| v.get(i).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
        let p = all.entry(id).or_default();
        match (v[0], v.len()) {
            ("cam", 4) => p.cam = (n(2), n(3)),
            ("room", 7) => (p.room, p.gap) = ((n(2), n(3), n(4), n(5)), n(6)),
            ("tile", 7) => {
                p.tiles.insert(v[6].to_owned(), Tile { at: (n(2), n(3)), size: (n(4), n(5)) });
            }
            ("full", 7) => {
                p.full.insert(v[6].to_owned());
            }
            ("away", 5) => {
                p.away.insert(v[4].to_owned(), (n(2), n(3)));
            }
            _ => {}
        }
    }
    all.retain(|_, p| p.room.2 > 0.0);
    all
}

/// How all of a desk's tiles would lie, as canvas.lua answers (`told`).
pub fn parted(text: &str) -> HashMap<String, Rect> {
    let one = |s: &str| {
        let v: Vec<&str> = s.split_whitespace().collect();
        let n = |i: usize| v.get(i)?.parse::<f32>().ok();
        Some((v.first()?.to_string(), Rect::from_min_size(pos2(n(1)?, n(2)?), vec2(n(3)?, n(4)?))))
    };
    text.split(';').filter_map(one).collect()
}

/// The edges of a window taken hold of: left, top, right, bottom.
pub type Edges = [bool; 4];

/// Something is held over the map: how the others would lie with it there.
#[derive(Default)]
pub(super) struct Parting {
    /// The desk and the window it is about.
    ws: i64,
    a: String,
    pub all: HashMap<String, Rect>,
    /// What was asked last (a corner, or the edges), and when.
    asked: Option<([f32; 4], Instant)>,
}

/// Asked no oftener than this.
const ASK: Duration = Duration::from_millis(24);
/// An edge is drawn to a size that goes well from so far, px of the screen.
const DRAW: f32 = 9.0;

/// px of the touchpad for a cell: half of what it takes on the canvas itself,
/// and of a two-finger scroll.
const WAY: (f32, f32) = (150.0, 110.0);
const SCROLL: (f32, f32) = (170.0, 130.0);
/// Moved so far (in cells) it is meant: at least to the next window.
const MEANT: f32 = 0.2;
/// The pointer moves a little as fingers come and go: that chooses nothing.
const JITTER: f32 = 30.0;
/// A desk is no bigger on it than this, and no smaller.
const MOST: f32 = 0.56;
const LEAST: f32 = 0.03;
/// By itself a window is this high on it, of the map's height, though not all
/// of them fit then.
const EASY: f32 = 0.24;
const NEARLY: f32 = 1.35;
/// How much more than the fingers part it grows.
const GROWS: f32 = 2.0;
/// Fingers parted so fast (of their distance, a second), and so far, mean the
/// window itself.
const FLUNG: (f32, f32) = (2.6, 1.2);
/// One step of the wheel or of a key.
const NOTCH: f32 = 1.18;
/// The fingers move it as they do at this size; the bigger it is the finer.
const COARSE: f32 = 0.2;
/// The frame goes from one window to the next in this (s).
const RING: f32 = 0.13;
/// So far (in cells) past the last window, begun at it, it is the next desk.
const OVER: f32 = 0.8;
/// The fingers so far apart (of what they were), and it is the window.
const APART: f32 = 0.8;
/// And together again, so close: back.
const CLOSER: f32 = 0.75;
/// The wheel's own end is not always told.
const STOPPED: Duration = Duration::from_millis(160);

/// How the plane lies on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Sight {
    pub k: f32,
    /// This point of the plane is at that one of the screen.
    c: egui::Pos2,
    mid: egui::Pos2,
}

impl Sight {
    pub fn on(&self, r: Rect) -> Rect {
        Rect::from_center_size(self.mid + (r.center() - self.c) * self.k, r.size() * self.k)
    }

    pub fn back(&self, p: egui::Pos2) -> egui::Pos2 {
        self.c + (p - self.mid) / self.k
    }
}

/// So big that all of `all` is within `area`.
fn whole(all: Rect, area: Rect) -> f32 {
    (area.width() / all.width().max(1.0)).min(area.height() / all.height().max(1.0)).clamp(LEAST, MOST)
}

/// `all` over `area`, `k` big; what does not fit goes along with `aim`.
fn sight(all: Rect, aim: egui::Pos2, area: Rect, k: f32) -> Sight {
    let half = area.size() / k / 2.0;
    let mid = |lo: f32, hi: f32, half: f32, at: f32| if hi - lo <= half * 2.0 + 0.5 { (lo + hi) / 2.0 } else { at.clamp(lo + half, hi - half) };
    let c = pos2(mid(all.min.x, all.max.x, half.x, aim.x), mid(all.min.y, all.max.y, half.y, aim.y));
    Sight { k, c, mid: area.center() }
}

/// How much slower the fingers go over it: `k` is its size.
fn finer(k: f32) -> f32 {
    (COARSE / k.max(0.001)).clamp(0.35, 1.0)
}

/// Fingers make it bigger or smaller.
pub(super) struct Squeeze {
    /// Its size as they came down; all of it was in sight then.
    k: f32,
    whole: bool,
    /// The window held, and where its middle was on the screen.
    on: Option<(egui::Pos2, egui::Pos2)>,
    scale: f32,
    v: f32,
    last: Instant,
}

impl Squeeze {
    /// The size at so far apart, and how far on it is to the window itself.
    fn at(&self, scale: f32, least: f32) -> (f32, f32) {
        let k = (self.k * scale.max(0.01).powf(GROWS)).clamp(least, MOST);
        // From here on they go down to it.
        let from = (MOST / self.k).max(1.0).powf(1.0 / GROWS);
        (k, ((scale / from - 1.0) / APART).clamp(0.0, 1.0))
    }
}

/// The frame about the chosen window: on its way from there, since.
#[derive(Clone)]
pub(super) struct Ring {
    pub on: String,
    from: Option<(Rect, Instant)>,
}

/// The fingers go over it.
pub(super) struct Glide {
    /// The plane under the middle, and the point meant, as they came down.
    c: egui::Pos2,
    from: egui::Pos2,
    by: egui::Vec2,
    v: egui::Vec2,
    /// The window chosen then.
    first: Option<usize>,
    pub last: Instant,
    /// Two fingers: what tells of their end may not come.
    pub wheel: bool,
}

/// `v` within the span, and how far out it was.
fn held(v: f32, lo: f32, hi: f32) -> (f32, f32) {
    let c = v.clamp(lo.min(hi), hi.max(lo));
    (c, v - c)
}

impl grid::Grid {
    pub fn plane(&self, ws: i64) -> Option<&Plane> {
        self.planes.get(&ws)
    }

    pub fn is_map(&self) -> bool {
        self.planes.contains_key(&self.view)
    }

    /// The size of this desk's screen: the map's measure.
    fn cell(&self, ws: i64) -> egui::Vec2 {
        self.mons.get(self.mon_of(ws)).map_or(vec2(1.0, 1.0), |m| vec2(m.screen.0.max(1.0), m.screen.1.max(1.0)))
    }

    /// Where a window is on its plane.
    fn on_plane(&self, card: &Card) -> Option<Rect> {
        let cam = self.plane(card.ws)?.cam;
        Some(grid::place(card)?.translate(vec2(cam.0, cam.1)))
    }

    /// The same while something is held: others make way.
    fn lying(&self, card: &Card) -> Option<Rect> {
        let to = self.parting.as_ref().filter(|p| p.ws == card.ws).and_then(|p| p.all.get(&card.address));
        to.copied().or_else(|| self.on_plane(card))
    }

    /// Is it a tile, not a floating one?
    pub fn tile(&self, card: &Card) -> bool {
        !card.floating && self.plane(card.ws).is_none_or(|p| p.tiles.contains_key(&card.address))
    }

    /// Where a window will be on the screen once the map is gone.
    pub fn place(&self, card: &Card) -> Option<Rect> {
        let r = grid::place(card)?;
        Some(match (self.dive, self.plane(card.ws)) {
            (Some((ws, x, y)), Some(p)) if ws == card.ws => r.translate(vec2(p.cam.0 - x, p.cam.1 - y)),
            _ => r,
        })
    }

    /// The screen will look at another place than now.
    pub fn moves(&self) -> bool {
        self.dive.is_some_and(|(ws, x, y)| self.plane(ws).is_some_and(|p| (p.cam.0 - x).abs() > 1.0 || (p.cam.1 - y).abs() > 1.0))
    }

    /// Where the screen goes for a window: canvas.lua does it the same way
    /// (`reveal`): no further than for all of it to be seen.
    pub fn dive_to(&self, card: &Card) -> Option<(i64, f32, f32)> {
        let (p, r) = (self.plane(card.ws)?, self.on_plane(card)?);
        if p.full.contains(&card.address) {
            return Some((card.ws, r.min.x, r.min.y));
        }
        let way = |at: f32, long: f32, from: f32, have: f32, now: f32| {
            let (lo, hi) = (at + long - from - have, at - from);
            if lo > hi { hi } else { now.clamp(lo, hi) }
        };
        let (x, y, w, h) = p.room;
        Some((card.ws, way(r.min.x, r.width(), x, w, p.cam.0), way(r.min.y, r.height(), y, h, p.cam.1)))
    }

    /// First and last of the windows' middles.
    fn span(&self, cards: &[Card], ws: i64) -> Option<(egui::Pos2, egui::Pos2)> {
        let mut all = cards.iter().filter(|c| c.ws == ws).filter_map(|c| self.on_plane(c)).map(|r| r.center());
        let first = all.next()?;
        Some(all.fold((first, first), |(a, b), c| (a.min(c), b.max(c))))
    }

    pub fn sight(&self, cards: &[Card], ws: i64, area: Rect) -> Option<Sight> {
        let p = self.plane(ws)?;
        let cell = self.cell(ws);
        let screen = Rect::from_min_size(pos2(p.cam.0, p.cam.1), cell);
        let mut all = screen;
        for c in cards.iter().filter(|c| c.ws == ws) {
            all = all.union(self.on_plane(c).unwrap_or(screen));
        }
        // (The mouse and the fingers hold a place of it: with them it does not
        // get smaller, or what is under them would be another place.)
        if ws == self.view
            && let (Some(t), Some(c)) = (self.target, self.carry.and_then(|c| grid::place(cards.get(c)?)))
        {
            all = all.union(Rect::from_min_size(t, c.size()));
        }
        let aim = self.aim.get(&ws).copied().unwrap_or(screen.center());
        let least = whole(all, area);
        // (A little smaller, and all of it is there: so it is.)
        let easy = || Some(self.easy(cards, ws, area)).filter(|e| *e > least * NEARLY).unwrap_or(least);
        let k = self.zoom.get(&ws).copied().unwrap_or_else(easy).clamp(least, MOST);
        let mut s = sight(all, aim, area, k);
        if let Some(g) = self.glide.as_ref().filter(|_| ws == self.view) {
            s.c = g.c + self.gone(cards, g).1;
        }
        Some(s)
    }

    /// How big it is by itself: windows of a size to tell them by.
    fn easy(&self, cards: &[Card], ws: i64, area: Rect) -> f32 {
        let mut high: Vec<f32> = cards.iter().filter(|c| c.ws == ws).filter_map(|c| self.on_plane(c)).map(|r| r.height()).collect();
        high.sort_by(f32::total_cmp);
        high.get(high.len() / 2).map_or(LEAST, |h| area.height() * EASY / h.max(1.0))
    }

    /// The size at which all of it is in sight.
    fn least(&self, cards: &[Card], area: Rect) -> f32 {
        let all = cards.iter().filter(|c| c.ws == self.view).filter_map(|c| self.on_plane(c));
        let screen = self.plane(self.view).map(|p| Rect::from_min_size(pos2(p.cam.0, p.cam.1), self.cell(self.view)));
        whole(all.chain(screen).reduce(|a, b| a.union(b)).unwrap_or(area), area)
    }

    /// So many times bigger, this point of the screen staying where it is.
    pub fn zoom_by(&mut self, cards: &[Card], times: f32, at: Option<egui::Pos2>, area: Rect) {
        let Some(s) = self.sight(cards, self.view, area) else { return };
        let k = (s.k * times).clamp(self.least(cards, area), MOST);
        let on = match (at, self.focus) {
            (Some(p), _) => Some((s.back(p), p)),
            (None, Spot::Win(i)) => cards.get(i).and_then(|c| self.on_plane(c)).map(|r| (r.center(), s.mid)),
            _ => None,
        };
        self.zoom.insert(self.view, k);
        if let Some((c, p)) = on {
            self.aim.insert(self.view, c - (p - s.mid) / k);
        }
    }

    /// The frame goes over to the window chosen now.
    pub fn follow(&mut self, cards: &[Card]) {
        let now = match self.focus {
            Spot::Win(i) => cards.get(i).filter(|c| c.ws == self.view).map(|c| c.address.clone()),
            _ => None,
        };
        let Some(a) = now else { return self.ring = None };
        if self.ring.as_ref().is_some_and(|r| r.on == a) {
            return;
        }
        let from = self.ring_at();
        self.ring = Some(Ring { on: a, from: from.map(|r| (r, Instant::now())) });
    }

    /// Where it is now: about the window as it is drawn, whatever becomes of
    /// that.
    pub fn ring_at(&self) -> Option<Rect> {
        let r = self.ring.as_ref()?;
        let to = *self.shown.get(&r.on)?;
        Some(match r.from {
            Some((from, t)) if t.elapsed().as_secs_f32() < RING => lerp_rect(from, to, ease(t.elapsed().as_secs_f32() / RING)),
            _ => to,
        })
    }

    /// A window held at an edge of the map takes it along.
    pub fn along(&mut self, cards: &[Card], area: Rect, dt: f32) {
        let Some((at, GKind::Carry(..))) = self.drag.as_ref().map(|d| (d.at, d.kind)) else { return };
        if !self.is_map() || at.1 > area.bottom() {
            return;
        }
        let Some(s) = self.sight(cards, self.view, area) else { return };
        let near = area.width().min(area.height()) * 0.07;
        let push = |v: f32, lo: f32, hi: f32| ((v - hi + near).max(0.0) - (lo + near - v).max(0.0)) / near;
        let d = vec2(push(at.0, area.left(), area.right()), push(at.1, area.top(), area.bottom())).clamp(vec2(-1.0, -1.0), vec2(1.0, 1.0));
        if d != egui::Vec2::ZERO {
            self.aim.insert(self.view, s.c + d * area.height() * 0.9 * dt / s.k);
        }
    }

    /// The point of the plane the fingers have come to, how far the plane has
    /// moved with them (past the ends it gives, but less), and how far past
    /// they are, in cells.
    fn gone(&self, cards: &[Card], g: &Glide) -> (egui::Pos2, egui::Vec2, egui::Vec2) {
        let cell = self.cell(self.view);
        let (a, b) = self.span(cards, self.view).unwrap_or((g.from, g.from));
        let to = g.from + g.by;
        let ((x, ox), (y, oy)) = (held(to.x, a.x.min(g.from.x), b.x.max(g.from.x)), held(to.y, a.y.min(g.from.y), b.y.max(g.from.y)));
        let p = pos2(x, y);
        (p, p - g.from + vec2(ox, oy) / 3.0, vec2(ox, oy) / cell)
    }

    /// The window nearest to a point of the plane.
    fn nearest(&self, cards: &[Card], ws: i64, p: egui::Pos2) -> Option<usize> {
        let far = |i: &usize| {
            let r = self.on_plane(&cards[*i]).unwrap_or(Rect::EVERYTHING);
            (r.distance_to_pos(p) * 1000.0 + r.center().distance(p), i32::from(!cards[*i].top))
        };
        (0..cards.len()).filter(|&i| cards[i].ws == ws).min_by(|a, b| {
            let (a, b) = (far(a), far(b));
            a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
        })
    }

    /// The next window from `i` that way.
    fn beside(&self, cards: &[Card], i: usize, way: egui::Vec2) -> Option<usize> {
        let (from, cell) = (self.on_plane(cards.get(i)?)?.center(), self.cell(cards[i].ws));
        let way = if way.x.abs() >= way.y.abs() { vec2(way.x.signum(), 0.0) } else { vec2(0.0, way.y.signum()) };
        let far = |j: usize| {
            let d = (self.on_plane(&cards[j])?.center() - from) / cell;
            let (along, across) = (d.dot(way), (d.x * way.y - d.y * way.x).abs());
            (along > 0.05).then_some((along + across * 2.5, j))
        };
        let all = (0..cards.len()).filter(|&j| j != i && cards[j].ws == cards[i].ws).filter_map(far);
        all.min_by(|a, b| a.0.total_cmp(&b.0)).map(|b| b.1)
    }

    /// Does the mouse mean it, or did fingers on the touchpad brush it?
    pub fn pointed(&mut self) -> bool {
        match (self.brushed, self.mouse) {
            (Some(a), Some(b)) if (a.0 - b.0).hypot(a.1 - b.1) < JITTER => false,
            _ => {
                self.brushed = None;
                true
            }
        }
    }

    /// What the screen looks at now: the window there, unless it is the chosen
    /// one and has a frame of its own; where there is none, that part of the
    /// canvas.
    pub fn looks(&self, cards: &[Card], area: Rect) -> Option<Rect> {
        let (p, s) = (self.plane(self.view)?, self.sight(cards, self.view, area)?);
        let on = Rect::from_min_size(pos2(p.cam.0 + p.room.0, p.cam.1 + p.room.1), vec2(p.room.2, p.room.3));
        if let Spot::Win(i) = self.focus
            && self.on_plane(&cards[i]).is_some_and(|r| on.contains(r.center()))
        {
            return None;
        }
        // (The nearest one with its middle in sight.)
        if let Some(i) = self.looked_at(cards, self.view).filter(|&i| self.on_plane(&cards[i]).is_some_and(|r| on.contains(r.center()))) {
            return if self.focus == Spot::Win(i) { None } else { self.shown.get(&cards[i].address).copied() };
        }
        Some(s.on(on))
    }

    /// The window of a desk the screen looks at.
    pub fn looked_at(&self, cards: &[Card], ws: i64) -> Option<usize> {
        let cam = self.plane(ws)?.cam;
        self.nearest(cards, ws, pos2(cam.0, cam.1) + self.cell(ws) / 2.0)
    }

    /// The screen looks at an empty place of its canvas.
    pub fn nothing_there(&self, cards: &[Card]) -> bool {
        let Some(p) = self.plane(self.cur) else { return false };
        let screen = Rect::from_min_size(pos2(p.cam.0, p.cam.1), self.cell(self.cur));
        !cards.iter().filter(|c| c.ws == self.cur).filter_map(|c| self.on_plane(c)).any(|r| r.intersect(screen).is_positive())
    }

    /// What does not fit is moved so that window `i` is in sight.
    pub fn aim_at(&mut self, cards: &[Card], i: usize) {
        if let Some(r) = cards.get(i).and_then(|c| self.on_plane(c)) {
            self.aim.insert(cards[i].ws, r.center());
        }
    }

    /// The windows of the map: those that lie over others last.
    pub fn map_cards(&self, cards: &[Card], view: i64, list: &[usize], area: Rect) -> Option<Vec<(usize, Rect)>> {
        let s = self.sight(cards, view, area)?;
        let mut out: Vec<(usize, Rect)> = list.iter().filter_map(|&i| Some((i, s.on(self.lying(&cards[i])?)))).collect();
        out.sort_by_key(|(i, _)| cards[*i].top);
        Some(out)
    }

    /// Where the window held would go: on the screen.
    pub fn slot(&self, cards: &[Card], area: Rect) -> Option<Rect> {
        let i = match self.drag.as_ref().map(|d| d.kind) {
            Some(GKind::Carry(i, _)) => i,
            _ => self.carry?,
        };
        let p = self.parting.as_ref().filter(|p| p.ws == self.view && p.a == cards[i].address)?;
        Some(self.sight(cards, self.view, area)?.on(*p.all.get(&p.a)?))
    }

    /// A card carried by the buttons: a little smaller than its place.
    pub fn carried_over(&self, cards: &[Card], i: usize, area: Rect) -> Option<Rect> {
        let (at, s) = (self.target?, self.sight(cards, self.view, area)?);
        let size = grid::place(cards.get(i)?)?.size();
        let r = self.slot(cards, area).unwrap_or_else(|| s.on(Rect::from_min_size(at, size)));
        Some(Rect::from_center_size(r.center(), r.size() * 0.92))
    }

    /// From desk to desk (`d` of the row) with the window carried.
    pub fn carry_to(&mut self, cards: &[Card], d: usize) {
        let Some(&ws) = self.desks.get(d) else { return };
        self.view = ws;
        self.focus = Spot::Desk(d);
        self.parting = None;
        self.target = self.carry.and_then(|c| cards.get(c)).and_then(|c| {
            if c.ws == ws {
                return self.on_plane(c).map(|r| r.min);
            }
            // The middle of what the screen looks at there.
            let (p, size) = (self.plane(ws)?, grid::place(c)?.size());
            Some(pos2(p.cam.0 + p.room.0 + (p.room.2 - size.x) / 2.0, p.cam.1 + p.room.1 + (p.room.3 - size.y) / 2.0))
        });
    }

    /// The window carried past the next one that way.
    pub fn carry_by(&mut self, cards: &[Card], x: i32, y: i32) {
        let (Some(t), Some(c)) = (self.target, self.carry) else { return };
        let Some(size) = cards.get(c).and_then(grid::place).map(|p| p.size()) else { return };
        let gap = self.plane(self.view).map_or(0.0, |p| p.gap);
        let at = self.parting.as_ref().and_then(|p| p.all.get(&cards[c].address)).map_or(t, |r| r.min);
        let r = Rect::from_min_size(at, size);
        let way = vec2(x as f32, y as f32);
        let ahead = |o: &Rect| {
            let d = o.center() - r.center();
            let along = d.dot(way);
            let apart = if x != 0 { r.top().max(o.top()) - r.bottom().min(o.bottom()) } else { r.left().max(o.left()) - r.right().min(o.right()) };
            let aside = (d.x * way.y - d.y * way.x).abs();
            (along > 1.0 && apart < along).then_some(along + apart.max(0.0) * 3.0 + aside * 0.3)
        };
        let others = cards.iter().enumerate().filter(|(j, o)| *j != c && o.ws == self.view && self.tile(o)).filter_map(|(_, o)| self.on_plane(o));
        let next = others.filter_map(|o| Some((ahead(&o)?, o))).min_by(|a, b| a.0.total_cmp(&b.0)).map(|n| n.1);
        self.target = Some(match next {
            Some(o) if x > 0 => pos2(o.right() + gap, o.top()),
            Some(o) if x < 0 => pos2(o.left() - gap - size.x, o.top()),
            Some(o) if y > 0 => pos2(o.left(), o.bottom() + gap),
            Some(o) => pos2(o.left(), o.top() - gap - size.y),
            None => at + (size + vec2(gap, gap)) * way,
        });
        if let Some(t) = self.target {
            self.aim.insert(self.view, t + size / 2.0);
        }
    }

    /// Window `i` is put down there on the desk shown: what to tell of it.
    /// The map has it so at once, canvas.lua's word comes soon.
    pub fn put(&mut self, cards: &mut [Card], i: usize, to: egui::Pos2) -> Option<Reply> {
        let ws = self.view;
        let tile = self.tile(&cards[i]);
        let old = self.on_plane(&cards[i]).or_else(|| grid::place(&cards[i]))?;
        let a = cards[i].address.clone();
        let mut all = match self.parting.take() {
            Some(p) if p.ws == ws && p.a == a && tile => p.all,
            _ => HashMap::new(),
        };
        all.entry(a.clone()).or_insert(Rect::from_min_size(to, old.size()));
        for p in self.planes.values_mut() {
            p.tiles.remove(&a);
        }
        cards[i].ws = ws;
        self.laid(cards, ws, &all, (!tile).then_some(&a));
        Some(Reply::Put { address: a, ws, at: (to.x, to.y) })
    }

    /// The windows of a desk lie so now; `floats`: that one is no tile.
    pub fn laid(&mut self, cards: &mut [Card], ws: i64, all: &HashMap<String, Rect>, floats: Option<&String>) {
        let Some(p) = self.planes.get_mut(&ws) else { return };
        for c in cards.iter_mut().filter(|c| c.ws == ws) {
            let (Some(r), Some(w)) = (all.get(&c.address), c.windows.first_mut()) else { continue };
            (w.at, w.size) = ((r.min.x - p.cam.0, r.min.y - p.cam.1), (r.width(), r.height()));
            if floats != Some(&c.address) {
                p.tiles.insert(c.address.clone(), Tile { at: (r.min.x, r.min.y), size: (r.width(), r.height()) });
            }
        }
    }

    /// The edges of a tile a point is on, `z` for the shell's size.
    pub fn edges_at(&self, cards: &[Card], at: (f32, f32), z: f32) -> Option<(usize, Edges)> {
        if !self.is_map() {
            return None;
        }
        let (p, out) = (pos2(at.0, at.1), 5.0 * z);
        let on = |i: &usize| {
            let r = self.shown.get(&cards[*i].address).filter(|r| r.expand(out).contains(p))?;
            Some((*i, *r))
        };
        let here = (0..cards.len()).filter(|&i| cards[i].ws == self.view);
        // The one it is most within: two may be side by side there.
        let (i, r) = here.filter(|&i| self.tile(&cards[i])).filter_map(|i| on(&i)).min_by(|a, b| a.1.distance_to_pos(p).total_cmp(&b.1.distance_to_pos(p)))?;
        if cards.iter().any(|c| c.ws == self.view && c.floating && self.shown.get(&c.address).is_some_and(|f| f.contains(p))) {
            return None;
        }
        let within = (4.0 * z).min(r.width().min(r.height()) * 0.12);
        let mut e = [p.x < r.left() + within, p.y < r.top() + within, p.x > r.right() - within, p.y > r.bottom() - within];
        if !e.contains(&true) {
            return None;
        }
        // Near a corner: both of its edges.
        let c = (14.0 * z).min(r.width().min(r.height()) * 0.25);
        if e[0] || e[2] {
            (e[1], e[3]) = (e[1] || p.y < r.top() + c, e[3] || p.y > r.bottom() - c);
        } else {
            (e[0], e[2]) = (p.x < r.left() + c, p.x > r.right() - c);
        }
        Some((i, e))
    }

    /// Where the edges held are by now, on the plane.
    fn edges_to(&self, cards: &[Card], i: usize, e: Edges, by: egui::Vec2, k: f32) -> Option<[Option<f32>; 4]> {
        let r = self.on_plane(&cards[i])?;
        let d = by / k;
        let on = |on: bool, v: f32| on.then_some(v);
        Some([on(e[0], r.left() + d.x), on(e[1], r.top() + d.y), on(e[2], r.right() + d.x), on(e[3], r.bottom() + d.y)])
    }

    /// What is held, held where it is now: is canvas.lua to be asked how the
    /// others lie with it?
    pub fn ask(&mut self, cards: &[Card], area: Rect, over_row: bool) -> Option<Reply> {
        let ws = self.view;
        let k = self.sight(cards, ws, area).map(|s| s.k);
        let (i, what, reply): (usize, [f32; 4], Reply) = match self.drag.as_ref().map(|d| (d.kind, d.at, d.start)) {
            Some((GKind::Carry(i, off), at, _)) if self.is_map() && !over_row && self.tile(&cards[i]) => {
                let to = self.corner(cards, i, at, off, area)?;
                (i, [to.x, to.y, 0.0, 0.0], Reply::Try { address: cards[i].address.clone(), ws, at: (to.x, to.y) })
            }
            Some((GKind::Size(i, e), at, start)) => {
                let to = self.edges_to(cards, i, e, vec2(at.0 - start.0, at.1 - start.1), k?)?;
                (i, to.map(|v| v.unwrap_or(0.0)), Reply::Size { address: cards[i].address.clone(), ws, to, reach: DRAW / k?, done: false })
            }
            None if self.carry.is_some() && self.target.is_some() => {
                let (i, to) = (self.carry?, self.target?);
                if !self.tile(&cards[i]) {
                    return None;
                }
                (i, [to.x, to.y, 0.0, 0.0], Reply::Try { address: cards[i].address.clone(), ws, at: (to.x, to.y) })
            }
            _ => {
                self.parting = None;
                return None;
            }
        };
        let a = &cards[i].address;
        if self.parting.as_ref().is_none_or(|p| p.ws != ws || p.a != *a) {
            self.parting = Some(Parting { ws, a: a.clone(), ..Default::default() });
        }
        let p = self.parting.as_mut()?;
        let far = |w: &[f32; 4]| w.iter().zip(&what).any(|(a, b)| (a - b).abs() > 1.0);
        if p.asked.as_ref().is_some_and(|(w, t)| !far(w) || t.elapsed() < ASK) {
            return None;
        }
        p.asked = Some((what, Instant::now()));
        Some(reply)
    }

    /// The corner of the window dragged, on the plane: by the hand, not by
    /// the card, which is still on its way after it.
    fn corner(&self, cards: &[Card], i: usize, at: (f32, f32), off: (f32, f32), area: Rect) -> Option<egui::Pos2> {
        let (s, p) = (self.sight(cards, self.view, area)?, grid::place(&cards[i])?);
        Some(s.back(self.held(at, off, p.size() * s.k)) - p.size() / 2.0)
    }

    /// The answer.
    pub fn parted(&mut self, ws: i64, a: &str, all: HashMap<String, Rect>) {
        if let Some(p) = self.parting.as_mut().filter(|p| p.ws == ws && p.a == a && !all.is_empty()) {
            p.all = all;
        }
    }
}

impl Ui {
    /// Fingers over the map: `d` in cells, on is right and down. `flips`:
    /// past its end comes the next desk.
    pub(super) fn map_go(&mut self, d: egui::Vec2, wheel: bool, flips: bool) {
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_mut().expect("grid");
        if s.phase != Phase::Browsing || s.throw.is_some() || !g.is_map() || g.pan.is_some_and(|p| p.1.is_none()) {
            return;
        }
        s.by = By::Fingers;
        g.brushed = g.mouse;
        let cell = g.cell(g.view);
        if g.carry.is_some() {
            // Cell by cell with what is carried.
            let q = g.pace.get_or_insert(egui::Vec2::ZERO);
            *q += d;
            let step = |v: &mut f32| {
                let n = (*v / 0.7).trunc();
                *v -= n * 0.7;
                n as i32
            };
            let (x, y) = (step(&mut q.x), step(&mut q.y));
            if (x, y) != (0, 0) {
                g.carry_by(&s.cards, x, y);
            }
            return;
        }
        if g.glide.is_none() {
            let Some(at) = g.sight(&s.cards, g.view, l.area) else { return };
            let first = match g.focus {
                Spot::Win(i) if s.cards[i].ws == g.view => Some(i),
                _ => None,
            };
            let from = first.and_then(|i| g.on_plane(&s.cards[i])).map(|r| r.center());
            g.glide = Some(Glide { c: at.c, from: from.unwrap_or(at.c), by: egui::Vec2::ZERO, v: egui::Vec2::ZERO, first, last: Instant::now(), wheel });
        }
        let now = Instant::now();
        let gl = g.glide.as_mut().expect("just made");
        let d = d * cell;
        gl.by += d;
        let dt = now.duration_since(gl.last).as_secs_f32();
        gl.last = now;
        if dt > 0.0005 {
            gl.v += (d / dt - gl.v) * (dt / 0.05).min(1.0);
        }
        let (p, _, over) = g.gone(&s.cards, g.glide.as_ref().expect("there"));
        // Not from the middle of it by going too fast.
        let begun = g.glide.as_ref().and_then(|gl| Some((gl.first?, gl.by)));
        let at_end = begun.is_none_or(|(i, by)| g.beside(&s.cards, i, vec2(by.x, 0.0)).is_none());
        if flips && at_end && over.x.abs() >= OVER {
            let k = g.desk_index(g.view);
            let to = if over.x > 0.0 { k + 1 } else { k.wrapping_sub(1) };
            if to < g.desks.len() {
                g.slide_to(&s.cards, to);
                return;
            }
        }
        g.hover = None;
        if let Some(i) = g.nearest(&s.cards, g.view, p) {
            g.focus = Spot::Win(i);
        }
        g.aim.insert(g.view, p);
    }

    /// The four fingers' own px.
    pub(super) fn map_fingers(&mut self, dx: f32, dy: f32) {
        // What is under them goes with them: leftwards comes what is right.
        let f = self.map_finer();
        self.map_go(vec2(-dx / WAY.0, -dy / WAY.1) * f, false, true);
    }

    fn map_finer(&mut self) -> f32 {
        let Some((s, l)) = self.grid_mut() else { return 1.0 };
        let g = s.grid.as_ref().expect("grid");
        if g.carry.is_some() { 1.0 } else { g.sight(&s.cards, g.view, l.area).map_or(1.0, |s| finer(s.k)) }
    }

    /// Something on the screen itself goes with a finger: logical px.
    pub(super) fn map_pull(&mut self, dx: f32, dy: f32, wheel: bool) {
        if wheel {
            let f = self.map_finer();
            return self.map_go(vec2(-dx / SCROLL.0, -dy / SCROLL.1) * f, true, false);
        }
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_ref().expect("grid");
        let Some(k) = g.sight(&s.cards, g.view, l.area).map(|s| s.k) else { return };
        let d = vec2(-dx, -dy) / k / g.cell(g.view);
        self.map_go(d, false, true);
    }

    /// They are off: it goes on a little.
    pub(super) fn map_rest(&mut self) {
        let Some((s, l)) = self.grid_mut() else { return };
        let Some(g) = &mut s.grid else { return };
        let f = g.sight(&s.cards, g.view, l.area).map_or(1.0, |s| finer(s.k));
        g.pace = None;
        let Some(mut gl) = g.glide.take() else { return };
        if gl.last.elapsed() < Duration::from_millis(80) {
            gl.by += gl.v * FLICK;
        }
        g.brushed = g.mouse;
        let p = g.gone(&s.cards, &gl).0;
        // A short one is enough for the next window that way.
        let next = gl.first.filter(|_| (gl.by / g.cell(g.view)).length() >= MEANT * f).and_then(|i| g.beside(&s.cards, i, gl.by));
        let near = g.nearest(&s.cards, g.view, p);
        if let Some(i) = near.filter(|n| Some(*n) != gl.first).or(next).or(near) {
            g.focus = Spot::Win(i);
            g.aim_at(&s.cards, i);
        }
    }

    /// Fingers apart make it bigger, and go on down to the window chosen;
    /// together again smaller, till all of it is in sight.
    pub(super) fn map_zoom(&mut self, scale: f32) {
        let Some((s, l)) = self.grid_mut() else { return };
        let Some(g) = &mut s.grid else { return };
        if s.phase != Phase::Browsing || !g.is_map() || g.carry.is_some() || g.drag.is_some() || s.throw.is_some() {
            return;
        }
        s.by = By::Fingers;
        g.brushed = g.mouse;
        if let Some(gl) = g.glide.take() {
            g.aim.insert(g.view, gl.from + gl.by);
        }
        let least = g.least(&s.cards, l.area);
        let now = Instant::now();
        if g.squeeze.is_none() {
            let Some(at) = g.sight(&s.cards, g.view, l.area) else { return };
            let on = match g.focus {
                Spot::Win(i) => g.on_plane(&s.cards[i]).map(|r| (r.center(), at.on(r).center())),
                _ => None,
            };
            g.squeeze = Some(Squeeze { k: at.k, whole: at.k <= least * 1.04, on, scale: 1.0, v: 0.0, last: now });
        }
        let sq = g.squeeze.as_mut().expect("just made");
        let dt = now.duration_since(sq.last).as_secs_f32();
        if dt > 0.0005 {
            sq.v += ((scale - sq.scale) / dt - sq.v) * (dt / 0.04).min(1.0);
            (sq.last, sq.scale) = (now, scale);
        }
        g.pinched = sq.whole && scale < CLOSER;
        let (k, q) = sq.at(scale, least);
        if let Some((c, p)) = sq.on {
            // The window held comes to the middle as it grows.
            let mid = l.area.center();
            let t = if MOST > sq.k * 1.01 { ((k / sq.k).ln() / (MOST / sq.k).ln()).clamp(0.0, 1.0) } else { 0.0 };
            g.aim.insert(g.view, c - (p.lerp(mid, t) - mid) / k);
        }
        g.zoom.insert(g.view, k);
        if g.spread.is_none() {
            if q <= 0.0 {
                return;
            }
            g.dive = match g.focus {
                Spot::Win(i) => g.dive_to(&s.cards[i]),
                _ => None,
            };
        }
        let v = g.spread.map_or(0.0, |s| s.v);
        let was = g.spread.map_or(0.0, |s| s.q);
        g.spread = Some(Spread { q, v: v * 0.6 + (q - was) * 0.4, on: true });
    }

    /// Let go: there it is, or it was not meant.
    pub(super) fn map_zoomed(&mut self) -> bool {
        let Some(s) = &mut self.shown else { return false };
        let Some(g) = &mut s.grid else { return false };
        if std::mem::take(&mut g.pinched) {
            // As it was opened, once more: back.
            self.grid_cancel();
            return true;
        }
        let Some(sq) = g.squeeze.take() else { return false };
        let flung = sq.v >= FLUNG.0 && sq.scale >= FLUNG.1 && sq.last.elapsed() < Duration::from_millis(80);
        let there = g.spread.as_mut().filter(|s| s.on).is_some_and(|sp| {
            sp.on = false;
            sp.q + sp.v * 6.0 >= crate::swipes::ENOUGH
        });
        if !there && !(flung && matches!(g.focus, Spot::Win(_))) {
            return true;
        }
        let (ws, win) = match g.focus {
            Spot::Win(i) => (s.cards[i].ws, Some(i)),
            _ => (g.view, None),
        };
        self.grid_leave(ws, win, false);
        true
    }

    /// Dropped by a finger or the mouse; false: that is no map.
    /// `off`: from the window's middle to where it is held.
    pub(super) fn map_drop(&mut self, i: usize, at: (f32, f32), off: (f32, f32)) -> bool {
        let Some((s, l)) = self.grid_mut() else { return false };
        let Some(to) = s.grid.as_ref().expect("grid").corner(&s.cards, i, at, off, l.area) else { return false };
        self.map_put(i, to);
        true
    }

    pub(super) fn map_put(&mut self, i: usize, to: egui::Pos2) {
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        let told = g.put(&mut s.cards, i, to);
        (g.carry, g.target) = (None, None);
        g.prune(&s.cards);
        g.focus = Spot::Win(i);
        g.aim_at(&s.cards, i);
        if let Some(r) = told {
            let _ = self.reply.send(r);
            crate::sfx::play(crate::sfx::Sound::Activate);
        }
    }

    /// The edges held are let go.
    pub(super) fn map_sized(&mut self, i: usize, e: Edges, by: egui::Vec2) {
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_mut().expect("grid");
        let Some(k) = g.sight(&s.cards, g.view, l.area).map(|s| s.k) else { return };
        let Some(to) = g.edges_to(&s.cards, i, e, by, k) else { return };
        let ws = g.view;
        if let Some(p) = g.parting.take().filter(|p| p.ws == ws) {
            g.laid(&mut s.cards, ws, &p.all, None);
        }
        let told = Reply::Size { address: s.cards[i].address.clone(), ws, to, reach: DRAW / k, done: true };
        let _ = self.reply.send(told);
    }

    /// A step of the wheel (over `at`) or of a key; 0: as it is by itself.
    pub(super) fn map_notch(&mut self, steps: f32, at: Option<(f32, f32)>) {
        let Some((s, l)) = self.grid_mut() else { return };
        let Some(g) = &mut s.grid else { return };
        if s.phase != Phase::Browsing || !g.is_map() || matches!(g.drag.as_ref().map(|d| d.kind), Some(GKind::Size(..))) {
            return;
        }
        (g.glide, g.squeeze) = (None, None);
        if steps == 0.0 {
            g.zoom.remove(&g.view);
            if let Spot::Win(i) = g.focus {
                g.aim_at(&s.cards, i);
            }
            return;
        }
        g.zoom_by(&s.cards, NOTCH.powf(steps), at.map(|p| pos2(p.0, p.1)), l.area);
    }

    /// The wheel by so many notches (parts of one too), towards the hand
    /// nearer: over the pointer, or with the map in the hand about the
    /// window chosen, and then from the biggest on down to it.
    pub(super) fn map_wheel(&mut self, by: f32, at: (f32, f32)) {
        let hand = self.hand;
        if !hand {
            return self.map_notch_by(by, Some(at));
        }
        let mut turn = std::mem::take(&mut self.turn);
        let Some((s, l)) = self.grid_mut() else { return };
        let Some(g) = &mut s.grid else { return };
        if by == 0.0 || s.phase != Phase::Browsing || !g.is_map() || g.drag.is_some() || g.carry.is_some() || s.throw.is_some() {
            self.turn = turn;
            return;
        }
        s.by = By::Fingers;
        g.brushed = g.mouse;
        let most = g.sight(&s.cards, g.view, l.area).is_none_or(|at| at.k >= MOST * 0.99);
        let down = turn.on(by, most, Instant::now());
        let to = match g.focus {
            Spot::Win(i) if down => Some((s.cards[i].ws, i)),
            _ => None,
        };
        self.turn = turn;
        match to {
            Some((ws, i)) => self.grid_leave(ws, Some(i), false),
            None => self.map_notch_by(by, None),
        }
    }

    fn map_notch_by(&mut self, by: f32, at: Option<(f32, f32)>) {
        // (0 is another thing there.)
        if by != 0.0 {
            self.map_notch(by, at);
        }
    }

    /// Is the mouse over the map, not over the desks' row?
    pub(super) fn over_map(&mut self, y: f32) -> bool {
        self.grid_mut().is_some_and(|(s, l)| s.grid.as_ref().is_some_and(grid::Grid::is_map) && l.row.first().is_none_or(|r| y < r.1.top() - 6.0))
    }

    /// Free or sticky, the other one now.
    pub(super) fn map_mode(&mut self) {
        let Some(g) = self.shown.as_mut().and_then(|s| s.grid.as_mut()) else { return };
        if !g.is_map() || g.drag.is_some() || g.carry.is_some() {
            return;
        }
        g.sticky = !g.sticky;
        let _ = self.reply.send(Reply::Mode(g.sticky));
        crate::sfx::play(crate::sfx::Sound::Activate);
    }
}

/// The wheel at the biggest: only a new turn of it, a whole notch, goes down
/// to the window. One that spins freely stops there.
#[derive(Default)]
pub(super) struct Turn {
    last: Option<Instant>,
    new: bool,
    far: f32,
}

impl Turn {
    const REST: Duration = Duration::from_millis(250);

    fn on(&mut self, by: f32, most: bool, now: Instant) -> bool {
        let rested = self.last.is_none_or(|t| now.duration_since(t) > Self::REST);
        self.last = Some(now);
        if by <= 0.0 || !most {
            (self.new, self.far) = (false, 0.0);
            return false;
        }
        if rested {
            (self.new, self.far) = (true, 0.0);
        }
        self.far += by;
        self.new && self.far > 0.99 && {
            self.new = false;
            true
        }
    }
}

/// The button that tells how the windows lie, at the top right of the map.
pub(super) fn mode_box(area: Rect, z: f32) -> Rect {
    Rect::from_min_size(pos2(area.right() - 132.0 * z, area.top() - 4.0 * z), vec2(132.0, 28.0) * z)
}

/// How far down to the window the fingers have it (1: there), how fast that
/// goes, and whether they are still on.
#[derive(Clone, Copy)]
pub(super) struct Spread {
    pub q: f32,
    v: f32,
    pub on: bool,
}

impl Glide {
    pub fn over(&self) -> bool {
        self.wheel && self.last.elapsed() > STOPPED
    }
}

/// The corners of one so high on it (points).
pub(super) fn round_of(h: f32) -> f32 {
    (h * 0.05).clamp(2.0, 10.0)
}

/// Where a window's name stands on it: small, along the bottom.
pub(super) fn label(ui: &egui::Ui, card: &Card, r: Rect, icon: Option<&egui::TextureHandle>, named: bool, a: f32) {
    let p = ui.painter();
    let ic = (r.height() * 0.22).clamp(10.0, ICON);
    if a <= 0.0 || r.width() < ic + 8.0 || r.height() < ic + 8.0 {
        return;
    }
    let white = Color32::from_white_alpha((255.0 * a) as u8);
    let mut wide = 0.0;
    let galley = (named || icon.is_none()).then(|| {
        let name = if card.title.is_empty() { &card.class } else { &card.title };
        let mut job = egui::text::LayoutJob::single_section(name.clone(), egui::TextFormat::simple(FontId::proportional(13.0), white));
        let max_width = (r.width() - ic - 28.0).max(10.0);
        job.wrap = egui::text::TextWrapping { max_width, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        p.layout_job(job)
    });
    if let Some(g) = &galley {
        wide = g.size().x + 8.0;
    }
    let pad = 4.0;
    let has = if icon.is_some() { ic } else { 0.0 };
    let pill = Rect::from_min_size(pos2(r.left() + 6.0, r.bottom() - 6.0 - ic - pad * 2.0), vec2(has + wide + pad * 2.0, ic + pad * 2.0));
    if !r.contains_rect(pill) {
        return;
    }
    p.rect_filled(pill, 7.0, Color32::from_rgba_unmultiplied(16, 16, 22, (190.0 * a) as u8));
    if let Some(t) = icon {
        let at = Rect::from_min_size(pill.min + vec2(pad, pad), vec2(ic, ic));
        p.image(t.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), white);
    }
    if let Some(g) = galley {
        p.galley(pos2(pill.left() + pad + has + 4.0, pill.center().y - g.size().y / 2.0), g, white);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wheel_spinning_freely_stops_at_the_biggest() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut t = Turn::default();
        // Came to the biggest and spins on, slower and slower.
        assert!(!t.on(1.0, false, at(0)));
        assert!((1..100).all(|i| !t.on(0.25, true, at(i * 10))));
        assert!([1300, 1650, 2050, 2600, 3300].iter().all(|ms| !t.on(0.125, true, at(*ms))));
        // Then a notch, in parts or whole.
        assert!((0..7).all(|i| !t.on(0.125, true, at(4000 + i * 5))));
        assert!(t.on(0.125, true, at(4040)));
        assert!(t.on(1.0, true, at(5000)));
        assert!(!t.on(-1.0, true, at(6000)));
    }

    const TOLD: &str = "cam 1 990.0 0.0\nroom 1 10.0 50.0 980.0 540.0 10.0\ntile 1 10.0 50.0 980.0 540.0 0xa\ntile 1 1000.0 50.0 980.0 540.0 0xb\naway 1 3000.0 20.0 0xc\ncam 2 0.0 0.0\n";

    #[test]
    fn right_at_the_full_one() {
        let mut p = read(&format!("{TOLD}full 1 1000.0 50.0 485.0 540.0 0xb\n"));
        let p = p.remove(&1).unwrap();
        assert!(p.full.contains("0xb") && !p.full.contains("0xa") && p.tiles.len() == 2);
        let (mut g, cards) = made();
        g.planes.insert(1, p);
        let to = g.planes[&1].tiles["0xb"].at;
        let i = cards.iter().position(|c| c.address == "0xb").unwrap();
        assert_eq!(g.dive_to(&cards[i]), Some((1, to.0, to.1)));
    }

    fn card(ws: i64, a: &str, at: (f32, f32), size: (f32, f32), floating: bool) -> Card {
        Card {
            ws,
            address: a.into(),
            class: a.into(),
            title: String::new(),
            launcher: false,
            fullscreen: false,
            windows: vec![Win { stable_id: a.into(), at, size }],
            one: true,
            floating,
            top: floating,
        }
    }

    fn made() -> (grid::Grid, Vec<Card>) {
        // The screen looks at the second one.
        let cards = vec![card(1, "0xa", (-980.0, 50.0), (980.0, 540.0), false), card(1, "0xb", (10.0, 50.0), (980.0, 540.0), false)];
        let mons = vec![DeskMon { name: "A".into(), label: String::new(), screen: (1000.0, 600.0), game: false, active: 1 }];
        let open = GridOpen { cur: 1, taken: vec![1], mons, on: HashMap::from([(1, 0)]), empty: vec![], tidy: true, canvas: true, sticky: false, planes: read(TOLD) };
        (grid::Grid::new(&cards, open, Some(1)), cards)
    }

    fn area() -> Rect {
        Rect::from_min_size(pos2(50.0, 50.0), vec2(900.0, 400.0))
    }

    #[test]
    fn as_told() {
        let all = read(TOLD);
        // The second was never laid out: no map of it.
        assert_eq!(all.len(), 1);
        let p = &all[&1];
        assert_eq!((p.cam, p.room, p.gap), ((990.0, 0.0), (10.0, 50.0, 980.0, 540.0), 10.0));
        assert_eq!(p.tiles["0xb"], Tile { at: (1000.0, 50.0), size: (980.0, 540.0) });
        assert_eq!(p.away["0xc"], (3000.0, 20.0));
        let q = parted("0xa 1.0 2.0 30.0 40.0;0xb -5.5 0.0 10.0 10.0");
        assert_eq!((q.len(), q["0xb"].min.x, q["0xa"].width()), (2, -5.5, 30.0));
        assert!(parted("").is_empty());
    }

    #[test]
    fn all_in_sight() {
        let (g, cards) = made();
        let on = g.map_cards(&cards, 1, &[0, 1], area()).unwrap();
        assert!(on.iter().all(|(_, r)| area().expand(0.1).contains_rect(*r)));
        // Side by side as they are, on one line.
        assert!(on[0].1.right() < on[1].1.left() && (on[0].1.top() - on[1].1.top()).abs() < 0.01);
        let s = g.sight(&cards, 1, area()).unwrap();
        let p = pos2(1234.0, 56.0);
        assert!(s.back(s.on(Rect::from_min_size(p, vec2(0.0, 0.0))).min).distance(p) < 0.01);
        // Too many to fit: the one aimed at is in sight.
        let s = sight(Rect::from_min_size(pos2(0.0, 0.0), vec2(40000.0, 600.0)), pos2(39500.0, 300.0), area(), 0.1);
        assert!(s.k == 0.1 && area().contains_rect(s.on(Rect::from_min_size(pos2(39000.0, 0.0), vec2(1000.0, 600.0)))));
    }

    /// Many in a row.
    fn many() -> (grid::Grid, Vec<Card>) {
        let (mut g, _) = made();
        let cards: Vec<Card> = (0..30).map(|i| card(1, &format!("0x{i}"), (10.0 + 990.0 * i as f32, 50.0), (980.0, 540.0), false)).collect();
        g.focus = Spot::Win(4);
        g.aim_at(&cards, 4);
        (g, cards)
    }

    #[test]
    fn a_size_to_tell_them_by() {
        // Two fit, and are as big as they can be.
        let (g, cards) = made();
        assert_eq!(g.sight(&cards, 1, area()).unwrap().k, g.least(&cards, area()));
        // Thirty would be specks: some of them, the chosen one in the middle.
        let (mut g, cards) = many();
        let s = g.sight(&cards, 1, area()).unwrap();
        assert!((s.k * 540.0 / area().height() - EASY).abs() < 0.001 && g.least(&cards, area()) < s.k / 2.0);
        assert!((s.on(g.on_plane(&cards[4]).unwrap()).center().x - area().center().x).abs() < 0.5);
        // Smaller till all are in sight, no further; bigger to the most.
        g.zoom_by(&cards, 0.01, None, area());
        assert!(g.map_cards(&cards, 1, &[0, 29], area()).unwrap().iter().all(|c| area().expand(0.5).contains_rect(c.1)));
        g.zoom_by(&cards, 100.0, None, area());
        assert_eq!(g.sight(&cards, 1, area()).unwrap().k, MOST);
        // By the wheel: what is under the mouse stays there.
        g.zoom.clear();
        let p = pos2(300.0, 250.0);
        let was = g.sight(&cards, 1, area()).unwrap().back(p);
        g.zoom_by(&cards, 1.5, Some(p), area());
        assert!((g.sight(&cards, 1, area()).unwrap().back(p).x - was.x).abs() < 0.5);
    }

    #[test]
    fn parted_fingers() {
        let sq = |k| Squeeze { k, whole: false, on: None, scale: 1.0, v: 0.0, last: Instant::now() };
        // As big as it gets: down to the window from the first.
        let (k, q) = sq(MOST).at(1.4, 0.1);
        assert!(k == MOST && (q - 0.5).abs() < 0.001);
        // Small: it grows first.
        assert_eq!(sq(MOST / 4.0).at(1.4, 0.1).1, 0.0);
        assert_eq!(sq(MOST / 4.0).at(2.0, 0.1), (MOST, 0.0));
        assert_eq!(sq(0.2).at(0.5, 0.1).0, 0.1);
    }

    #[test]
    fn its_frame() {
        let (mut g, cards) = made();
        let on = |g: &mut grid::Grid| for (i, r) in g.map_cards(&cards, 1, &[0, 1], area()).unwrap() { g.shown.insert(cards[i].address.clone(), r); };
        on(&mut g);
        g.follow(&cards);
        assert_eq!(g.ring_at(), Some(g.shown["0xb"]));
        // The other one chosen: on its way there, then right about it.
        g.focus = Spot::Win(0);
        g.follow(&cards);
        assert!(g.ring_at().unwrap().center().x > g.shown["0xa"].center().x);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(g.ring_at(), Some(g.shown["0xa"]));
        // The screen looks at the second: that window's own size.
        assert_eq!(g.looks(&cards, area()), Some(g.shown["0xb"]));
        g.focus = Spot::Win(1);
        assert_eq!(g.looks(&cards, area()), None);
    }

    #[test]
    fn down_to_a_window() {
        let (mut g, mut cards) = made();
        assert_eq!(g.dive_to(&cards[0]), Some((1, 0.0, 0.0)));
        g.dive = g.dive_to(&cards[0]);
        assert!(g.moves());
        assert_eq!(g.place(&cards[0]).unwrap().min, pos2(10.0, 50.0));
        assert_eq!(g.place(&cards[1]).unwrap().min, pos2(1000.0, 50.0));
        // One that is all in sight: nowhere. A little past the edge: as little.
        cards.push(card(1, "0xs", (300.0, 60.0), (200.0, 200.0), true));
        assert_eq!(g.dive_to(&cards[2]), Some((1, 990.0, 0.0)));
        cards[2].windows[0].at.0 = 850.0;
        assert_eq!(g.dive_to(&cards[2]), Some((1, 1050.0, 0.0)));
    }

    #[test]
    fn put_down() {
        let (mut g, mut cards) = made();
        // Carried by the keys: past the next one, then on by its own size.
        g.carry = Some(0);
        g.carry_to(&cards, 0);
        assert_eq!(g.target, Some(pos2(10.0, 50.0)));
        g.carry_by(&cards, 1, 0);
        assert_eq!(g.target, Some(pos2(1990.0, 50.0)));
        g.carry_by(&cards, 0, 1);
        assert_eq!(g.target, Some(pos2(1990.0, 600.0)));
        // Asked once, not again for the same place.
        assert!(matches!(g.ask(&cards, area(), false), Some(Reply::Try { ws: 1, at: (1990.0, 600.0), .. })));
        assert!(g.ask(&cards, area(), false).is_none());
        g.parted(1, "0xa", parted("0xa 1000.0 600.0 980.0 540.0;0xb 1020.0 50.0 980.0 540.0"));
        assert!(g.slot(&cards, area()).is_some());
        // The others lie as they were told to at once.
        let Some(Reply::Put { ws: 1, at, .. }) = g.put(&mut cards, 0, pos2(1990.0, 600.0)) else { panic!() };
        assert_eq!(at, (1990.0, 600.0));
        assert_eq!((g.on_plane(&cards[0]).unwrap().min, g.on_plane(&cards[1]).unwrap().min), (pos2(1000.0, 600.0), pos2(1020.0, 50.0)));
        // A floating one just there, no tile.
        cards.push(card(1, "0xf", (100.0, 30.0), (100.0, 100.0), true));
        g.put(&mut cards, 2, pos2(5.0, 6.0));
        assert_eq!(g.on_plane(&cards[2]).unwrap().min, pos2(5.0, 6.0));
        assert!(!g.planes[&1].tiles.contains_key("0xf"));
    }

    #[test]
    fn by_its_edges() {
        let (mut g, cards) = made();
        for (i, r) in g.map_cards(&cards, 1, &[0, 1], area()).unwrap() {
            g.shown.insert(cards[i].address.clone(), r);
        }
        let r = g.shown["0xb"];
        assert_eq!(g.edges_at(&cards, (r.right() + 1.0, r.center().y), 1.0), Some((1, [false, false, true, false])));
        assert_eq!(g.edges_at(&cards, (r.right() - 1.0, r.bottom() - 6.0), 1.0), Some((1, [false, false, true, true])));
        assert_eq!(g.edges_at(&cards, (r.center().x, r.center().y), 1.0), None);
        let to = g.edges_to(&cards, 1, [false, false, true, true], vec2(-10.0, 5.0), 0.5).unwrap();
        assert_eq!(to, [None, None, Some(1960.0), Some(600.0)]);
    }

    #[test]
    fn nearest_and_past_the_end() {
        let (g, cards) = made();
        assert_eq!(g.nearest(&cards, 1, pos2(500.0, 300.0)), Some(0));
        assert_eq!(g.looked_at(&cards, 1), Some(1));
        // Leftwards from the second is the first, nothing past it or below.
        assert_eq!(g.beside(&cards, 1, vec2(-90.0, 20.0)), Some(0));
        assert_eq!((g.beside(&cards, 0, vec2(-90.0, 0.0)), g.beside(&cards, 1, vec2(0.0, 50.0))), (None, None));
        let gl = Glide { c: pos2(1000.0, 300.0), from: pos2(1490.0, 300.0), by: vec2(900.0, 0.0), v: egui::Vec2::ZERO, first: Some(1), last: Instant::now(), wheel: false };
        let (p, moved, over) = g.gone(&cards, &gl);
        assert_eq!((p.x, over.x), (1490.0, 0.9));
        assert!((moved.x - 300.0).abs() < 0.01);
    }
}
