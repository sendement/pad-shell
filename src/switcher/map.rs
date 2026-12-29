//! The map of a canvas (hypr/shell/canvas.lua): the task view's desk seen
//! from far above, its windows small but where they are. The fingers go over
//! it, a window is put down elsewhere, and the chosen one grows to the screen.

use super::grid::Spot;
use super::*;

/// A canvas's plane, in logical px of it: the cell the desk began with is at
/// 0, 0.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plane {
    /// Where the screen looks: its top left corner.
    pub cam: (f32, f32),
    /// What of a cell windows have: left, top, width, height.
    pub room: (f32, f32, f32, f32),
    /// The tiles, by window address.
    pub tiles: HashMap<String, Tile>,
    /// Floating windows put away for another monitor's sake: where they
    /// belong, from the corner of all the monitors.
    pub away: HashMap<String, (f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tile {
    pub cell: (i32, i32),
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
            ("area", 6) => p.room = (n(2), n(3), n(4), n(5)),
            ("tile", 9) => {
                p.tiles.insert(v[8].to_owned(), Tile { cell: (n(2) as i32, n(3) as i32), at: (n(4), n(5)), size: (n(6), n(7)) });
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
const LEAST: f32 = 0.1;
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

/// All of `all` within `area`, as big as it can be; what does not fit goes
/// along with `aim`.
fn sight(all: Rect, aim: egui::Pos2, area: Rect, most: f32) -> Sight {
    let k = (area.width() / all.width().max(1.0)).min(area.height() / all.height().max(1.0)).clamp(LEAST, most);
    let half = area.size() / k / 2.0;
    let mid = |lo: f32, hi: f32, half: f32, at: f32| if hi - lo <= half * 2.0 + 0.5 { (lo + hi) / 2.0 } else { at.clamp(lo + half, hi - half) };
    let c = pos2(mid(all.min.x, all.max.x, half.x, aim.x), mid(all.min.y, all.max.y, half.y, aim.y));
    Sight { k, c, mid: area.center() }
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

    /// The size of a cell of this desk.
    fn cell(&self, ws: i64) -> egui::Vec2 {
        self.mons.get(self.mon_of(ws)).map_or(vec2(1.0, 1.0), |m| vec2(m.screen.0.max(1.0), m.screen.1.max(1.0)))
    }

    /// Where a window is on its plane.
    fn on_plane(&self, card: &Card) -> Option<Rect> {
        let cam = self.plane(card.ws)?.cam;
        Some(grid::place(card)?.translate(vec2(cam.0, cam.1)))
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

    /// Where the screen goes for a window: canvas.lua does it the same way.
    pub fn dive_to(&self, card: &Card) -> Option<(i64, f32, f32)> {
        let (p, cell) = (self.plane(card.ws)?, self.cell(card.ws));
        if let Some(t) = p.tiles.get(&card.address) {
            return Some((card.ws, t.cell.0 as f32 * cell.x, t.cell.1 as f32 * cell.y));
        }
        let r = self.on_plane(card)?;
        let seen = r.intersect(Rect::from_min_size(pos2(p.cam.0, p.cam.1), cell));
        if seen.is_positive() && seen.area() >= r.area() / 2.0 {
            return Some((card.ws, p.cam.0, p.cam.1));
        }
        let c = r.center();
        Some((card.ws, (c.x / cell.x).floor() * cell.x, (c.y / cell.y).floor() * cell.y))
    }

    /// Cell `c` on the plane, all of it.
    fn cell_rect(&self, ws: i64, c: (i32, i32)) -> Rect {
        let s = self.cell(ws);
        Rect::from_min_size(pos2(c.0 as f32 * s.x, c.1 as f32 * s.y), s)
    }

    /// The room windows have in it.
    fn room(&self, ws: i64, c: (i32, i32)) -> Rect {
        let r = self.plane(ws).map_or((0.0, 0.0, 1.0, 1.0), |p| p.room);
        Rect::from_min_size(self.cell_rect(ws, c).min + vec2(r.0, r.1), vec2(r.2, r.3))
    }

    fn cell_at(&self, ws: i64, p: egui::Pos2) -> (i32, i32) {
        let s = self.cell(ws);
        ((p.x / s.x).floor() as i32, (p.y / s.y).floor() as i32)
    }

    /// The cell a window is in, a floating one by its middle.
    pub fn cell_of(&self, card: &Card) -> Option<(i32, i32)> {
        match self.plane(card.ws)?.tiles.get(&card.address) {
            Some(t) => Some(t.cell),
            None => Some(self.cell_at(card.ws, self.on_plane(card)?.center())),
        }
    }

    /// First and last of the cells with something in them.
    fn span(&self, cards: &[Card], ws: i64) -> Option<((i32, i32), (i32, i32))> {
        let mut all = cards.iter().filter(|c| c.ws == ws).filter_map(|c| self.cell_of(c));
        let first = all.next()?;
        Some(all.fold((first, first), |(a, b), c| ((a.0.min(c.0), a.1.min(c.1)), (b.0.max(c.0), b.1.max(c.1)))))
    }

    /// `c`, but no further than a cell past the windows.
    fn near(&self, cards: &[Card], ws: i64, c: (i32, i32)) -> (i32, i32) {
        let (a, b) = self.span(cards, ws).unwrap_or_default();
        (c.0.clamp(a.0 - 1, b.0 + 1), c.1.clamp(a.1 - 1, b.1 + 1))
    }

    /// A free cell by the one the screen looks at: to the right rather than
    /// below, then to the left, then above.
    pub fn free_cell(&self, cards: &[Card], ws: i64) -> Option<(i32, i32)> {
        let cam = self.plane(ws)?.cam;
        let at = self.cell_at(ws, pos2(cam.0, cam.1) + self.cell(ws) / 2.0);
        let taken: Vec<(i32, i32)> = cards.iter().filter(|c| c.ws == ws).filter_map(|c| self.cell_of(c)).collect();
        let round = (-8..=8).flat_map(|y| (-8..=8).map(move |x: i32| (x, y)));
        round
            .filter(|d| !taken.contains(&(at.0 + d.0, at.1 + d.1)))
            .min_by_key(|&(x, y): &(i32, i32)| {
                let side = if y == 0 && x > 0 { 0 } else if x == 0 && y > 0 { 1 } else if y == 0 { 2 } else if x == 0 { 3 } else { 4 };
                (x.abs().max(y.abs()), (x.abs() + y.abs()) * 10 + side)
            })
            .map(|d| (at.0 + d.0, at.1 + d.1))
    }

    /// Is a window of the map on its way to another place?
    fn moving(&self) -> bool {
        self.carry.is_some() || matches!(self.drag.as_ref().map(|d| d.kind), Some(grid::GKind::Carry(..)))
    }

    pub fn sight(&self, cards: &[Card], ws: i64, area: Rect) -> Option<Sight> {
        let p = self.plane(ws)?;
        let cell = self.cell(ws);
        let screen = Rect::from_min_size(pos2(p.cam.0, p.cam.1), cell);
        let mut all = screen;
        for c in cards.iter().filter(|c| c.ws == ws) {
            let tile = p.tiles.get(&c.address).map(|t| self.cell_rect(ws, t.cell));
            all = all.union(tile.or_else(|| self.on_plane(c)).unwrap_or(screen));
        }
        // Room to put it down past the others.
        if ws == self.view && self.moving() {
            all = all.expand2(cell);
        }
        let aim = self.aim.get(&ws).copied().unwrap_or(screen.center());
        let mut s = sight(all, aim, area, MOST);
        if let Some(g) = self.glide.as_ref().filter(|_| ws == self.view) {
            s.c = g.c + self.gone(cards, g).1;
        }
        Some(s)
    }

    /// The point of the plane the fingers have come to, how far the plane has
    /// moved with them (past the ends it gives, but less), and how far past
    /// they are, in cells.
    fn gone(&self, cards: &[Card], g: &Glide) -> (egui::Pos2, egui::Vec2, egui::Vec2) {
        let cell = self.cell(self.view);
        let (a, b) = self.span(cards, self.view).unwrap_or_default();
        let (a, b) = (self.cell_rect(self.view, a).center(), self.cell_rect(self.view, b).center());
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

    /// The part of the screen windows have now, on the screen: a frame about
    /// it, unless the chosen window is there and has its own.
    pub fn looks(&self, cards: &[Card], area: Rect) -> Option<Rect> {
        let (p, s) = (self.plane(self.view)?, self.sight(cards, self.view, area)?);
        let on = self.room(self.view, (0, 0)).translate(vec2(p.cam.0, p.cam.1));
        if let Spot::Win(i) = self.focus
            && self.on_plane(&cards[i]).is_some_and(|r| on.contains(r.center()))
        {
            return None;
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
        let mut out: Vec<(usize, Rect)> = list.iter().filter_map(|&i| Some((i, s.on(self.on_plane(&cards[i])?)))).collect();
        out.sort_by_key(|(i, _)| cards[*i].top);
        Some(out)
    }

    /// The cell a window would be put down in: on the screen.
    pub fn landing_cell(&self, cards: &[Card], area: Rect) -> Option<Rect> {
        let c = match (&self.drag, self.target) {
            (Some(d), _) if matches!(d.kind, grid::GKind::Carry(..)) => self.under(cards, area, d.at)?,
            (_, Some(t)) if self.carry.is_some() => t,
            _ => return None,
        };
        Some(self.sight(cards, self.view, area)?.on(self.room(self.view, c)))
    }

    /// The cell under a point of the screen.
    fn under(&self, cards: &[Card], area: Rect, at: (f32, f32)) -> Option<(i32, i32)> {
        let p = self.sight(cards, self.view, area)?.back(pos2(at.0, at.1));
        Some(self.near(cards, self.view, self.cell_at(self.view, p)))
    }

    /// A card carried by the buttons: over the cell it would go to.
    pub fn carried_over(&self, cards: &[Card], i: usize, area: Rect) -> Option<Rect> {
        let (t, s) = (self.target?, self.sight(cards, self.view, area)?);
        let size = grid::place(cards.get(i)?)?.size();
        let room = self.room(self.view, t);
        let size = size * (room.width() / size.x.max(1.0)).min(room.height() / size.y.max(1.0)).min(1.0);
        Some(s.on(Rect::from_center_size(room.center(), size * 0.92)))
    }

    /// From desk to desk (`d` of the row) with the window carried.
    pub fn carry_to(&mut self, cards: &[Card], d: usize) {
        let Some(&ws) = self.desks.get(d) else { return };
        self.view = ws;
        self.focus = Spot::Desk(d);
        self.target = match self.carry.and_then(|c| cards.get(c)) {
            Some(c) if c.ws == ws => self.cell_of(c),
            _ => self.free_cell(cards, ws),
        };
    }

    /// The cell a window is carried to, one that way.
    pub fn carry_by(&mut self, cards: &[Card], x: i32, y: i32) {
        if let Some(t) = self.target {
            self.target = Some(self.near(cards, self.view, (t.0 + x, t.1 + y)));
        }
    }

    /// Window `i` is put down in cell `c` of the desk shown: what to tell of
    /// it. The map has it there at once, the rest is told soon.
    pub fn put(&mut self, cards: &mut [Card], i: usize, c: (i32, i32), corner: Option<egui::Pos2>) -> Option<Reply> {
        let ws = self.view;
        let was = self.cell_of(&cards[i]);
        let tile = self.plane(cards[i].ws).is_none_or(|p| p.tiles.contains_key(&cards[i].address)) && !cards[i].floating;
        if cards[i].ws == ws && tile && was == Some(c) {
            return None;
        }
        let taken = cards.iter().enumerate().any(|(j, o)| j != i && o.ws == ws && !o.floating && self.cell_of(o) == Some(c));
        let old = self.on_plane(&cards[i]).or_else(|| grid::place(&cards[i]))?;
        let r = if tile {
            let mut r = self.room(ws, c);
            if taken {
                r.min.x = r.center().x;
            }
            r
        } else {
            // As it lay in its cell, or where it was let go.
            let from = was.map_or(pos2(0.0, 0.0), |w| self.cell_rect(cards[i].ws, w).min);
            let to = corner.unwrap_or(self.cell_rect(ws, c).min + (old.min - from));
            Rect::from_min_size(to, old.size())
        };
        let a = cards[i].address.clone();
        for p in self.planes.values_mut() {
            p.tiles.remove(&a);
        }
        let p = self.planes.get_mut(&ws)?;
        if tile {
            p.tiles.insert(a.clone(), Tile { cell: c, at: (r.min.x, r.min.y), size: (r.width(), r.height()) });
        }
        let w = cards[i].windows.first_mut()?;
        (w.at, w.size) = ((r.min.x - p.cam.0, r.min.y - p.cam.1), (r.width(), r.height()));
        cards[i].ws = ws;
        Some(Reply::Put { address: a, ws, cell: c, at: (r.min.x, r.min.y) })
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
        self.map_go(vec2(-dx / WAY.0, -dy / WAY.1), false, true);
    }

    /// Something on the screen itself goes with a finger: logical px.
    pub(super) fn map_pull(&mut self, dx: f32, dy: f32, wheel: bool) {
        if wheel {
            return self.map_go(vec2(-dx / SCROLL.0, -dy / SCROLL.1), true, false);
        }
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_ref().expect("grid");
        let Some(k) = g.sight(&s.cards, g.view, l.area).map(|s| s.k) else { return };
        let d = vec2(-dx, -dy) / k / g.cell(g.view);
        self.map_go(d, false, true);
    }

    /// They are off: it goes on a little.
    pub(super) fn map_rest(&mut self) {
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        g.pace = None;
        let Some(mut gl) = g.glide.take() else { return };
        if gl.last.elapsed() < Duration::from_millis(80) {
            gl.by += gl.v * FLICK;
        }
        g.brushed = g.mouse;
        let p = g.gone(&s.cards, &gl).0;
        // A short one is enough for the next window that way.
        let next = gl.first.filter(|_| (gl.by / g.cell(g.view)).length() >= MEANT).and_then(|i| g.beside(&s.cards, i, gl.by));
        let near = g.nearest(&s.cards, g.view, p);
        if let Some(i) = near.filter(|n| Some(*n) != gl.first).or(next).or(near) {
            g.focus = Spot::Win(i);
            g.aim_at(&s.cards, i);
        }
    }

    /// Fingers apart: down to the window chosen, as far as they are.
    pub(super) fn map_zoom(&mut self, scale: f32) {
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        if s.phase != Phase::Browsing || g.carry.is_some() || g.drag.is_some() || s.throw.is_some() {
            return;
        }
        s.by = By::Fingers;
        g.brushed = g.mouse;
        g.pinched = scale < CLOSER;
        let q = ((scale - 1.0) / APART).clamp(0.0, 1.0);
        if g.spread.is_none() {
            if q <= 0.0 {
                return;
            }
            if let Some(gl) = g.glide.take() {
                g.aim.insert(g.view, gl.from + gl.by);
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
        let Some(sp) = g.spread.as_mut().filter(|s| s.on) else { return false };
        sp.on = false;
        if sp.q + sp.v * 6.0 < crate::swipes::ENOUGH {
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
        let g = s.grid.as_ref().expect("grid");
        let (Some(sight), Some(c)) = (g.sight(&s.cards, g.view, l.area), g.under(&s.cards, l.area, at)) else { return false };
        // By the hand, not by the card, which is still on its way after it.
        let corner = grid::place(&s.cards[i]).map(|p| {
            let mid = g.held(at, off, p.size() * sight.k);
            sight.back(mid) - p.size() / 2.0
        });
        self.map_put(i, c, corner);
        true
    }

    pub(super) fn map_put(&mut self, i: usize, c: (i32, i32), corner: Option<egui::Pos2>) {
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        let told = g.put(&mut s.cards, i, c, corner);
        (g.carry, g.target) = (None, None);
        g.prune(&s.cards);
        g.focus = Spot::Win(i);
        g.aim_at(&s.cards, i);
        if let Some(r) = told {
            let _ = self.reply.send(r);
            crate::sfx::play(crate::sfx::Sound::Activate);
        }
    }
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

    const TOLD: &str = "cam 1 1000.0 0.0\nwin 1 0 0 0xa\narea 1 0.0 40.0 1000.0 560.0\ntile 1 0 0 10.0 50.0 980.0 540.0 0xa\ntile 1 1 0 1010.0 50.0 980.0 540.0 0xb\npart 1 0 0 1 0.5\naway 1 3000.0 20.0 0xc\ncam 2 0.0 0.0\n";

    fn card(ws: i64, a: &str, at: (f32, f32), floating: bool) -> Card {
        Card {
            ws,
            address: a.into(),
            class: a.into(),
            title: String::new(),
            launcher: false,
            fullscreen: false,
            windows: vec![Win { stable_id: a.into(), at, size: (980.0, 540.0) }],
            one: true,
            floating,
            top: floating,
        }
    }

    fn made() -> (grid::Grid, Vec<Card>) {
        // The screen looks at the second cell.
        let cards = vec![card(1, "0xa", (-990.0, 50.0), false), card(1, "0xb", (10.0, 50.0), false)];
        let mons = vec![DeskMon { name: "A".into(), label: String::new(), screen: (1000.0, 600.0), game: false, active: 1 }];
        let open = GridOpen { cur: 1, taken: vec![1], mons, on: HashMap::from([(1, 0)]), empty: vec![], tidy: true, canvas: true, planes: read(TOLD) };
        (grid::Grid::new(&cards, open, Some(1)), cards)
    }

    #[test]
    fn as_told() {
        let all = read(TOLD);
        // The second was never laid out: no map of it.
        assert_eq!(all.len(), 1);
        let p = &all[&1];
        assert_eq!((p.cam, p.room), ((1000.0, 0.0), (0.0, 40.0, 1000.0, 560.0)));
        assert_eq!(p.tiles["0xb"], Tile { cell: (1, 0), at: (1010.0, 50.0), size: (980.0, 540.0) });
        assert_eq!(p.away["0xc"], (3000.0, 20.0));
    }

    #[test]
    fn all_in_sight() {
        let (g, cards) = made();
        let area = Rect::from_min_size(pos2(50.0, 50.0), vec2(900.0, 400.0));
        let on = g.map_cards(&cards, 1, &[0, 1], area).unwrap();
        assert!(on.iter().all(|(_, r)| area.contains_rect(*r)));
        // Side by side as they are, on one line.
        assert!(on[0].1.right() < on[1].1.left() && (on[0].1.top() - on[1].1.top()).abs() < 0.01);
        let s = g.sight(&cards, 1, area).unwrap();
        let p = pos2(1234.0, 56.0);
        assert!(s.back(s.on(Rect::from_min_size(p, vec2(0.0, 0.0))).min).distance(p) < 0.01);
        // Too many to fit: the one aimed at is in sight.
        let s = sight(Rect::from_min_size(pos2(0.0, 0.0), vec2(40000.0, 600.0)), pos2(39500.0, 300.0), area, MOST);
        assert!(s.k == LEAST && area.contains_rect(s.on(Rect::from_min_size(pos2(39000.0, 0.0), vec2(1000.0, 600.0)))));
    }

    #[test]
    fn down_to_a_window() {
        let (mut g, cards) = made();
        assert_eq!(g.dive_to(&cards[0]), Some((1, 0.0, 0.0)));
        g.dive = g.dive_to(&cards[0]);
        assert!(g.moves());
        assert_eq!(g.place(&cards[0]).unwrap().min, pos2(10.0, 50.0));
        assert_eq!(g.place(&cards[1]).unwrap().min, pos2(1010.0, 50.0));
    }

    #[test]
    fn put_down() {
        let (mut g, mut cards) = made();
        assert_eq!(g.free_cell(&cards, 1), Some((2, 0)));
        assert_eq!(g.near(&cards, 1, (7, -5)), (2, -1));
        assert!(g.put(&mut cards, 0, (0, 0), None).is_none());
        let Some(Reply::Put { ws: 1, cell: (1, 1), at, .. }) = g.put(&mut cards, 0, (1, 1), None) else { panic!() };
        assert_eq!(at, (1000.0, 640.0));
        assert_eq!((g.cell_of(&cards[0]), g.cell_of(&cards[1])), (Some((1, 1)), Some((1, 0))));
        // Into one that is taken: beside what is there.
        g.put(&mut cards, 0, (1, 0), None);
        assert_eq!(cards[0].windows[0].at.0, 500.0);
        // A floating one stays as it lay in its cell.
        cards.push(card(1, "0xf", (100.0, 30.0), true));
        assert_eq!(g.cell_of(&cards[2]), Some((1, 0)));
        let Some(Reply::Put { at, .. }) = g.put(&mut cards, 2, (0, 0), None) else { panic!() };
        assert_eq!(at, (100.0, 30.0));
    }

    #[test]
    fn nearest_and_past_the_end() {
        let (g, cards) = made();
        assert_eq!(g.nearest(&cards, 1, pos2(500.0, 300.0)), Some(0));
        assert_eq!(g.looked_at(&cards, 1), Some(1));
        // Leftwards from the second is the first, nothing past it or below.
        assert_eq!(g.beside(&cards, 1, vec2(-90.0, 20.0)), Some(0));
        assert_eq!((g.beside(&cards, 0, vec2(-90.0, 0.0)), g.beside(&cards, 1, vec2(0.0, 50.0))), (None, None));
        let gl = Glide { c: pos2(1000.0, 300.0), from: pos2(1500.0, 300.0), by: vec2(900.0, 0.0), v: egui::Vec2::ZERO, first: Some(1), last: Instant::now(), wheel: false };
        let (p, moved, over) = g.gone(&cards, &gl);
        assert_eq!((p.x, over.x), (1500.0, 0.9));
        assert!((moved.x - 300.0).abs() < 0.01);
    }
}
