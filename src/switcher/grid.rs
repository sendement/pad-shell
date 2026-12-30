//! The PC profile's task view: the windows of one desk (workspace) in a
//! grid, the desks in a row below. Windows fly from their places into the
//! grid and back into their places when one is chosen; a window can be
//! closed (the launcher too: the PC profile can do without it), or carried
//! to another desk (or a new one; not the launcher, its desk is 1).

use super::*;

/// Where the focus is: a window's card, a desk in the row, or "new desk".
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Spot {
    Win(usize),
    Desk(usize),
    /// A new desk on this monitor.
    New(usize),
}

pub(super) struct Grid {
    /// The monitors, ours first, and which each desk is on.
    pub mons: Vec<DeskMon>,
    pub on: HashMap<i64, usize>,
    /// The desks in the row, by monitor: occupied workspaces, and those on
    /// screen.
    pub desks: Vec<i64>,
    /// The desk on screen when opened.
    pub cur: i64,
    /// Every workspace id in use (all monitors), for a new desk's id.
    pub taken: Vec<i64>,
    /// Desks with nothing on them, in the row all the same; without `tidy`
    /// also those left empty meanwhile.
    pub empty: Vec<i64>,
    pub tidy: bool,
    /// The canvas is on: a desk is more than its screen.
    pub canvas: bool,
    /// The desk whose windows are in the grid.
    pub view: i64,
    pub focus: Spot,
    /// Going from desk to desk with the fingers on the touchpad: where it
    /// stands among the desks, and where it comes to rest once they are off.
    pub pan: Option<(f32, Option<usize>)>,
    /// Each card as drawn (logical px), by window address.
    pub shown: HashMap<String, Rect>,
    /// Cards that came in after opening, since when (they fade in).
    pub born: HashMap<String, Instant>,
    /// X: the window being carried to a desk.
    pub carry: Option<usize>,
    pub drag: Option<GDrag>,
    pub mouse: Option<(f32, f32)>,
    pub mouse_moved: bool,
    pub hover: Option<Spot>,
    /// Going away: rects at the start, the desk, the window chosen.
    pub leave: Option<(HashMap<String, Rect>, i64, Option<usize>)>,
    /// A card's size when picked up by a finger.
    pub carried_size: Option<egui::Vec2>,
    /// The desks that are canvases (map.rs): how they lie; what does not fit
    /// goes along with this point.
    pub planes: HashMap<i64, map::Plane>,
    pub aim: HashMap<i64, egui::Pos2>,
    /// How big each is, where that was asked for.
    pub zoom: HashMap<i64, f32>,
    pub squeeze: Option<map::Squeeze>,
    pub ring: Option<map::Ring>,
    /// Fingers over the map; with a window carried, so far to the next cell.
    pub glide: Option<map::Glide>,
    pub pace: Option<egui::Vec2>,
    /// Fingers apart: so far down to the window.
    pub spread: Option<map::Spread>,
    /// The desk and where on it the screen will look once the map is gone.
    pub dive: Option<(i64, f32, f32)>,
    /// Where on its canvas a window is carried to by the buttons.
    pub target: Option<egui::Pos2>,
    /// The others make way for what is held.
    pub parting: Option<map::Parting>,
    /// The canvas's windows keep together.
    pub sticky: bool,
    /// The mouse is on these edges of a window.
    pub edge: Option<(usize, map::Edges)>,
    /// So much of the way was gone already as it left.
    pub left_at: f32,
    /// Where the mouse was as fingers were on the touchpad; those closed.
    pub brushed: Option<(f32, f32)>,
    pub pinched: bool,
    /// The screen looked at an empty place of the canvas from the first.
    pub bare: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum GKind {
    Undecided,
    /// A window card follows the finger: `.0` the card, `.1` from its
    /// centre to the finger.
    Carry(usize, (f32, f32)),
    /// The edges of a window on the map go with it.
    Size(usize, map::Edges),
    /// The map goes with the finger.
    Pull,
    /// Sideways over the grid: to the next or previous desk.
    Swipe,
    Nothing,
}

pub(super) struct GDrag {
    pub id: i32,
    pub start: (f32, f32),
    pub at: (f32, f32),
    pub since: Instant,
    pub on: Option<Spot>,
    pub edge: Option<(usize, map::Edges)>,
    pub kind: GKind,
    pub v: (f32, f32),
    pub last: Instant,
}

/// The desk row's thumbs: height, of the screen's.
const THUMB: f32 = 0.12;
/// Biggest a window is shown in the grid, of its size.
const MOST: f32 = 0.72;
const HINT: f32 = 13.0;

impl Grid {
    pub fn new(cards: &[Card], open: GridOpen, focus: Option<usize>) -> Grid {
        let GridOpen { cur, taken, mons, on, empty, tidy, canvas, sticky, planes } = open;
        let mut g = Grid {
            mons,
            on,
            desks: Vec::new(),
            cur,
            taken,
            empty,
            tidy,
            canvas,
            view: cur,
            focus: Spot::New(0),
            pan: None,
            shown: HashMap::new(),
            born: HashMap::new(),
            carry: None,
            drag: None,
            mouse: None,
            mouse_moved: false,
            hover: None,
            leave: None,
            carried_size: None,
            planes,
            aim: HashMap::new(),
            zoom: HashMap::new(),
            squeeze: None,
            ring: None,
            glide: None,
            pace: None,
            spread: None,
            dive: None,
            target: None,
            parting: None,
            sticky,
            edge: None,
            left_at: 0.0,
            brushed: None,
            pinched: false,
            bare: false,
        };
        g.bare = g.nothing_there(cards);
        g.prune(cards);
        g.focus = match focus.filter(|&i| cards[i].ws == cur) {
            Some(i) => Spot::Win(i),
            None => g.first_of(cards, cur),
        };
        if let Spot::Win(i) = g.focus {
            g.aim_at(cards, i);
        }
        // Out of their places on the screen.
        for i in g.in_view(cards) {
            if let Some(w) = cards[i].windows.first() {
                g.shown.insert(cards[i].address.clone(), Rect::from_min_size(pos2(w.at.0, w.at.1), vec2(w.size.0, w.size.1)));
            }
        }
        g
    }

    /// The monitor a desk is on.
    pub fn mon_of(&self, ws: i64) -> usize {
        self.on.get(&ws).copied().filter(|&m| m < self.mons.len()).unwrap_or(0)
    }

    /// The desk a window is to go to when dropped on `ws`: where the game
    /// profile is, each app has its own (and 1 is the launcher's).
    fn landing(&mut self, cards: &[Card], ws: i64) -> i64 {
        if ws < 0 {
            return ws;
        }
        let m = self.mon_of(ws);
        let full = ws == 1 || cards.iter().any(|c| c.ws == ws);
        if self.mons.get(m).is_some_and(|m| m.game) && full { self.new_on(m) } else { ws }
    }

    /// A new desk on monitor `m`.
    fn new_on(&mut self, m: usize) -> i64 {
        let ws = self.free(m);
        self.on.insert(ws, m);
        ws
    }

    /// The desks with windows, and those on screen; in order.
    pub fn prune(&mut self, cards: &[Card]) {
        let mut d: Vec<i64> = cards.iter().map(|c| c.ws).collect();
        d.push(self.cur);
        d.extend(self.mons.iter().map(|m| m.active).filter(|&a| a > 0));
        if !self.tidy {
            // One left empty in between stays in the row.
            let last = d.iter().copied().max().unwrap_or(0);
            let left = self.desks.iter().copied().filter(|ws| (1..last).contains(ws) && !d.contains(ws));
            let left: Vec<i64> = left.filter(|&ws| !self.mons.get(self.mon_of(ws)).is_some_and(|m| m.game)).collect();
            d.extend(left);
        }
        d.extend(&self.empty);
        // The hidden one last on its monitor.
        d.sort_by_key(|&ws| (self.mon_of(ws), ws < 0, ws));
        d.dedup();
        self.desks = d;
        if !self.desks.contains(&self.view) {
            self.view = self.cur;
        }
    }

    /// An id for a new desk on monitor `m`: after all the others; where the
    /// game profile is, the lowest not in use (1 is the launcher's).
    pub fn free(&self, m: usize) -> i64 {
        if self.mons.get(m).is_some_and(|m| m.game) {
            return (2..).find(|i| !self.taken.contains(i) && !self.desks.contains(i)).unwrap_or(2);
        }
        self.taken.iter().chain(&self.desks).copied().max().unwrap_or(0).max(0) + 1
    }

    pub fn in_view(&self, cards: &[Card]) -> Vec<usize> {
        (0..cards.len()).filter(|&i| cards[i].ws == self.view).collect()
    }

