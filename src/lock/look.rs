//! How the lock looks: the wallpaper (or what was on the screen, blurred),
//! the clock, what came meanwhile, what plays. It comes and goes piece by
//! piece; asked for the password, the clock makes way for the field.

use super::{DAYS, MONTHS, notes_word, now};
use crate::media::Player;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, TextureId, Vec2, pos2, vec2};
use std::time::{Duration, Instant};

const FG: Color32 = Color32::from_rgb(240, 242, 248);
const DIM: Color32 = Color32::from_rgb(200, 205, 216);
const BAD: Color32 = Color32::from_rgb(255, 140, 130);

/// One piece's coming, and how much later the next one is.
const COME: f32 = 0.55;
const STEP: f32 = 0.09;
/// The background's.
const COME_BACK: f32 = 0.6;
/// All of it is there.
const ALL: f32 = COME + STEP * 6.0;
/// The digits' turn.
const TURN: f32 = 0.45;

fn out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn both(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

/// What the lock does from frame to frame.
pub struct View {
    born: Instant,
    /// 0 at rest, 1 asked for the password; the shell's keyboard up.
    pub ask: f32,
    pub keys: f32,
    /// The living picture has come over the still one.
    pub live: f32,
    to: (f32, f32, f32),
    last: Instant,
    /// The clock's words, those before, since when.
    clock: (String, String, Instant),
    /// What plays, or did while locked.
    player: Option<Player>,
    cover: Option<(u64, egui::TextureHandle)>,
    looked: Option<Instant>,
    /// At a real keyboard.
    pub typing: bool,
    /// No player: nothing plays before a shell runs.
    quiet: bool,
    /// A finger opens it too.
    pub print: bool,
    /// Where the player's buttons are.
    pub hits: Vec<(Rect, &'static str)>,
}

impl Default for View {
    fn default() -> View {
        let t = Instant::now();
        View {
            born: t,
            ask: 0.0,
            keys: 0.0,
            live: 0.0,
            to: (0.0, 0.0, 0.0),
            last: t,
            clock: (String::new(), String::new(), t),
            player: None,
            cover: None,
            looked: None,
            typing: false,
            quiet: false,
            print: false,
            hits: Vec::new(),
        }
    }
}

impl View {
    /// Without a player.
    pub fn quiet() -> View {
        View { quiet: true, ..View::default() }
    }

    /// It comes from now on.
    pub fn begin(&mut self) {
        self.born = Instant::now();
    }

    pub fn moving(&self) -> bool {
        let off = |a: f32, b: f32| (a - b).abs() > 0.001;
        self.born.elapsed().as_secs_f32() < ALL + 0.05
            || self.clock.2.elapsed().as_secs_f32() < TURN + 0.05
            || off(self.ask, self.to.0)
            || off(self.keys, self.to.1)
            || off(self.live, self.to.2)
    }

    /// Before each frame: what is up now.
    pub fn step(&mut self, ctx: &egui::Context, asking: bool, keys: bool, live: bool) {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        self.to = (asking as u8 as f32, keys as u8 as f32, live as u8 as f32);
        let go = |v: &mut f32, to: f32, speed: f32| {
            *v += (to - *v) * (1.0 - (-dt * speed).exp());
            if (*v - to).abs() < 0.002 {
                *v = to;
            }
        };
        go(&mut self.ask, self.to.0, 11.0);
        go(&mut self.keys, self.to.1, 13.0);
        go(&mut self.live, self.to.2, 6.0);
        let words = time();
        if words != self.clock.0 {
            let old = std::mem::replace(&mut self.clock.0, words);
            if !old.is_empty() {
                self.clock.2 = Instant::now();
            }
            self.clock.1 = if old.is_empty() { self.clock.0.clone() } else { old };
        }
        if self.looked.is_none_or(|t| t.elapsed() >= Duration::from_millis(900)) {
            self.looked = Some(Instant::now());
            // The panel, closing, stops it: asked again and again.
            self.typing = crate::devices::at_keys();
            if !self.quiet {
                crate::media::watch(true);
                self.player = crate::media::now(self.player.as_ref().map(|p| p.bus.as_str()));
            }
        }
        match self.player.as_ref().and_then(|p| p.pic.as_ref()) {
            Some(pic) if self.cover.as_ref().is_none_or(|c| c.0 != pic.id) => {
                self.cover = Some((pic.id, ctx.load_texture("lock-cover", (*pic.img).clone(), egui::TextureOptions::LINEAR)));
            }
            None => self.cover = None,
            _ => {}
        }
    }

    /// Look at the player again at the next frame.
    pub fn look(&mut self) {
        self.looked = None;
    }

    /// The player shown (its name on the bus).
    pub fn plays(&self) -> Option<&str> {
        self.player.as_ref().map(|p| p.bus.as_str())
    }

    /// The `n`th piece: how much of it is there.
    pub fn come(&self, n: f32) -> f32 {
        out((self.born.elapsed().as_secs_f32() - 0.12 - STEP * n) / COME)
    }
}

/// Textures with their sizes.
type Pic = Option<(TextureId, Vec2)>;

/// What is behind it on one monitor.
#[derive(Default, Clone, Copy)]
pub struct Pics {
    /// The screen as it was: it comes out of it.
    pub shot: Pic,
    pub sharp: Pic,
    pub soft: Pic,
    /// Blurred as it goes on.
    pub live: Pic,
    /// At rest the wallpaper itself.
    pub wall: bool,
}

/// The part of a picture that fills `screen`, `zoom` times closer.
fn cover(screen: Rect, size: Vec2, zoom: f32) -> Rect {
    let f = (screen.width() / size.x).max(screen.height() / size.y) * zoom;
    Rect::from_center_size(pos2(0.5, 0.5), vec2(screen.width() / (size.x * f), screen.height() / (size.y * f)))
}

/// Where the password's field is.
#[derive(Clone, Copy)]
pub struct Place {
    pub at: Pos2,
    pub k: f32,
}

/// The heights of it all on a screen so high: the clock's middle, its size,
/// the field. `keys`: the keyboard's top, how much it is up.
fn heights(h: f32, ask: f32, keys: (f32, f32)) -> (f32, f32, f32) {
    let rest = (h * 0.175, h * 0.15);
    let asked = (h * 0.24, h * 0.105);
    let above = (keys.0 * 0.27, (h * 0.105).min(keys.0 * 0.22));
    // Higher with the keyboard, but clear of the date.
    let under = above.0 + above.1 * 0.5 + 10.0 + (h * 0.019).max(12.0) * 1.3 + 38.0;
    let field = mix(h * 0.5, (keys.0 * 0.5).max(under), keys.1);
    let at = |a: f32, b: f32, c: f32| mix(a, mix(b, c, keys.1), ask);
    (at(rest.0, asked.0, above.0), at(rest.1, asked.1, above.1), field)
}

/// The lock but for the password's field: returns where that is.
/// `zoom`: logical px to a point; `main`: the monitor that asks; `keys`: the
/// top of the shell's keyboard; `gone`: how far it has left (1: all).
pub fn draw(ui: &mut egui::Ui, v: &mut View, pics: &Pics, zoom: f32, main: bool, keys: f32, say: Option<&str>, gone: f32) -> Place {
    let p = ui.painter().clone();
    let screen = ui.ctx().content_rect();
    let (ask, up) = if main { (v.ask, v.keys) } else { (0.0, 0.0) };
    behind(&p, screen, v, pics, ask, gone);

    let left = 1.0 - both(gone * 1.4);
    let rise = -both(gone) * 40.0;
    let mid = screen.center().x;
    let h = screen.height();
    let (cy, size, field) = heights(h, ask, (keys, up));

    let (y, fs) = head(&p, screen, v, (cy, size), ask, left, rise);

    // What came meanwhile: how many, from whom; never what.
    let rest = 1.0 - both(ask * 1.6);
    let apps = crate::notes::unread_by_app();
    let n: usize = apps.iter().map(|a| a.1).sum();
    if n > 0 && rest > 0.0 {
        let k = v.come(2.0);
        let mut who: Vec<String> = apps.iter().take(3).map(|(a, c)| if *c > 1 { format!("{a} ({c})") } else { a.clone() }).collect();
        if apps.len() > 3 {
            who.push("…".into());
        }
        let mut q = p.clone();
        q.multiply_opacity(k * left * rest);
        let g = q.layout_no_wrap(format!("{n} {}: {}", notes_word(n), who.join(", ")), FontId::proportional(15.0), FG);
        let r = Rect::from_center_size(pos2(mid, y + fs + 44.0 + (1.0 - k) * 24.0), g.size() + vec2(34.0, 16.0));
        glass(&q, r, r.height() / 2.0);
        q.galley(r.min + vec2(17.0, 8.0), g, FG);
    }

    // What plays, at the bottom.
    v.hits.clear();
    let k = v.come(3.0) * (1.0 - both(up * 1.5));
    if main && k * left > 0.0 && v.player.is_some() {
        let mut q = p.clone();
        q.multiply_opacity(k * left);
        let w = 340.0f32.min(screen.width() - 32.0);
        let r = Rect::from_center_size(pos2(mid, screen.bottom() - 112.0 + (1.0 - k) * 24.0 - rise), vec2(w, 68.0));
        player(&q, r, v);
    }

    // How it opens, at the very bottom.
    let k = v.come(4.0) * rest;
    let mut q = p.clone();
    q.multiply_opacity(k * left);
    let y = screen.bottom() - 40.0 + (1.0 - k) * 16.0 - rise;
    match say {
        Some(s) => {
            shaded(&q, pos2(mid, y), Align2::CENTER_CENTER, s, 16.0, BAD);
        }
        None => {
            let two = v.player.as_ref().filter(|_| main && !v.typing).map(|p| if p.playing { "пауза" } else { "играть" });
            let mut row = vec![(if v.typing { "Enter" } else { "A" }, "разблокировать")];
            if main && v.print {
                row.push(("", "или палец"));
            }
            row.extend(two.map(|w| ("Y", w)));
            hints(&q, pos2(mid, y), &row);
        }
    }

    let mut q = p.clone();
    q.multiply_opacity(v.come(2.0) * left);
    crate::bar::corner(&q, screen, zoom);
    Place { at: pos2(mid, screen.top() + field + (1.0 - ask) * 34.0 + rise), k: ask * left }
}

/// The clock and the date under it, `at` so high and so big; returns the
/// date's top and its size.
fn head(p: &Painter, screen: Rect, v: &View, at: (f32, f32), ask: f32, left: f32, rise: f32) -> (f32, f32) {
    let (cy, size) = at;
    let (mid, h) = (screen.center().x, screen.height());
    let k = v.come(0.0);
    let mut q = p.clone();
    q.multiply_opacity(k * left);
    let accent = crate::theme::get().colors[1];
    let tint = |c: Color32, a: f32| {
        let m = |x: u8, y: u8| mix(x as f32, y as f32, a) as u8;
        Color32::from_rgb(m(c.r(), accent.r()), m(c.g(), accent.g()), m(c.b(), accent.b()))
    };
    let cy = screen.top() + cy + (1.0 - k) * 30.0 + rise;
    clock(&q, pos2(mid, cy), size * mix(0.94, 1.0, k), h * 0.15, tint(FG, 0.45), v);

    // The date under it.
    let k = v.come(1.0);
    let mut q = p.clone();
    q.multiply_opacity(k * left);
    let tm = now();
    let date = format!("{}, {} {}", DAYS[tm.tm_wday.clamp(0, 6) as usize], tm.tm_mday, MONTHS[tm.tm_mon.clamp(0, 11) as usize]);
    let y = cy + size * 0.5 + 10.0 + (1.0 - k) * 24.0;
    let fs = mix(h * 0.026, h * 0.019, ask).max(12.0);
    shaded(&q, pos2(mid, y), Align2::CENTER_TOP, &date, (fs * 2.0).round() / 2.0, FG);

    (y, fs)
}

/// The choice of a shell (src/select_ui.rs) is on the same wallpaper, blurred,
/// under the same clock: `v.ask`: of the cards (0) or of the password (1),
/// `v.keys`: with the keyboard up. Returns where the date ends.
pub fn choice(ui: &mut egui::Ui, v: &View, pics: &Pics) -> f32 {
    let p = ui.painter().clone();
    let screen = ui.ctx().content_rect();
    behind(&p, screen, v, pics, 1.0, 0.0);
    let h = screen.height();
    let (cy, size, _) = heights(h, 1.0, (h * KEYS, v.keys));
    let (y, fs) = head(&p, screen, v, (cy * mix(0.8, 1.0, v.ask.max(v.keys)), size), 1.0, 1.0, 0.0);
    y + fs * 1.3
}

/// About where the shell's keyboard begins.
const KEYS: f32 = 0.52;

/// Where the field is there; `up`: the keyboard.
pub fn field(h: f32, up: f32) -> f32 {
    heights(h, 1.0, (h * KEYS, up)).2
}

fn behind(p: &Painter, screen: Rect, v: &View, pics: &Pics, ask: f32, gone: f32) {
    let come = both(v.born.elapsed().as_secs_f32() / COME_BACK);
    let left = 1.0 - both(gone);
    let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    let image = |t: TextureId, uv: Rect, a: f32| {
        if a > 0.002 {
            p.image(t, screen, uv, Color32::from_white_alpha((255.0 * a.clamp(0.0, 1.0)).round() as u8));
        }
    };
    // Out of the screen as it was; gone, what is under it shows.
    if come < 1.0 && gone <= 0.0 {
        match pics.shot {
            Some((t, _)) => image(t, whole, 1.0),
            None => {
                p.rect_filled(screen, 0.0, Color32::BLACK);
            }
        }
    }
    let here = come * left;
    // It settles as it comes, and is a little closer when asked.
    let close = |k: f32| 1.0 + 0.05 * (1.0 - out(v.born.elapsed().as_secs_f32() / 1.0)) + 0.03 * k + 0.05 * both(gone);
    let soft = if pics.wall { ask } else { 1.0 };
    let none = pics.sharp.is_none() && pics.soft.is_none() && (pics.live.is_none() || v.live < 1.0);
    if none {
        let mut mesh = egui::Mesh::default();
        let (a, b) = (Color32::from_rgb(26, 30, 46).gamma_multiply(here), Color32::from_rgb(9, 10, 15).gamma_multiply(here));
        for (at, c) in [(screen.left_top(), a), (screen.right_top(), a), (screen.right_bottom(), b), (screen.left_bottom(), b)] {
            mesh.colored_vertex(at, c);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        p.add(mesh);
    }
    if pics.wall && let Some((t, size)) = pics.sharp {
        // Fully blurred it is not seen: not drawn under half of it leaving.
        if soft < 1.0 || pics.soft.is_none() {
            image(t, cover(screen, size, close(ask)), here);
        }
    }
    if let Some((t, size)) = pics.soft {
        image(t, cover(screen, size, close(ask)), here * soft);
    }
    if let Some((t, size)) = pics.live {
        image(t, cover(screen, size, close(ask)), here * v.live);
    }
    // Darker, more so where there is text.
    let dim = if pics.wall { mix(60.0, 105.0, ask) } else { 110.0 };
    p.rect_filled(screen, 0.0, Color32::from_black_alpha((dim * here) as u8));
    let shade = |top: bool, tall: f32, a: f32| {
        let c = Color32::from_black_alpha((a * here) as u8);
        let (y0, y1) = if top { (screen.top(), screen.top() + tall) } else { (screen.bottom(), screen.bottom() - tall) };
        let mut m = egui::Mesh::default();
        for (x, y, c) in [(screen.left(), y0, c), (screen.right(), y0, c), (screen.right(), y1, Color32::TRANSPARENT), (screen.left(), y1, Color32::TRANSPARENT)] {
            m.colored_vertex(pos2(x, y), c);
        }
        m.add_triangle(0, 1, 2);
        m.add_triangle(0, 2, 3);
        p.add(m);
    };
    shade(true, screen.height() * 0.5, 80.0);
    shade(false, screen.height() * 0.35, 110.0);
}

/// See-through, with a thin edge: over the blur and over the wallpaper.
pub fn glass(p: &Painter, r: Rect, round: f32) {
    p.rect_filled(r, round, Color32::from_black_alpha(70));
    p.rect_filled(r, round, Color32::from_white_alpha(16));
    p.rect_stroke(r, round, Stroke::new(1.0, Color32::from_white_alpha(38)), StrokeKind::Inside);
}

/// Text with a soft shadow: it lies on any wallpaper.
pub fn shaded(p: &Painter, at: Pos2, align: Align2, text: &str, size: f32, c: Color32) -> Rect {
    let font = FontId::proportional(size);
    for d in [vec2(0.0, 1.5), vec2(0.0, 0.8)] {
        p.text(at + d, align, text, font.clone(), Color32::from_black_alpha(90));
    }
    p.text(at, align, text, font, c)
}

/// Buttons and what they do, side by side, their middle at `at`. No key: the
/// fingerprint reader.
pub fn hints(p: &Painter, at: Pos2, row: &[(&str, &str)]) {
    const GAP: f32 = 26.0;
    let made: Vec<_> = row
        .iter()
        .map(|(key, words)| {
            let k = p.layout_no_wrap((*key).to_owned(), FontId::proportional(13.0), FG);
            let w = p.layout_no_wrap((*words).to_owned(), FontId::proportional(16.0), DIM);
            (key.is_empty(), vec2((k.size().x + 16.0).max(26.0), 26.0), k, w)
        })
        .collect();
    let wide = |m: &(bool, Vec2, _, std::sync::Arc<egui::Galley>)| m.1.x + 10.0 + m.3.size().x;
    let all = made.iter().map(wide).sum::<f32>() + GAP * (row.len().max(1) - 1) as f32;
    let mut x = at.x - all / 2.0;
    for m in made {
        let next = x + wide(&m) + GAP;
        let (reader, cap, k, w) = m;
        let r = Rect::from_min_size(pos2(x, at.y - cap.y / 2.0), cap);
        if reader {
            crate::auth::print_icon(p, r.center() + vec2(0.0, 1.0), 24.0, FG);
        } else {
            glass(p, r, 8.0);
            p.galley(r.center() - k.size() / 2.0, k, FG);
        }
        p.galley(pos2(r.right() + 10.0, at.y - w.size().y / 2.0), w, DIM);
        x = next;
    }
}

fn time() -> String {
    let c = crate::config::Config::load();
    crate::bar::clock_of(&now(), c.clock_12, false, "none")
}

/// The clock `size` high about `at`; the digits that change roll over.
/// `most`: the biggest it is drawn: letters are made for a few sizes only,
/// and scaled between.
fn clock(p: &Painter, at: Pos2, size: f32, most: f32, c: Color32, v: &View) {
    let made = [0.5, 0.72, 1.0].map(|k| (most * k).round()).into_iter().find(|m| *m >= size - 0.5).unwrap_or(most.round());
    let k = size / made;
    let font = FontId::proportional(made);
    let glyph = |ch: char, f: &FontId| p.layout_no_wrap(ch.to_string(), f.clone(), c);
    let digit = ('0'..='9').map(|d| glyph(d, &font).size().x).fold(0.0, f32::max);
    // "AM" after it is small.
    let (time, half) = v.clock.0.split_once(' ').unwrap_or((&v.clock.0, ""));
    let old: Vec<char> = v.clock.1.split(' ').next().unwrap_or_default().chars().collect();
    let wide = |ch: char| if ch.is_ascii_digit() { digit } else { digit * 0.5 };
    let whole: f32 = time.chars().map(wide).sum::<f32>() * k;
    let turn = both(v.clock.2.elapsed().as_secs_f32() / TURN);
    let mut x = at.x - whole / 2.0;
    let same = old.len() == time.chars().count();
    for (i, ch) in time.chars().enumerate() {
        let w = wide(ch) * k;
        let put = |ch: char, up: f32, a: f32| {
            let g = glyph(ch, &font);
            let o = pos2(x + w / 2.0, at.y + up * size * 0.45) - g.size() * k / 2.0;
            let mut q = p.clone();
            q.multiply_opacity(a);
            // No bold letters among ours: drawn a hair apart they are.
            let fat = made * 0.009;
            let put = |d: Vec2, c: Color32| {
                let mut s = egui::Shape::galley_with_override_text_color(Pos2::ZERO, g.clone(), c);
                s.transform(egui::emath::TSTransform::new(o.to_vec2() + d * k, k));
                q.add(s);
            };
            put(vec2(0.0, made * 0.02), Color32::from_black_alpha(70));
            for d in [vec2(-fat, 0.0), vec2(fat, 0.0), vec2(0.0, -fat), vec2(0.0, fat)] {
                put(d, c);
            }
        };
        let was = old.get(i).copied().filter(|o| same && *o != ch);
        match was {
            Some(o) if turn < 1.0 => {
                put(o, -turn, 1.0 - turn);
                put(ch, 1.0 - turn, turn);
            }
            _ => put(ch, 0.0, 1.0),
        }
        x += w;
    }
    if !half.is_empty() {
        shaded(p, pos2(x + 8.0, at.y + size * 0.3), Align2::LEFT_BOTTOM, half, (size * 0.2).round().max(10.0), c);
    }
}

fn player(p: &Painter, r: Rect, v: &mut View) {
    let Some(pl) = v.player.clone() else { return };
    glass(p, r, 18.0);
    let pic = Rect::from_min_size(r.min + vec2(9.0, 9.0), Vec2::splat(50.0));
    match &v.cover {
        Some((_, t)) => {
            let mut s = egui::epaint::RectShape::filled(pic, 11.0, Color32::WHITE);
            s = s.with_texture(t.id(), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)));
            p.add(s);
        }
        None => {
            p.rect_filled(pic, 11.0, Color32::from_white_alpha(24));
            p.text(pic.center(), Align2::CENTER_CENTER, "♪", FontId::proportional(24.0), DIM);
        }
    }
    // Its buttons, from the right.
    let mut x = r.right() - 28.0;
    let mut put = |what: &'static str, x: f32| {
        let c = pos2(x, r.center().y);
        icon(p, c, what, pl.playing);
        v.hits.push((Rect::from_center_size(c, vec2(38.0, 48.0)), what));
    };
    if pl.next {
        put("next", x);
        x -= 38.0;
    }
    put("play", x);
    x -= 38.0;
    if pl.prev {
        put("prev", x);
        x -= 38.0;
    }
    let room = (x + 14.0 - pic.right() - 12.0).max(20.0);
    let line = |t: &str, size: f32, c: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(t.to_owned(), FontId::proportional(size), c);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        p.layout_job(job)
    };
    let title = line(if pl.title.is_empty() { &pl.app } else { &pl.title }, 14.5, FG);
    let by = if pl.artist.is_empty() { if pl.title.is_empty() { "" } else { &pl.app } } else { &pl.artist };
    let left = pic.right() + 12.0;
    if by.is_empty() {
        p.galley(pos2(left, r.center().y - title.size().y / 2.0), title, FG);
    } else {
        let by = line(by, 12.0, DIM);
        let y = r.center().y - (title.size().y + by.size().y + 2.0) / 2.0;
        let below = y + title.size().y + 2.0;
        p.galley(pos2(left, y), title, FG);
        p.galley(pos2(left, below), by, DIM);
    }
}

