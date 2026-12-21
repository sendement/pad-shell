//! What is typed in secret, as a row of shapes: a circle or a polygon with
//! soft corners for each character, of any colour and at any angle. All of
//! it is picked at random, so a shape tells nothing of what was typed.

use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, Instant};

const POP: f32 = 0.22;
const GO: f32 = 0.16;
const SHAKE: f32 = 0.42;

#[derive(Debug, Clone)]
struct Shape {
    /// 0: a circle.
    sides: u32,
    color: Color32,
    size: f32,
    turn: f32,
    born: Instant,
    gone: Option<Instant>,
    /// Where it is now, from the row's left; it glides to its place.
    x: Option<f32>,
}

#[derive(Debug, Default)]
pub struct Shapes {
    row: Vec<Shape>,
    shaken: Option<Instant>,
    /// Being checked: a wave goes along the row.
    pub waits: bool,
    drawn: Option<Instant>,
}

/// Random bits: each `RandomState` has keys of its own.
fn random() -> u64 {
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

impl Shape {
    fn new(not: Option<&Shape>) -> Shape {
        // Not the neighbour's colour: they would run together.
        let hues = COLORS.len() as u64;
        let mut c = COLORS[(random() % hues) as usize];
        while not.is_some_and(|n| n.color == c) {
            c = COLORS[(random() % hues) as usize];
        }
        let r = random();
        Shape {
            sides: [0, 3, 4, 5, 6, 0, 7, 3, 4, 5][(r % 10) as usize],
            color: c,
            size: 0.82 + (r >> 8 & 0xff) as f32 / 255.0 * 0.18,
            turn: (r >> 16 & 0xfff) as f32 / 4095.0 * std::f32::consts::TAU,
            born: Instant::now(),
            gone: None,
            x: None,
        }
    }
}

const COLORS: [Color32; 10] = [
    Color32::from_rgb(255, 107, 107),
    Color32::from_rgb(255, 159, 67),
    Color32::from_rgb(254, 211, 48),
    Color32::from_rgb(123, 237, 120),
    Color32::from_rgb(38, 222, 190),
    Color32::from_rgb(72, 190, 255),
    Color32::from_rgb(96, 130, 255),
    Color32::from_rgb(165, 110, 255),
    Color32::from_rgb(240, 110, 230),
    Color32::from_rgb(255, 120, 170),
];

impl Shapes {
    /// As many as there are characters now; `at`: where the caret is, so a
    /// new one comes and an old one goes where the typing is.
    pub fn follow(&mut self, n: usize, at: usize) {
        let alive: Vec<usize> = (0..self.row.len()).filter(|i| self.row[*i].gone.is_none()).collect();
        let now = alive.len();
        if n > now {
            let first = at.saturating_sub(n - now).min(now);
            let i = alive.get(first).copied().unwrap_or(self.row.len());
            for k in 0..n - now {
                let new = Shape::new((i + k).checked_sub(1).and_then(|p| self.row.get(p)));
                self.row.insert(i + k, new);
            }
        } else {
            for &i in alive.iter().skip(at.min(n)).take(now - n) {
                self.row[i].gone = Some(Instant::now());
            }
        }
    }

    /// How wide the row is in one so high.
    pub fn width(&self, h: f32) -> f32 {
        let n = self.row.iter().filter(|s| s.gone.is_none()).count() as f32;
        (n * 0.76 - 0.14).max(0.0) * h
    }

    /// Wrong: shake, and all of them go.
    pub fn wrong(&mut self) {
        self.shaken = Some(Instant::now());
        self.waits = false;
        for s in self.row.iter_mut().filter(|s| s.gone.is_none()) {
            s.gone = Some(Instant::now());
        }
    }

    pub fn moving(&self) -> bool {
        let young = |t: Instant, d: f32| t.elapsed().as_secs_f32() < d + 0.05;
        self.waits
            || self.shaken.is_some_and(|t| young(t, SHAKE))
            || self.drawn.is_some_and(|t| t.elapsed() < Duration::from_millis(60))
            || self.row.iter().any(|s| young(s.born, POP) || s.gone.is_some())
    }

    /// Sideways, after a wrong one.
    pub fn shake(&self) -> f32 {
        let t = self.shaken.map_or(1.0, |t| (t.elapsed().as_secs_f32() / SHAKE).min(1.0));
        (t * std::f32::consts::TAU * 3.0).sin() * 12.0 * (1.0 - t)
    }

    /// The row in `r`, from its left; a long one keeps the caret in sight.
    /// Returns where the caret is.
    pub fn draw(&mut self, p: &Painter, r: Rect, at: usize) -> f32 {
        self.row.retain(|s| s.gone.is_none_or(|t| t.elapsed().as_secs_f32() < GO));
        let one = r.height() * 0.62;
        let step = one + r.height() * 0.14;
        let caret = at as f32 * step;
        let shift = (caret + 6.0 - r.width()).max(0.0);
        let dt = self.drawn.map_or(1.0, |t| t.elapsed().as_secs_f32());
        let glide = 1.0 - (-dt * 22.0).exp();
        let q = p.with_clip_rect(r.expand2(vec2(4.0, 12.0)).intersect(p.clip_rect()));
        let mut i = 0;
        let mut still = true;
        for s in &mut self.row {
            let to = i as f32 * step + one / 2.0 - shift;
            let x = s.x.map_or(to, |x| x + (to - x) * glide);
            still &= (x - to).abs() < 0.3;
            s.x = Some(x);
            let k = match s.gone {
                Some(t) => 1.0 - (t.elapsed().as_secs_f32() / GO).min(1.0),
                None => {
                    i += 1;
                    spring((s.born.elapsed().as_secs_f32() / POP).min(1.0))
                }
            };
            let wave = if self.waits {
                let t = clock();
                ((t * 7.0 - x / step * 0.7).sin() * 0.5).max(0.0) * r.height() * 0.22
            } else {
                0.0
            };
            let c = pos2(r.left() + x, r.center().y - wave);
            let spin = (1.0 - k) * 1.2;
            blob(&q, c, one / 2.0 * s.size * k, s.sides, s.turn + spin, s.color.gamma_multiply(k.clamp(0.0, 1.0)));
        }
        self.drawn = if still { None } else { Some(Instant::now()) };
        r.left() + caret - shift
    }

}

/// Seconds, for the wave.
fn clock() -> f32 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// 0 to 1, a little past it on the way.
fn spring(t: f32) -> f32 {
    let u = t - 1.0;
    1.0 + 2.7 * u * u * u + 1.7 * u * u
}

/// A circle, or a regular polygon with rounded corners, within radius `r`.
fn blob(p: &Painter, c: Pos2, r: f32, sides: u32, turn: f32, col: Color32) {
    if r < 0.5 {
        return;
    }
    if sides < 3 {
        p.circle_filled(c, r * 0.92, col);
        return;
    }
    // A smaller one, drawn with a fat round-cornered outline.
    let soft = r * 0.3;
    let n = sides as f32;
    let corner = |i: u32| c + Vec2::angled(turn + i as f32 / n * std::f32::consts::TAU) * (r - soft);
    let mut pts = Vec::with_capacity(sides as usize * 7);
    for i in 0..sides {
        let out = turn + i as f32 / n * std::f32::consts::TAU;
        let half = std::f32::consts::PI / n;
        for j in 0..=6 {
            pts.push(corner(i) + Vec2::angled(out - half + half * 2.0 * j as f32 / 6.0) * soft);
        }
    }
    p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alive(s: &Shapes) -> usize {
        s.row.iter().filter(|s| s.gone.is_none()).count()
    }

    #[test]
    fn one_for_each_character() {
        let mut s = Shapes::default();
        s.follow(3, 3);
        assert_eq!(alive(&s), 3);
        let (a, c) = (s.row[0].turn, s.row[2].turn);
        // One more in the middle: the others stay as they are.
        s.follow(4, 2);
        assert_eq!((s.row[0].turn, s.row[3].turn), (a, c));
        // And away again, from where the caret is.
        s.follow(3, 1);
        assert!(s.row[1].gone.is_some());
        assert_eq!(alive(&s), 3);
        s.follow(0, 0);
        assert_eq!(alive(&s), 0);
        s.follow(2, 2);
        s.wrong();
        assert_eq!(alive(&s), 0);
        s.follow(1, 1);
        assert_eq!(alive(&s), 1);
    }

    #[test]
    fn neighbours_differ_in_colour() {
        let mut s = Shapes::default();
        for n in 1..60 {
            s.follow(n, n);
        }
        assert!(s.row.windows(2).all(|w| w[0].color != w[1].color));
    }
}