    fn first_of(&self, cards: &[Card], ws: i64) -> Spot {
        match self.looked_at(cards, ws).or_else(|| cards.iter().position(|c| c.ws == ws)) {
            Some(i) => Spot::Win(i),
            None => Spot::Desk(self.desks.iter().position(|&d| d == ws).unwrap_or(0)),
        }
    }

    pub fn desk_index(&self, ws: i64) -> usize {
        self.desks.iter().position(|&d| d == ws).unwrap_or(0)
    }

    /// Card `i` is gone: mend the indices.
    pub fn removed(&mut self, i: usize, cards: &[Card]) {
        let fix = |s: Spot| match s {
            Spot::Win(j) if j > i => Spot::Win(j - 1),
            s => s,
        };
        self.carry = match self.carry {
            Some(c) if c == i => None,
            Some(c) if c > i => Some(c - 1),
            c => c,
        };
        if self.focus == Spot::Win(i) {
            // The next one on the same desk, else the one before, else the desk.
            let ws = self.view;
            let after = (i..cards.len()).find(|&j| cards[j].ws == ws);
            let before = (0..i).rev().find(|&j| cards[j].ws == ws);
            self.focus = match after.or(before) {
                Some(j) => Spot::Win(j),
                None => Spot::Desk(0),
            };
        } else {
            self.focus = fix(self.focus);
        }
        self.hover = None;
        self.prune(cards);
        if let Spot::Desk(_) = self.focus {
            self.focus = Spot::Desk(self.desk_index(self.view));
        }
    }

    /// To desk number `d` of the row, sideways.
    pub fn slide_to(&mut self, cards: &[Card], d: usize) {
        let from = self.desk_index(self.view) as f32;
        (self.glide, self.pace, self.squeeze) = (None, None, None);
        self.pass(cards, d);
        self.pan = Some((from, Some(d)));
    }

    /// The middle of the card carried, `size` big now: held where it was
    /// taken (`off` from its middle), though it is smaller than it was.
    pub fn held(&self, at: (f32, f32), off: (f32, f32), size: egui::Vec2) -> egui::Pos2 {
        let f = self.carried_size.map_or(1.0, |c| (size.x / c.x.max(1.0)).min(1.0));
        pos2(at.0 - off.0 * f, at.1 - off.1 * f)
    }

    /// Desk number `d` of the row is the one shown now.
    fn pass(&mut self, cards: &[Card], d: usize) {
        if let Some(&ws) = self.desks.get(d.min(self.desks.len().saturating_sub(1)))
            && ws != self.view
        {
            self.look(ws);
            self.focus = self.first_of(cards, ws);
        }
    }

    /// The desks on screen while going from one to another, and how far each
    /// is from its place (in screens).
    fn passing(&self, at: f32) -> Vec<(i64, f32)> {
        let near = self.desks.iter().enumerate().map(|(d, ws)| (*ws, d as f32 - at));
        near.filter(|d| d.1.abs() < 1.0).collect()
    }

    /// Show desk `ws` in the grid.
    fn look(&mut self, ws: i64) {
        if self.view != ws {
            self.view = ws;
            (self.glide, self.squeeze) = (None, None);
        }
    }
}

/// Logical px to egui points.
fn pt(r: Rect, z: f32) -> Rect {
    Rect::from_min_max(pos2(r.min.x / z, r.min.y / z), pos2(r.max.x / z, r.max.y / z))
}

/// The layout, in logical px.
pub(super) struct Lay {
    /// Where the grid may be.
    pub area: Rect,
    /// The desks' thumbs, then the new desk's.
    pub row: Vec<(Spot, Rect)>,
    /// Over each monitor's desks, with more than one: its name.
    pub heads: Vec<(usize, egui::Pos2)>,
    /// Card index → its rect in the grid.
    pub cards: Vec<(usize, Rect)>,
    /// The hint line's baseline.
    pub hint_y: f32,
    /// The title line's height over a card.
    pub head: f32,
}

pub(super) fn lay(s: &Shown, g: &Grid) -> Lay {
    lay_of(s, g, g.view)
}

/// With the windows of desk `view`.
fn lay_of(s: &Shown, g: &Grid, view: i64) -> Lay {
    let (sw, sh) = s.screen_size;
    let z = s.ui.max(0.1);
    let strip = crate::bar::strip();
    let hint_y = sh - strip.1 - 12.0 * z;
    let label = 18.0 * z;
    let row_bottom = hint_y - HINT * z - 14.0 * z - label;
    // Each monitor's desks, then a new one there.
    let many = g.mons.len() > 1;
    let shapes: Vec<(Spot, usize, f32)> = (0..g.mons.len().max(1))
        .flat_map(|m| {
            let (w, h) = g.mons.get(m).map_or((sw, sh), |m| m.screen);
            let own = (0..g.desks.len()).filter(move |&d| g.mon_of(g.desks[d]) == m).map(Spot::Desk);
            own.chain([Spot::New(m)]).map(move |sp| (sp, m, w / h.max(1.0)))
        })
        .collect();
    let (gap, between) = (18.0 * z, 44.0 * z);
    let gaps: f32 = shapes.windows(2).map(|w| if w[0].1 == w[1].1 { gap } else { between }).sum();
    let wide: f32 = shapes.iter().map(|s| s.2).sum();
    // Smaller if they do not fit side by side.
    let th = (sh * THUMB).max(40.0).min((sw * 0.96 - gaps) / wide.max(0.1)).max(12.0);
    let row_top = row_bottom - th;
    let mut x = (sw - wide * th - gaps) / 2.0;
    let (mut row, mut heads) = (Vec::new(), Vec::new());
    for (k, &(sp, m, shape)) in shapes.iter().enumerate() {
        let next = k == 0 || shapes[k - 1].1 != m;
        if k > 0 {
            x += if next { between } else { gap };
        }
        if next && many {
            heads.push((m, pos2(x, row_top - 7.0 * z)));
        }
        row.push((sp, Rect::from_min_size(pos2(x, row_top), vec2(shape * th, th))));
        x += shape * th;
    }
    let title = (ICON + 12.0) * z;
    let area = Rect::from_min_max(pos2(sw * 0.05, strip.0 + 14.0 * z), pos2(sw * 0.95, row_top - if many { 40.0 } else { 26.0 } * z));
    let list: Vec<usize> = (0..s.cards.len())
        .filter(|&i| s.cards[i].ws == view)
        .filter(|&i| g.carry != Some(i) && s.throw.is_none_or(|(t, _)| t != i))
        .filter(|&i| !matches!(g.drag.as_ref().map(|d| d.kind), Some(GKind::Carry(c, _)) if c == i))
        .collect();
    let sizes: Vec<(f32, f32)> = list.iter().map(|&i| s.cards[i].windows.first().map_or((sw, sh), |w| w.size)).collect();
    if let Some(cards) = g.map_cards(&s.cards, view, &list, area) {
        return Lay { area, row, heads, cards, hint_y, head: 0.0 };
    }
    Lay { area, row, heads, cards: grid(&list, &sizes, area, title, 22.0 * z), hint_y, head: title }
}

/// Windows of `sizes` in rows over `area`, each under a `title`: as many
/// rows as make them biggest.
fn grid(list: &[usize], sizes: &[(f32, f32)], area: Rect, title: f32, gap: f32) -> Vec<(usize, Rect)> {
    let n = list.len();
    if n == 0 {
        return Vec::new();
    }
    let (aw, ah) = (area.width(), area.height());
    let fit = |r: usize| {
        let c = n.div_ceil(r);
        let cw = (aw - (c - 1) as f32 * gap) / c as f32;
        let ch = (ah - (r - 1) as f32 * gap) / r as f32 - title;
        (c, cw, ch)
    };
    let scale = |(w, h): (f32, f32), cw: f32, ch: f32| (cw / w.max(1.0)).min(ch / h.max(1.0)).min(MOST).max(0.01);
    let best = (1..=n)
        .max_by(|&a, &b| {
            let area_of = |r: usize| {
                let (_, cw, ch) = fit(r);
                if cw <= 0.0 || ch <= 0.0 {
                    return 0.0;
                }
                sizes.iter().map(|&s| s.0 * s.1 * scale(s, cw, ch).powi(2)).sum::<f32>()
            };
            area_of(a).total_cmp(&area_of(b)).then(b.cmp(&a))
        })
        .unwrap_or(1);
    let (c, cw, ch) = fit(best);
    let rows = n.div_ceil(c);
    // Each row as tall as its tallest card, the rows centred together.
    let mut out = Vec::new();
    let mut heights = Vec::new();
    for r in 0..rows {
        let span = r * c..((r + 1) * c).min(n);
        heights.push(span.map(|k| sizes[k].1 * scale(sizes[k], cw, ch)).fold(0.0, f32::max) + title);
    }
    let all: f32 = heights.iter().sum::<f32>() + (rows - 1) as f32 * gap;
    let mut y = area.top() + (ah - all).max(0.0) / 2.0;
    for (r, rh) in heights.iter().enumerate() {
        let span = r * c..((r + 1) * c).min(n);
        let widths: Vec<f32> = span.clone().map(|k| sizes[k].0 * scale(sizes[k], cw, ch)).collect();
        let total = widths.iter().sum::<f32>() + (widths.len() - 1) as f32 * gap;
        let mut x = area.left() + (aw - total) / 2.0;
        for (j, k) in span.enumerate() {
            let sz = vec2(widths[j], sizes[k].1 * scale(sizes[k], cw, ch));
            // Bottoms in line, under the titles.
            let top = y + title + (rh - title - sz.y) / 2.0;
            out.push((list[k], Rect::from_min_size(pos2(x, top), sz)));
            x += widths[j] + gap;
        }
        y += rh + gap;
    }
    out
}

/// The close button's place: in the card's title line, at its right end.
fn close_box(r: Rect, z: f32, map: bool) -> Rect {
    let d = 20.0 * z;
    if map {
        return Rect::from_center_size(r.right_top() + vec2(-16.0, 16.0) * z, vec2(d, d));
    }
    Rect::from_center_size(pos2(r.right() - d / 2.0, r.top() - (9.0 + ICON / 2.0) * z), vec2(d, d))
}

pub(super) fn place(card: &Card) -> Option<Rect> {
    card.windows.first().map(|w| Rect::from_min_size(pos2(w.at.0, w.at.1), vec2(w.size.0, w.size.1)))
}

impl Ui {
    pub(super) fn grid_mut(&mut self) -> Option<(&mut Shown, Lay)> {
        let s = self.shown.as_mut()?;
        let l = lay(s, s.grid.as_ref()?);
        Some((s, l))
    }