fn icon(p: &Painter, c: Pos2, what: &str, playing: bool) {
    let bar = |x: f32, h: f32| {
        p.rect_filled(Rect::from_center_size(c + vec2(x, 0.0), vec2(3.5, h)), 1.2, FG);
    };
    let tri = |x: f32, w: f32, h: f32| {
        let pts = vec![c + vec2(x, -h / 2.0), c + vec2(x + w, 0.0), c + vec2(x, h / 2.0)];
        // Clockwise either way, or its soft edge is on the wrong side.
        let pts = if w < 0.0 { pts.into_iter().rev().collect() } else { pts };
        p.add(egui::Shape::convex_polygon(pts, FG, Stroke::NONE));
    };
    match what {
        "play" if playing => {
            bar(-4.0, 18.0);
            bar(4.0, 18.0);
        }
        "play" => tri(-5.5, 14.0, 18.0),
        "next" => {
            tri(-6.0, 10.0, 13.0);
            bar(6.0, 13.0);
        }
        _ => {
            tri(6.0, -10.0, 13.0);
            bar(-6.0, 13.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_lies_on_the_field() {
        // From the Ally at its biggest zoom to the laptop.
        for h in [480.0, 553.0, 720.0, 1000.0, 1250.0f32] {
            for (ask, up, top) in [(1.0, 0.0, h), (1.0, 1.0, h * 0.52)] {
                let (cy, size, field) = heights(h, ask, (top, up));
                assert!(cy - size * 0.6 > 0.0, "{h}: the clock is on the screen");
                let date = cy + size * 0.5 + 10.0 + (h * 0.019f32).max(12.0) * 1.3;
                assert!(date < field - 28.0, "{h} {up}: {date} over {field}");
                if up > 0.0 {
                    assert!(field + 28.0 + 44.0 < top, "{h}: {field} under the keyboard at {top}");
                }
            }
        }
    }
}