    /// Fingers on the touchpad: the desks go with them.
    pub(super) fn grid_fingers(&mut self, f: Fingers) {
        if f == Fingers::End && self.map_zoomed() {
            return;
        }
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        // On the map four go over it, three from desk to desk.
        let f = match f {
            Fingers::Zoom(z) => return self.map_zoom(z),
            Fingers::Notch(near) => return self.map_wheel(near),
            Fingers::Move(dx, dy) if g.is_map() => return self.map_fingers(dx, dy),
            Fingers::Move(dx, _) => Fingers::By(dx),
            Fingers::End if g.glide.is_some() || g.pace.is_some() => return self.map_rest(),
            Fingers::Step(on) if g.is_map() => {
                // As the four do: leftwards comes the next.
                let b = if on { Btn::L1 } else { Btn::R1 };
                self.grid_input(b, true);
                return self.grid_input(b, false);
            }
            f => f,
        };
        if matches!(s.phase, Phase::Zooming(..) | Phase::Held(_) | Phase::Grown | Phase::Undoing(_)) || g.drag.is_some() || s.throw.is_some() {
            (s.pull, g.pan) = (None, None);
            return;
        }
        g.hover = None;
        let n = g.desks.len();
        // A window is being carried: from desk to desk in the row.
        if g.carry.is_some() {
            let turn = match f {
                Fingers::By(dx) => {
                    let p = s.pull.get_or_insert_with(|| Pull::new(0.0));
                    p.go(dx);
                    let on = p.by > 0.0;
                    (p.by.abs() >= 0.5).then(|| {
                        p.by = 0.0;
                        on
                    })
                }
                Fingers::Step(on) => Some(on),
                Fingers::End => {
                    s.pull = None;
                    None
                }
                _ => None,
            };
            if let Some(on) = turn {
                self.grid_press(if on { Btn::Right } else { Btn::Left });
            }
            return;
        }
        match f {
            Fingers::By(dx) => {
                // Caught on its way, it goes on from there.
                let from = g.pan.map_or(g.desk_index(g.view) as f32, |p| p.0);
                let p = s.pull.get_or_insert_with(|| Pull::new(from));
                p.go(dx);
                let at = p.at(n);
                g.pan = Some((at, None));
                g.pass(&s.cards, at.round().max(0.0) as usize);
            }
            Fingers::End => {
                let Some(p) = s.pull.take() else { return };
                let to = p.rest(n);
                g.pan = Some((p.at(n), Some(to)));
                g.pass(&s.cards, to);
            }
            Fingers::Step(on) => {
                // Only among the windows: the desks are the four fingers'.
                let Some((s, l)) = self.grid_mut() else { return };
                let g = s.grid.as_mut().expect("grid");
                let at = l.cards.iter().position(|c| g.focus == Spot::Win(c.0));
                let to = match at {
                    Some(i) if on => (i + 1).min(l.cards.len() - 1),
                    Some(i) => i.saturating_sub(1),
                    None => 0,
                };
                if let Some(c) = l.cards.get(to) {
                    g.focus = Spot::Win(c.0);
                }
            }
            _ => {}
        }
    }

    /// Time passing: cards to their places, the end of going away.
    pub(super) fn grid_step(&mut self) {
        let Some(s) = &mut self.shown else { return };
        let now = Instant::now();
        let dt = now.duration_since(s.last).as_secs_f32().min(0.05);
        s.last = now;
        if let Some((b, at)) = s.held
            && now >= at
        {
            s.held = Some((b, now + REPEAT));
            self.grid_press(b);
        }
        let Some(s) = &mut self.shown else { return };
        if s.throw.is_some_and(|(_, t)| t.elapsed().as_secs_f32() >= THROW) {
            self.finish_throw();
        }
        if self.shown.as_ref().and_then(|s| s.grid.as_ref()?.glide.as_ref()).is_some_and(map::Glide::over) {
            self.map_rest();
        }
        // What is held: how the others make way for it.
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_mut().expect("grid");
        g.follow(&s.cards);
        if s.phase == Phase::Browsing {
            g.along(&s.cards, l.area, dt);
        }
        let at_row = g.drag.as_ref().is_some_and(|d| l.row.iter().any(|(_, t)| t.expand(20.0).contains(pos2(d.at.0, d.at.1))));
        let asked = if s.phase == Phase::Browsing { g.ask(&s.cards, l.area, at_row) } else { None };
        if let Some(r) = asked {
            let _ = self.reply.send(r);
        }
        let Some((s, l)) = self.grid_mut() else { return };
        let z = s.ui.max(0.1);
        // Between desks: both, side by side, moving together.
        if let Some(g) = &s.grid
            && let Some((at, to)) = g.pan
        {
            let mut at = at;
            if let Some(to) = to {
                at += (to as f32 - at) * (1.0 - (-dt * 14.0).exp());
            }
            // Something else was asked for meanwhile, or it is there.
            let over = g.leave.is_some() || g.carry.is_some() || g.drag.is_some() || to.is_some_and(|t| g.desk_index(g.view) != t || (t as f32 - at).abs() < 0.002);
            let width = s.screen_size.0;
            let mut shown = HashMap::new();
            if !over {
                for (ws, off) in g.passing(at) {
                    for (i, r) in lay_of(s, g, ws).cards {
                        shown.insert(s.cards[i].address.clone(), r.translate(vec2(off * width, 0.0)));
                    }
                }
            }
            let g = s.grid.as_mut().expect("grid");
            g.pan = (!over).then_some((at, to));
            if !over {
                g.born.retain(|a, _| !shown.contains_key(a));
                g.shown = shown;
                s.sel = match g.focus {
                    Spot::Win(i) => i,
                    Spot::Desk(d) => 1000 + d,
                    Spot::New(m) => 2000 + m,
                };
                if matches!(s.phase, Phase::Opening(t) if t.elapsed().as_secs_f32() >= OPEN) {
                    s.phase = Phase::Browsing;
                }
                return;
            }
        }
        // The windows as far from their places as the fingers have them.
        if matches!(s.phase, Phase::Grown | Phase::Undoing(_)) {
            let k = s.k();
            let shown = l.cards.iter().map(|(i, r)| (s.cards[*i].address.clone(), s.grid.as_ref().and_then(|g| g.place(&s.cards[*i])).map_or(*r, |p| lerp_rect(p, *r, k)))).collect();
            let g = s.grid.as_mut().expect("grid");
            g.shown = shown;
            g.born.clear();
            return;
        }
        // Down to the window with the fingers, or back up without them.
        if s.phase == Phase::Browsing
            && let Some(mut sp) = s.grid.as_ref().and_then(|g| g.spread)
        {
            let g = s.grid.as_mut().expect("grid");
            if !sp.on {
                sp.q *= (-dt * 16.0).exp();
            }
            if sp.q > 0.004 || sp.on {
                g.spread = Some(sp);
                let shown = l.cards.iter().map(|(i, r)| (s.cards[*i].address.clone(), g.place(&s.cards[*i]).map_or(*r, |p| lerp_rect(*r, p, sp.q)))).collect();
                g.shown = shown;
                return;
            }
            (g.spread, g.dive) = (None, None);
        }
        let g = s.grid.as_mut().expect("grid");
        // The mouse over a desk shows it; over a card selects it.
        if g.drag.is_none() {
            let on = g.mouse.filter(|_| s.phase == Phase::Browsing && g.carry.is_none() && s.by == By::Mouse);
            g.edge = on.and_then(|p| g.edges_at(&s.cards, p, z));
        }
        if g.mouse_moved && g.drag.is_none() && s.phase == Phase::Browsing && g.pointed() {
            g.mouse_moved = false;
            g.hover = g.mouse.and_then(|(x, y)| spot_in(&l, x, y));
            match g.hover {
                Some(Spot::Desk(d)) if g.carry.is_none() => {
                    g.look(g.desks[d]);
                    g.focus = Spot::Desk(d);
                }
                Some(h @ Spot::Win(_)) if g.carry.is_none() => g.focus = h,
                Some(h) if g.carry.is_some() && h != g.focus && !matches!(h, Spot::Win(_)) => g.focus = h,
                _ => {}
            }
        }
        // Each card follows its place.
        let sizing = matches!(g.drag.as_ref().map(|d| d.kind), Some(GKind::Size(..)));
        let k = 1.0 - (-dt * if g.glide.is_some() || g.squeeze.is_some() || sizing { 45.0 } else { 15.0 }).exp();
        let mut want: Vec<(String, Rect)> = l.cards.iter().map(|(i, r)| (s.cards[*i].address.clone(), *r)).collect();
        let over = g.carry.and_then(|c| Some((c, g.carried_over(&s.cards, c, l.area)?)));
        if let Some((c, r)) = over {
            want.push((s.cards[c].address.clone(), r));
        } else if let Some(c) = g.carry
            && let Some((_, t)) = l.row.iter().find(|(sp, _)| *sp == g.focus)
            && let Some(p) = place(&s.cards[c])
        {
            let h = t.height() * 1.1;
            let sz = vec2(h * p.width() / p.height().max(1.0), h);
            want.push((s.cards[c].address.clone(), Rect::from_center_size(pos2(t.center().x, t.top() - 10.0 * z - h / 2.0), sz)));
        }
        if let Some(d) = &g.drag
            && let GKind::Carry(c, off) = d.kind
            && let Some(r) = g.shown.get(&s.cards[c].address)
        {
            // Over the desks: as small as a desk.
            let over_row = l.row.iter().any(|(_, t)| t.expand(20.0).contains(pos2(d.at.0, d.at.1)));
            let small = place(&s.cards[c]).map(|p| p.size() * (l.row[0].1.height() * 1.1 / p.height().max(1.0)));
            let sz = match small {
                Some(small) if over_row => small,
                // As big as the others on the map.
                _ if g.is_map() => {
                    let k = g.sight(&s.cards, g.view, l.area).map_or(1.0, |s| s.k);
                    place(&s.cards[c]).map_or(r.size(), |p| p.size() * k)
                }
                _ => g.carried_size.unwrap_or(r.size()),
            };
            want.push((s.cards[c].address.clone(), Rect::from_center_size(g.held(d.at, off, sz), sz)));
        }
        for (a, r) in &want {
            match g.shown.get_mut(a) {
                Some(cur) => *cur = lerp_rect(*cur, *r, k),
                None => {
                    g.shown.insert(a.clone(), Rect::from_center_size(r.center(), r.size() * 0.92));
                    g.born.insert(a.clone(), now);
                }
            }
        }
        // A thrown card keeps its last place.
        let thrown = s.throw.map(|(i, _)| s.cards[i].address.clone());
        g.shown.retain(|a, _| want.iter().any(|(b, _)| b == a) || thrown.as_ref() == Some(a));
        s.sel = match g.focus {
            Spot::Win(i) => i,
            Spot::Desk(d) => 1000 + d,
            Spot::New(m) => 2000 + m,
        };
        match s.phase {
            Phase::Opening(t) if t.elapsed().as_secs_f32() >= OPEN => s.phase = Phase::Browsing,
            Phase::Zooming(t, _, back) if t.elapsed().as_secs_f32() >= ZOOM => {
                let (ws, window) = g.leave.as_ref().map(|(_, ws, w)| (*ws, *w)).unwrap_or((g.cur, None));
                if back {
                    self.hide();
                    let _ = self.reply.send(Reply::Cancelled);
                } else {
                    s.phase = Phase::Held(window.unwrap_or(usize::MAX));
                    let window = window.map(|i| s.cards[i].address.clone());
                    let monitor = (!g.taken.contains(&ws) || !g.desks.contains(&ws)).then(|| g.mons.get(g.mon_of(ws)).map(|m| m.name.clone())).flatten();
                    let look = g.dive.filter(|d| d.0 == ws).map(|d| (d.1, d.2));
                    let _ = self.reply.send(Reply::Choose { ws, window, monitor, look });
                }
            }
            _ => {}
        }
    }

    /// Go away: into window `window` of desk `ws`, or `back` where we were.
    pub(super) fn grid_leave(&mut self, ws: i64, window: Option<usize>, back: bool) {
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        g.carry = None;
        g.drag = None;
        if g.view != ws && g.desks.contains(&ws) {
            g.view = ws;
            g.shown.clear();
        }
        (g.glide, g.pace, g.target, g.squeeze) = (None, None, None, None);
        g.parting = None;
        g.left_at = g.spread.take().map_or(0.0, |s| s.q);
        g.dive = window.filter(|_| !back).and_then(|i| g.dive_to(&s.cards[i]));
        g.leave = Some((g.shown.clone(), ws, window));
        s.phase = Phase::Zooming(Instant::now(), window.unwrap_or(usize::MAX), back);
        // Hyprland gives no window the focus till it lets go.
        self.let_go();
    }

    pub(super) fn grid_cancel(&mut self) {
        let Some(s) = &mut self.shown else { return };
        if s.leaving() {
            return;
        }
        if s.coming() && s.foldable() {
            return self.undo();
        }
        self.finish_throw();
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &s.grid else { return };
        let cur = g.cur;
        if s.cards.is_empty() && !g.desks.contains(&cur) {
            self.hide();
            let _ = self.reply.send(Reply::Cancelled);
            return;
        }
        // What was on the screen was carried off: to where it is now.
        if !g.bare && g.nothing_there(&s.cards) {
            let on = match g.focus {
                Spot::Win(i) if s.cards[i].ws == cur => Some(i),
                _ => g.looked_at(&s.cards, cur),
            };
            if on.is_some() {
                return self.grid_leave(cur, on, false);
            }
        }
        self.grid_leave(cur, None, true);
    }

    /// Carry window `i` to desk `ws` (a new one if not in the row).
    fn grid_move(&mut self, i: usize, ws: i64, follow: bool) {
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        if s.cards[i].ws == ws || s.cards[i].launcher {
            return;
        }
        let ws = g.landing(&s.cards, ws);
        let monitor = (!g.taken.contains(&ws) || !g.desks.contains(&ws)).then(|| g.mons.get(g.mon_of(ws)).map(|m| m.name.clone())).flatten();
        let _ = self.reply.send(Reply::MoveTo { address: s.cards[i].address.clone(), ws, monitor });
        crate::sfx::play(crate::sfx::Sound::Activate);
        s.cards[i].ws = ws;
        g.taken.retain(|&t| t != ws);
        g.prune(&s.cards);
        if follow || !g.desks.contains(&g.view) {
            g.view = ws;
        }
        g.focus = if follow { Spot::Win(i) } else { Spot::Desk(g.desk_index(g.view)) };
        if !follow && let Some(Spot::Win(_)) = Some(g.focus) {
            g.focus = g.first_of(&s.cards, g.view);
        }
    }

    fn grid_throw(&mut self, i: usize) {
        let Some(s) = &mut self.shown else { return };
        if s.throw.is_some() || i >= s.cards.len() {
            return;
        }
        s.throw_from = 0.0;
        s.throw = Some((i, Instant::now()));
    }

    pub(super) fn grid_input(&mut self, b: Btn, down: bool) {
        let Some(s) = &mut self.shown else { return };
        if !down {
            if s.held.is_some_and(|(h, _)| h == b) {
                s.held = None;
            }
            return;
        }
        if s.leaving() || (s.phase == Phase::Grown && b != Btn::B) {
            return;
        }
        if matches!(b, Btn::Left | Btn::Right | Btn::Up | Btn::Down | Btn::L1 | Btn::R1) {
            s.held = Some((b, Instant::now() + REPEAT_FIRST));
        }
        self.grid_press(b);
    }

    /// A key of a real keyboard.
    pub(super) fn grid_key(&mut self, k: Keysym, down: bool) {
        if let Some(s) = &mut self.shown {
            s.by = By::Keys;
        }
        let b = match k {
            Keysym::Up => Btn::Up,
            Keysym::Down => Btn::Down,
            Keysym::Left => Btn::Left,
            Keysym::Right => Btn::Right,
            Keysym::Return | Keysym::KP_Enter => Btn::A,
            Keysym::Escape => Btn::B,
            Keysym::Delete => Btn::Y,
            Keysym::space => Btn::X,
            Keysym::Page_Up => Btn::L1,
            Keysym::Page_Down => Btn::R1,
            // (The key's own place on a Russian layout too.)
            Keysym::m | Keysym::M | Keysym::Cyrillic_softsign | Keysym::Cyrillic_SOFTSIGN if down => return self.map_mode(),
            Keysym::plus | Keysym::equal | Keysym::KP_Add if down => return self.map_notch(1.0, None),
            Keysym::minus | Keysym::KP_Subtract if down => return self.map_notch(-1.0, None),
            Keysym::_0 | Keysym::KP_0 if down => return self.map_notch(0.0, None),
            Keysym::Tab | Keysym::ISO_Left_Tab if down => return self.grid_tab(self.shift),
            _ => return,
        };
        self.grid_input(b, down);
    }

    /// To the next window of the desk shown, round and round.
    fn grid_tab(&mut self, back: bool) {
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_mut().expect("grid");
        if g.carry.is_some() || s.phase != Phase::Browsing || l.cards.is_empty() {
            return;
        }
        let n = l.cards.len();
        let to = match l.cards.iter().position(|c| g.focus == Spot::Win(c.0)) {
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
            None => 0,
        };
        g.focus = Spot::Win(l.cards[to].0);
        g.aim_at(&s.cards, l.cards[to].0);
    }

    fn grid_press(&mut self, b: Btn) {
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_mut().expect("grid");
        // Another thing is done now than what the fingers were at.
        (g.glide, g.spread, g.squeeze) = (None, None, None);
        if let Some(c) = g.carry {
            let row = l.row.iter().position(|(sp, _)| *sp == g.focus).unwrap_or(0);
            match b {
                // Over the map cell by cell, the shoulders from desk to desk.
                Btn::Left if g.target.is_some() => g.carry_by(&s.cards, -1, 0),
                Btn::Right if g.target.is_some() => g.carry_by(&s.cards, 1, 0),
                Btn::Up if g.target.is_some() => g.carry_by(&s.cards, 0, -1),
                Btn::Down if g.target.is_some() => g.carry_by(&s.cards, 0, 1),
                Btn::L1 | Btn::R1 if !s.cards[c].launcher => {
                    let to = if b == Btn::L1 { row.saturating_sub(1) } else { (row + 1).min(l.row.len() - 1) };
                    match l.row[to].0 {
                        Spot::Desk(d) => g.carry_to(&s.cards, d),
                        sp => (g.focus, g.target) = (sp, None),
                    }
                }
                Btn::A | Btn::X if g.target.is_some() => {
                    let t = g.target.expect("just seen");
                    self.map_put(c, t);
                }
                Btn::Left | Btn::Right => {
                    let k = l.row.iter().position(|(sp, _)| *sp == g.focus).unwrap_or(0);
                    let k = if b == Btn::Left { k.saturating_sub(1) } else { (k + 1).min(l.row.len() - 1) };
                    g.focus = l.row[k].0;
                    if let Spot::Desk(d) = g.focus {
                        g.carry_to(&s.cards, d);
                    }
                }
                Btn::A | Btn::X => {
                    let ws = match g.focus {
                        Spot::Desk(d) => g.desks[d],
                        Spot::New(m) => g.new_on(m),
                        Spot::Win(_) => return,
                    };
                    if s.cards[c].ws == ws {
                        g.carry = None;
                        g.focus = Spot::Win(c);
                    } else {
                        g.carry = None;
                        self.grid_move(c, ws, true);
                    }
                }
                Btn::B => {
                    g.view = s.cards[c].ws;
                    (g.carry, g.target, g.parting) = (None, None, None);
                    g.focus = Spot::Win(c);
                }
                _ => {}
            }
            return;
        }
        match b {
            // Down from the grid: to the desk it shows.
            Btn::Down if matches!(g.focus, Spot::Win(_)) && !g.is_map() => {
                g.focus = Spot::Desk(g.desk_index(g.view));
            }
            Btn::Left | Btn::Right | Btn::Up | Btn::Down => {
                let here = spot_rect(&l, g.focus);
                let Some(here) = here else { return };
                let (dx, dy) = match b {
                    Btn::Left => (-1.0, 0.0),
                    Btn::Right => (1.0, 0.0),
                    Btn::Up => (0.0, -1.0),
                    _ => (0.0, 1.0),
                };
                let c = here.center();
                let mut best: Option<(f32, Spot)> = None;
                // The windows first, on the map too: the row is below them.
                let far = |sp: Spot| if g.is_map() && matches!(g.focus, Spot::Win(_)) && !matches!(sp, Spot::Win(_)) { 1e6 } else { 0.0 };
                let all = l.cards.iter().map(|(i, r)| (Spot::Win(*i), *r)).chain(l.row.iter().copied());
                for (sp, r) in all.filter(|a| b == Btn::Down || far(a.0) == 0.0) {
                    if sp == g.focus {
                        continue;
                    }
                    let (vx, vy) = (r.center().x - c.x, r.center().y - c.y);
                    let along = vx * dx + vy * dy;
                    if along <= 4.0 {
                        continue;
                    }
                    let across = (vx * dy - vy * dx).abs();
                    let score = along + across * 2.5 + far(sp);
                    if best.is_none_or(|(b, _)| score < b) {
                        best = Some((score, sp));
                    }
                }
                if let Some((_, sp)) = best {
                    g.focus = sp;
                    match sp {
                        Spot::Desk(d) => g.look(g.desks[d]),
                        Spot::Win(i) => g.aim_at(&s.cards, i),
                        Spot::New(_) => {}
                    }
                }
            }
            Btn::L1 | Btn::R1 => {
                let k = g.desk_index(g.view);
                let k = if b == Btn::L1 { k.saturating_sub(1) } else { (k + 1).min(g.desks.len() - 1) };
                if g.is_map() || g.planes.contains_key(&g.desks[k]) {
                    g.slide_to(&s.cards, k);
                    return;
                }
                let ws = g.desks[k];
                g.look(ws);
                g.focus = g.first_of(&s.cards, ws);
            }
            Btn::A => match g.focus {
                Spot::Win(i) => {
                    let ws = s.cards[i].ws;
                    self.grid_leave(ws, Some(i), false);
                }
                Spot::Desk(d) => {
                    let ws = g.desks[d];
                    self.grid_leave(ws, None, false);
                }
                Spot::New(m) => {
                    let ws = g.new_on(m);
                    self.grid_leave(ws, None, false);
                }
            },
            Btn::L2 | Btn::R2 if g.is_map() => self.map_notch(if b == Btn::R2 { 2.0 } else { -2.0 }, None),
            Btn::B => self.grid_cancel(),
            Btn::Y => {
                if let Spot::Win(i) = g.focus {
                    self.grid_throw(i);
                }
            }
            Btn::X => {
                if let Spot::Win(i) = g.focus
                    && (!s.cards[i].launcher || g.is_map())
                {
                    g.carry = Some(i);
                    g.carry_to(&s.cards, g.desk_index(g.view));
                }
            }
            _ => {}
        }
    }

    /// The mouse's middle button: the window under it closes.
    pub(super) fn grid_middle(&mut self, x: f32, y: f32) {
        let Some((s, l)) = self.grid_mut() else { return };
        if s.phase == Phase::Browsing
            && s.grid.as_ref().is_some_and(|g| g.drag.is_none() && g.carry.is_none())
            && let Some(Spot::Win(i)) = spot_in(&l, x, y)
            && !s.cards[i].launcher
        {
            self.grid_throw(i);
        }
    }

    pub(super) fn grid_touch_down(&mut self, id: i32, x: f32, y: f32) {
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_mut().expect("grid");
        if g.drag.is_some() || s.phase != Phase::Browsing || s.throw.is_some() {
            return;
        }
        s.held = None;
        let on = spot_in(&l, x, y);
        let edge = g.edges_at(&s.cards, (x, y), s.ui.max(0.1));
        g.drag = Some(GDrag { id, start: (x, y), at: (x, y), since: Instant::now(), on, edge, kind: GKind::Undecided, v: (0.0, 0.0), last: Instant::now() });
    }

    pub(super) fn grid_touch_move(&mut self, id: i32, x: f32, y: f32) {
        let Some(s) = &mut self.shown else { return };
        let Some(g) = &mut s.grid else { return };
        let Some(d) = g.drag.as_mut().filter(|d| d.id == id) else { return };
        let now = Instant::now();
        let dt = now.duration_since(d.last).as_secs_f32();
        if dt > 0.0 {
            let k = (dt / 0.05).min(1.0);
            d.v.0 += ((x - d.at.0) / dt - d.v.0) * k;
            d.v.1 += ((y - d.at.1) / dt - d.v.1) * k;
        }
        d.last = now;
        let by = (x - d.at.0, y - d.at.1);
        d.at = (x, y);
        if d.kind == GKind::Pull {
            return self.map_pull(by.0, by.1, false);
        }
        let map = g.planes.contains_key(&g.view);
        let (dx, dy) = (x - d.start.0, y - d.start.1);
        if d.kind == GKind::Undecided && dx.hypot(dy) > TAP {
            d.kind = match d.on {
                _ if d.edge.is_some() => {
                    let (i, e) = d.edge.expect("just seen");
                    g.focus = Spot::Win(i);
                    GKind::Size(i, e)
                }
                Some(Spot::Win(i)) => {
                    let r = g.shown.get(&s.cards[i].address).copied();
                    let c = r.map_or(pos2(x, y), |r| r.center());
                    g.carried_size = r.map(|r| r.size());
                    g.focus = Spot::Win(i);
                    GKind::Carry(i, (d.start.0 - c.x, d.start.1 - c.y))
                }
                None if map => GKind::Pull,
                None if dx.abs() > dy.abs() => GKind::Swipe,
                _ => GKind::Nothing,
            };
        }
    }

    pub(super) fn grid_touch_up(&mut self, id: i32) {
        let Some((s, l)) = self.grid_mut() else { return };
        let g = s.grid.as_mut().expect("grid");
        let Some(d) = g.drag.take_if(|d| d.id == id) else { return };
        let (sw, _) = s.screen_size;
        let z = s.ui.max(0.1);
        match d.kind {
            GKind::Undecided if g.is_map() && map::mode_box(l.area, z).contains(pos2(d.at.0, d.at.1)) => self.map_mode(),
            GKind::Size(i, e) => self.map_sized(i, e, vec2(d.at.0 - d.start.0, d.at.1 - d.start.1)),
            GKind::Undecided if d.since.elapsed() < Duration::from_millis(600) => {
                let at = spot_in(&l, d.at.0, d.at.1);
                match at {
                    Some(Spot::Win(i)) => {
                        let on_x = g.shown.get(&s.cards[i].address).is_some_and(|r| close_box(*r, z, g.is_map()).expand(4.0).contains(pos2(d.at.0, d.at.1)));
                        if on_x && d.id == MOUSE {
                            self.grid_throw(i);
                        } else {
                            g.focus = Spot::Win(i);
                            let ws = s.cards[i].ws;
                            self.grid_leave(ws, Some(i), false);
                        }
                    }
                    Some(Spot::Desk(k)) => {
                        let ws = g.desks[k];
                        if g.view == ws {
                            self.grid_leave(ws, None, false);
                        } else {
                            g.look(ws);
                            g.focus = Spot::Desk(k);
                        }
                    }
                    Some(Spot::New(m)) => {
                        let ws = g.new_on(m);
                        self.grid_leave(ws, None, false);
                    }
                    None => self.grid_cancel(),
                }
            }
            GKind::Carry(i, off) => {
                let p = pos2(d.at.0, d.at.1);
                let target = l.row.iter().find(|(_, r)| r.expand(10.0).contains(p)).map(|(sp, _)| *sp);
                match target {
                    Some(Spot::Desk(k)) => {
                        let ws = g.desks[k];
                        g.parting = None;
                        self.grid_move(i, ws, false);
                    }
                    Some(Spot::New(m)) => {
                        let ws = g.new_on(m);
                        g.parting = None;
                        self.grid_move(i, ws, false);
                    }
                    _ if self.map_drop(i, d.at, off) => {}
                    _ if d.at.1 < l.area.top() + 30.0 * z || (d.v.1 < -1400.0 && d.at.1 < d.start.1 - 60.0) => self.grid_throw(i),
                    _ => {}
                }
            }
            GKind::Pull => self.map_rest(),
            GKind::Swipe => {
                let dx = d.at.0 - d.start.0;
                if dx.abs() > sw * 0.12 || (dx.abs() > 40.0 && d.v.0.abs() > 900.0) {
                    let k = g.desk_index(g.view);
                    let k = if dx > 0.0 { k.saturating_sub(1) } else { (k + 1).min(g.desks.len() - 1) };
                    let ws = g.desks[k];
                    g.look(ws);
                    g.focus = g.first_of(&s.cards, ws);
                }
            }
            _ => {}
        }
    }
}

/// What is under a point (logical px).
fn spot_in(l: &Lay, x: f32, y: f32) -> Option<Spot> {
    let p = pos2(x, y);
    if let Some((sp, _)) = l.row.iter().find(|(_, r)| r.contains(p)) {
        return Some(*sp);
    }
    // A card with its title line.
    l.cards
        .iter()
        // On the map one may lie over another.
        .rev()
        .find(|(_, r)| Rect::from_min_max(pos2(r.left(), r.top() - l.head), r.max).expand(if l.head > 0.0 { 6.0 } else { 0.0 }).contains(p))
        .map(|(i, _)| Spot::Win(*i))
}

fn spot_rect(l: &Lay, sp: Spot) -> Option<Rect> {
    match sp {
        Spot::Win(i) => l.cards.iter().find(|(j, _)| *j == i).map(|(_, r)| *r),
        _ => l.row.iter().find(|(s, _)| *s == sp).map(|(_, r)| *r),
    }
}

/// The wallpaper cropped to `r`'s shape (or a dark fill).
fn wall_in(ui: &egui::Ui, p: &egui::Painter, r: Rect, wall: Option<(egui::TextureId, egui::Vec2)>, round: f32, a: f32) {
    match wall {
        Some((id, size)) => {
            let f = (r.width() / size.x).max(r.height() / size.y);
            let shown = vec2(r.width() / (size.x * f), r.height() / (size.y * f));
            let uv = Rect::from_center_size(pos2(0.5, 0.5), shown);
            egui::Image::new((id, size)).uv(uv).corner_radius(round).tint(Color32::from_white_alpha((255.0 * a) as u8)).paint_at(ui, r);
        }
        None => {
            p.rect_filled(r, round, Color32::from_rgba_unmultiplied(30, 34, 52, (255.0 * a) as u8));
        }
    }
}

pub(super) fn draw(
    ui: &mut egui::Ui,
    s: &Shown,
    g: &Grid,
    walls: Walls,
    icons: &HashMap<String, Option<egui::TextureHandle>>,
    z: f32,
) {
    let screen = ui.max_rect();
    let l = lay(s, g);
    // 0 = the screen as it was, 1 = the view.
    let (k, leave) = match s.phase {
        Phase::Opening(_) | Phase::Grown | Phase::Undoing(_) => (s.k(), None),
        Phase::Browsing => (1.0 - g.spread.map_or(0.0, |s| s.q), None),
        Phase::Zooming(t, ..) => {
            let q = ease_both(t.elapsed().as_secs_f32() / ZOOM);
            ((1.0 - q) * (1.0 - g.left_at), Some(q))
        }
        Phase::Held(_) => (0.0, Some(1.0)),
    };
    // Into another desk: what is on screen now is not it, so the wallpaper
    // stays and only its dimming goes.
    // (One on another monitor changes nothing here.)
    let elsewhere = matches!(s.phase, Phase::Zooming(_, _, false) | Phase::Held(_))
        && g.leave.as_ref().is_some_and(|(_, ws, _)| *ws != g.cur && g.mon_of(*ws) == 0)
        || g.moves() && !s.coming()
        || g.spread.is_some() && g.view != g.cur && g.mon_of(g.view) == 0;
    let wall = walls.sharp;
    backdrop(ui, screen, walls, if elsewhere { 1.0 } else if s.coming() { s.hides() } else { k }, k, k);
    let p = ui.painter().clone();
    let accent = Color32::from_rgb(150, 190, 255);
    let (_, sh) = s.screen_size;
    let browsing = s.phase == Phase::Browsing;
    let map = g.is_map();

    // The desks.
    let slide = (1.0 - k) * sh * 0.25;
    for (sp, r) in &l.row {
        let r = r.translate(vec2(0.0, slide));
        let rp = pt(r, z);
        let a = k;
        if a <= 0.01 {
            continue;
        }
        let round = 8.0;
        match *sp {
            Spot::Desk(d) => {
                let ws = g.desks[d];
                wall_in(ui, &p, rp, wall, round, a);
                let (sw, sh) = g.mons.get(g.mon_of(ws)).map_or(s.screen_size, |m| m.screen);
                let f = vec2(r.width() / sw.max(1.0), r.height() / sh.max(1.0));
                let of = |c: &super::Card| c.windows.first().map(|w| [w.at.0 / sw, w.at.1 / sh, w.size.0 / sw, w.size.1 / sh]);
                let (m, x, y) = g.canvas.then(|| crate::desks::whole(s.cards.iter().filter(|c| c.ws == ws).filter_map(of))).flatten().unwrap_or((1.0, 0.0, 0.0));
                let (f, from) = (f * m, r.min + vec2(x * r.width(), y * r.height()));
                let clip = ui.clip_rect();
                ui.set_clip_rect(clip.intersect(rp));
                for (i, c) in s.cards.iter().enumerate() {
                    if c.ws != ws || g.carry == Some(i) {
                        continue;
                    }
                    let Some(w) = c.windows.first() else { continue };
                    let wr = pt(Rect::from_min_size(from + vec2(w.at.0 * f.x, w.at.1 * f.y), vec2(w.size.0 * f.x, w.size.1 * f.y)), z);
                    match s.pics[i].first() {
                        Some(pic) => {
                            egui::Image::new((pic.id, pic.px))
                                .corner_radius(3.0)
                                .tint(Color32::from_white_alpha((255.0 * a) as u8))
                                .paint_at(ui, wr);
                        }
                        None => {
                            p.rect_filled(wr, 3.0, Color32::from_rgba_unmultiplied(40, 40, 48, (255.0 * a) as u8));
                        }
                    }
                }
                ui.set_clip_rect(clip);
                let label = if ws < 0 { "Скрытый стол".to_owned() } else if ws == g.cur { format!("Стол {ws} · сейчас") } else { format!("Стол {ws}") };
                p.text(
                    pos2(rp.center().x, rp.bottom() + 5.0),
                    egui::Align2::CENTER_TOP,
                    label,
                    FontId::proportional(12.5),
                    Color32::from_white_alpha((200.0 * a) as u8),
                );
            }
            Spot::New(_) => {
                p.rect_filled(rp, round, Color32::from_rgba_unmultiplied(255, 255, 255, (18.0 * a) as u8));
                let c = rp.center();
                let arm = rp.height() * 0.16;
                let st = Stroke::new(2.0, Color32::from_white_alpha((200.0 * a) as u8));
                p.line_segment([c - vec2(arm, 0.0), c + vec2(arm, 0.0)], st);
                p.line_segment([c - vec2(0.0, arm), c + vec2(0.0, arm)], st);
                p.text(
                    pos2(c.x, rp.bottom() + 5.0),
                    egui::Align2::CENTER_TOP,
                    "Новый стол",
                    FontId::proportional(12.5),
                    Color32::from_white_alpha((200.0 * a) as u8),
                );
            }
            Spot::Win(_) => {}
        }
        let viewing = matches!(*sp, Spot::Desk(d) if g.desks[d] == g.view);
        let (w, col) = if g.focus == *sp && browsing {
            (2.5, accent)
        } else if viewing {
            (1.5, Color32::from_white_alpha((150.0 * a) as u8))
        } else {
            (1.0, Color32::from_white_alpha((50.0 * a) as u8))
        };
        p.rect_stroke(rp.expand(if g.focus == *sp { 2.0 } else { 0.0 }), round + 2.0, Stroke::new(w, col), egui::StrokeKind::Outside);
    }

    for (m, at) in &l.heads {
        p.text(
            pos2(at.x / z, (at.y + slide) / z),
            egui::Align2::LEFT_BOTTOM,
            &g.mons[*m].label,
            FontId::proportional(12.0),
            Color32::from_white_alpha((if *m == 0 { 200.0 } else { 140.0 } * k) as u8),
        );
    }

    // The grid's cards: those settled first, a thrown one, a carried one on top.
    let view: Vec<usize> = match g.pan {
        Some(_) => (0..s.cards.len()).filter(|&i| g.shown.contains_key(&s.cards[i].address)).collect(),
        None => g.in_view(&s.cards),
    };
    let mut order: Vec<usize> = view.clone();
    order.sort_by_key(|&i| map && s.cards[i].top);
    if let Some(c) = g.carry {
        order.retain(|&i| i != c);
        order.push(c);
    }
    if let Some(GKind::Carry(c, _)) = g.drag.as_ref().map(|d| d.kind) {
        order.retain(|&i| i != c);
        order.push(c);
    }
    if let Some((i, _)) = s.throw {
        order.retain(|&j| j != i);
        order.push(i);
    }
    let chosen = match leave.and(g.leave.as_ref()) {
        Some((_, _, Some(w))) => Some(*w),
        _ => None,
    };
    if let Some(c) = chosen {
        order.retain(|&i| i != c);
        order.push(c);
    }
    let bare: Vec<f32> = match g.pan {
        Some((at, _)) => g.passing(at).into_iter().filter(|d| !s.cards.iter().any(|c| c.ws == d.0)).map(|d| d.1).collect(),
        None if view.is_empty() => vec![0.0],
        None => Vec::new(),
    };
    for off in bare.into_iter().filter(|_| g.carry.is_none() && leave.is_none()) {
        p.text(
            pt(l.area, z).center() + vec2(off * screen.width(), 0.0),
            egui::Align2::CENTER_CENTER,
            "Пустой стол",
            FontId::proportional(20.0),
            Color32::from_white_alpha((120.0 * k) as u8),
        );
    }
    // What does not fit goes no further than the desks' row.
    let whole = ui.clip_rect();
    if map && k > 0.5 {
        let over = l.row.first().map_or(screen.bottom(), |r| (r.1.top() - 24.0 * z) / z);
        let end = screen.bottom() + (over - screen.bottom()) * (k * 2.0 - 1.0);
        let on = Rect::from_min_max(screen.min, pos2(screen.right(), end));
        if g.carry.is_none() && !g.drag.as_ref().is_some_and(|d| matches!(d.kind, GKind::Carry(..))) {
            ui.set_clip_rect(whole.intersect(on));
        }
    }
    let mut looks = None;
    if map {
        // Where the screen looks now.
        if let Some(there) = g.looks(&s.cards, l.area)
            && g.pan.is_none()
            && leave.is_none()
            && g.spread.is_none()
        {
            let r = if s.coming() { lerp_rect(screen, there, k) } else { there };
            looks = Some(pt(r, z));
        }
        if let Some(r) = g.slot(&s.cards, l.area).filter(|_| browsing) {
            let r = pt(r, z);
            ui.painter().rect_filled(r, 10.0, Color32::from_rgba_unmultiplied(150, 190, 255, 40));
            ui.painter().rect_stroke(r, 10.0, Stroke::new(1.5, accent), egui::StrokeKind::Inside);
        }
    }
    let p = ui.painter().clone();
    if map && k > 0.0 && leave.is_none() {
        let r = pt(map::mode_box(l.area, z), z);
        let over = g.mouse.is_some_and(|(x, y)| map::mode_box(l.area, z).contains(pos2(x, y)));
        let a = |v: f32| Color32::from_white_alpha((v * k) as u8);
        p.rect_filled(r, r.height() / 2.0, a(if over { 46.0 } else { 24.0 }));
        p.text(r.center(), egui::Align2::CENTER_CENTER, if g.sticky { "Прилипала" } else { "Свободно" }, FontId::proportional(13.0), a(if over { 240.0 } else { 190.0 }));
    }
    for i in order {
        let card = &s.cards[i];
        let Some(mut r) = g.shown.get(&card.address).copied() else { continue };
        let mut alpha = 1.0;
        // (Small ones are not to look like pills.)
        let mut round = if map { map::round_of(r.height() / z) } else { 10.0 };
        let mut label = k;
        if let Some(q) = leave {
            // Back into their places.
            if let (Some((from, ws, _)), Some(to)) = (&g.leave, g.place(card))
                && card.ws == *ws
                && g.mon_of(*ws) == 0
            {
                let a = from.get(&card.address).copied().unwrap_or(r);
                r = lerp_rect(a, to, q);
                round *= 1.0 - q;
            } else {
                alpha = 1.0 - q;
            }
            label = 0.0;
        }
        if let Some(b) = g.born.get(&card.address) {
            alpha *= ease(b.elapsed().as_secs_f32() / 0.18);
        }
        if let Some((ti, t)) = s.throw
            && ti == i
        {
            let q = ease(t.elapsed().as_secs_f32() / THROW);
            r = r.translate(vec2(0.0, -sh * 0.3 * q));
            alpha *= 1.0 - q;
            label = 0.0;
        }
        if alpha <= 0.0 {
            continue;
        }
        let rp = pt(r, z);
        let fade = Color32::from_white_alpha((255.0 * alpha) as u8);
        match s.pics[i].first() {
            Some(pic) => {
                egui::Image::new((pic.id, pic.px)).corner_radius(round).tint(fade).paint_at(ui, rp);
            }
            None => {
                p.rect_filled(rp, round, Color32::from_rgba_unmultiplied(34, 34, 42, (255.0 * alpha) as u8));
                let icon = icons.get(&card.class).and_then(Option::as_ref);
                match icon {
                    Some(tex) => {
                        let sz = (rp.height() * 0.3).min(64.0);
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        p.image(tex.id(), Rect::from_center_size(rp.center(), vec2(sz, sz)), uv, fade);
                    }
                    None => {
                        p.text(rp.center(), egui::Align2::CENTER_CENTER, &card.class, FontId::proportional(18.0), fade);
                    }
                }
            }
        }
        let carried = g.carry == Some(i) || matches!(g.drag.as_ref().map(|d| d.kind), Some(GKind::Carry(c, _)) if c == i);
        let focused = g.focus == Spot::Win(i) && browsing && s.throw.is_none();
        if (focused && !map) || carried {
            p.rect_stroke(rp.expand(3.0), round + 3.0, Stroke::new(2.5, accent), egui::StrokeKind::Outside);
        }
        if map && card.top && !focused && !carried {
            // Else it melts into the one under it.
            p.rect_stroke(rp, round, Stroke::new(1.0, Color32::from_white_alpha((70.0 * label * alpha) as u8)), egui::StrokeKind::Inside);
        }
        if map && !carried {
            let icon = icons.get(&card.class).and_then(Option::as_ref);
            map::label(ui, card, rp, icon, focused || g.hover == Some(Spot::Win(i)), label * alpha);
        }
        // Title and icon above it.
        if label > 0.0 && !carried && !map {
            let la = (label * alpha * 255.0) as u8;
            let name = if card.title.is_empty() { &card.class } else { &card.title };
            let icon = icons.get(&card.class).and_then(Option::as_ref);
            let indent = if icon.is_some() { ICON + 8.0 } else { 0.0 };
            let mut job = egui::text::LayoutJob::single_section(
                name.clone(),
                egui::TextFormat::simple(FontId::proportional(14.0), Color32::from_white_alpha(la)),
            );
            job.wrap = egui::text::TextWrapping { max_width: (rp.width() - indent - 26.0).max(20.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
            let galley = p.layout_job(job);
            let at = pos2(rp.left(), rp.top() - 9.0 - galley.size().y.max(ICON) / 2.0 - galley.size().y / 2.0);
            if let Some(tex) = icon {
                let c = pos2(at.x + ICON / 2.0, at.y + galley.size().y / 2.0);
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                p.image(tex.id(), Rect::from_center_size(c, vec2(ICON, ICON)), uv, Color32::from_white_alpha(la));
            }
            p.galley(at + vec2(indent, 0.0), galley, Color32::WHITE);
        }
        // The edges in hand, or under the mouse.
        let held = match g.drag.as_ref().map(|d| d.kind) {
            Some(GKind::Size(j, e)) => Some((j, e)),
            Some(_) => None,
            None => g.edge.filter(|_| browsing),
        };
        if let Some((_, [le, te, re, be])) = held.filter(|h| h.0 == i) {
            let (r, st) = (rp.shrink(1.0), Stroke::new(4.0, accent));
            for (on, a, b) in [(le, r.left_top(), r.left_bottom()), (te, r.left_top(), r.right_top()), (re, r.right_top(), r.right_bottom()), (be, r.left_bottom(), r.right_bottom())] {
                if on {
                    p.line_segment([a, b], st);
                }
            }
        }
        // The mouse over a card: its close button.
        if browsing && g.hover == Some(Spot::Win(i)) && g.drag.is_none() && g.carry.is_none() {
            let b = pt(close_box(r, z, map), z);
            let over = g.mouse.is_some_and(|(x, y)| close_box(r, z, map).contains(pos2(x, y)));
            p.circle_filled(b.center(), b.width() / 2.0, if over { Color32::from_rgb(210, 60, 60) } else { Color32::from_rgba_unmultiplied(20, 20, 26, 230) });
            let c = b.center();
            let d = b.width() * 0.2;
            let st = Stroke::new(1.8, Color32::WHITE);
            p.line_segment([c + vec2(-d, -d), c + vec2(d, d)], st);
            p.line_segment([c + vec2(-d, d), c + vec2(d, -d)], st);
        }
    }

    // Over them all, or the next one would cover a side of it.
    if map && leave.is_none() && g.carry.is_none() && !matches!(g.drag.as_ref().map(|d| d.kind), Some(GKind::Carry(..))) {
        let round = |r: Rect| map::round_of(r.height());
        if let Some(r) = looks {
            p.rect_stroke(r, round(r), Stroke::new(1.5, Color32::from_white_alpha((110.0 * k) as u8)), egui::StrokeKind::Outside);
        }
        if let Some(r) = g.ring_at().filter(|_| browsing && s.throw.is_none()) {
            let r = pt(r, z);
            p.rect_stroke(r, round(r), Stroke::new(2.5, accent), egui::StrokeKind::Outside);
        }
    }

    ui.set_clip_rect(whole);
    let p = ui.painter().clone();

    // The bar over it all, hints at the bottom.
    let fs = s.current.and_then(|i| s.cards.get(i)).is_some_and(|c| c.fullscreen);
    let full = match (s.phase, leave) {
        _ if s.coming() && fs => k,
        (_, Some(q)) if chosen.and_then(|i| s.cards.get(i)).is_some_and(|c| c.fullscreen) => 1.0 - q,
        _ => 1.0,
    };
    crate::bar::paint_over(ui, z, full, walls.under_dock(screen, full, k));
    if k > 0.0 {
        let hint = if g.carry.is_some() && g.target.is_some() {
            if s.by == By::Keys { "стрелки: куда    PgUp PgDn стол    Enter положить сюда    Esc отмена" } else { "крестовина: куда    LB RB стол    A положить сюда    B отмена" }
        } else if g.carry.is_some() {
            if s.by == By::Keys { "←→ стол    Enter положить сюда    Esc отмена" } else { "←→ стол    A положить сюда    B отмена" }
        } else if map && s.by == By::Fingers {
            "2 или 4 пальца: к окну в ту сторону    развести: крупнее, быстро или до конца — открыть    щипок: мельче, из общего вида — назад    3 пальца: столы"
        } else if map && s.by == By::Mouse {
            "щелчок: открыть, мимо — назад    тащить: на другое место или стол, за край — размер    колесо: масштаб, над столами — столы    средняя кнопка: закрыть"
        } else if map && s.by == By::Keys {
            "стрелки: по карте    Enter открыть    Esc назад    Del закрыть    Пробел переставить    PgUp PgDn столы    + − 0 масштаб    M свободно или прилипала"
        } else if map {
            "A открыть    B назад    Y закрыть    X переставить    LB RB столы    касание: открыть, перетащить"
        } else if s.by == By::Mouse {
            "щелчок: открыть, мимо — назад    средняя кнопка: закрыть    колесо: столы    тащить: на другой стол"
        } else if s.by == By::Keys {
            "Enter открыть    Esc назад    Tab следующее    Del закрыть    Пробел перенести на стол    PgUp PgDn столы"
        } else {
            "A открыть    B назад    Y закрыть    X перенести на стол    LB RB столы    касание: открыть, перетащить на стол, вверх — закрыть"
        };
        p.text(
            pos2(screen.center().x, l.hint_y / z),
            egui::Align2::CENTER_BOTTOM,
            hint,
            FontId::proportional(HINT),
            Color32::from_white_alpha((150.0 * k) as u8),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_fits_and_keeps_order() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 500.0));
        let sizes = vec![(1200.0, 700.0); 5];
        let list: Vec<usize> = (10..15).collect();
        let g = grid(&list, &sizes, area, 30.0, 20.0);
        assert_eq!(g.iter().map(|(i, _)| *i).collect::<Vec<_>>(), list);
        for (_, r) in &g {
            assert!(area.expand(0.5).contains_rect(*r), "{r:?}");
        }
        // Two rows for five wide windows.
        let tops: std::collections::BTreeSet<i32> = g.iter().map(|(_, r)| r.top() as i32).collect();
        assert_eq!(tops.len(), 2);
        // One window: not bigger than MOST of itself.
        let one = grid(&[0], &[(1000.0, 400.0)], area, 30.0, 20.0);
        assert!(one[0].1.width() <= 1000.0 * MOST + 0.5);
    }
}
