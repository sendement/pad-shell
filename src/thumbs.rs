//! Small pictures of windows for the apps dock (src/dash.rs) and the card of
//! a workspace (src/popup.rs): taken once as they come up, or going on while
//! they are out. Nothing is captured while none of them is.
//!
//! A window is ten times its picture: drawn from the big one straight away
//! it would sparkle, so it is made smaller first, with all its sizes down
//! (mipmaps).

use crate::feed::Feed;
use crate::switcher::Gl;
use egui::{Color32, Rect, TextureId, Vec2, pos2, vec2};
use glow::HasContext;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    Off,
    /// As the window was when the picture came up.
    Still,
    #[default]
    Live,
}

impl Mode {
    pub fn of(s: &str) -> Mode {
        match s {
            "off" => Mode::Off,
            "still" => Mode::Still,
            _ => Mode::Live,
        }
    }
}

/// For the settings: the choices and their names, English and Russian.
pub const MODES: &[(&str, &str, &str)] = &[("off", "None", "Нет"), ("still", "Still", "Статичные"), ("live", "Live", "Живые")];

/// So often a live one is new; while power is saved, rarer.
const LIVE: Duration = Duration::from_millis(30);
const SPARING: Duration = Duration::from_millis(100);
/// Where capturing failed, it is tried again after so long.
const AGAIN: Duration = Duration::from_secs(60);
/// A picture of one flat colour may be of a window not drawn yet: shown only
/// if it stays so.
const BLANK: Duration = Duration::from_millis(400);

struct Small {
    tex: glow::Texture,
    id: TextureId,
    size: (u32, u32),
    /// Which of the window's pictures it was made of.
    serial: u32,
}

#[derive(Default)]
pub struct Thumbs {
    feed: Option<Feed>,
    failed: Option<Instant>,
    /// The windows asked for (their stable ids), and the feed's keys of those
    /// it has.
    keys: Vec<(String, Option<u64>)>,
    small: HashMap<u64, Small>,
    since: Option<Instant>,
    gap: Option<Duration>,
}

impl Thumbs {
    /// These windows' pictures are wanted. The GL context is current.
    pub fn show(&mut self, gl: &Gl, painter: &mut egui_glow::Painter, mode: Mode, ids: &[&str]) {
        if mode == Mode::Off || ids.is_empty() {
            return self.clear(gl, painter);
        }
        if ids.iter().all(|i| self.keys.iter().any(|k| k.0 == *i)) {
            return;
        }
        if !self.keys.iter().any(|k| ids.contains(&k.0.as_str())) {
            // Others altogether.
            self.drop_all(gl, painter);
        }
        if self.failed.is_some_and(|t| t.elapsed() < AGAIN) {
            return;
        }
        if self.feed.is_none() {
            match Feed::connect(gl) {
                Ok(f) => self.feed = Some(f),
                Err(e) => return self.fail(gl, painter, &e),
            }
        } else if let Some(Err(e)) = self.feed.as_mut().map(Feed::refresh) {
            return self.fail(gl, painter, &e);
        }
        self.gap = (mode == Mode::Live).then(|| if crate::saver::sparing() { SPARING } else { LIVE });
        self.since.get_or_insert_with(Instant::now);
        let Some(feed) = &mut self.feed else { return };
        for id in ids {
            if !self.keys.iter().any(|k| k.0 == *id) {
                self.keys.push(((*id).to_owned(), feed.add(id, false)));
            }
        }
    }

    /// What came, and what to ask for next. True: there is something new to
    /// draw. The GL context is current.
    pub fn step(&mut self, gl: &Gl, painter: &mut egui_glow::Painter) -> bool {
        let Some(feed) = &mut self.feed else { return false };
        let gap = self.gap;
        if let Err(e) = feed.poll(gl, painter, true, |_| gap) {
            self.fail(gl, painter, &e);
            return true;
        }
        let mut new = false;
        for key in self.keys.iter().filter_map(|k| k.1) {
            let serial = feed.serial(key);
            if self.small.get(&key).map_or(0, |s| s.serial) == serial {
                continue;
            }
            let Some((id, px, _)) = feed.picture(key) else { continue };
            let Some(from) = painter.texture(id) else { continue };
            let old = self.small.remove(&key);
            if let Some(s) = shrink(&gl.gl, painter, from, (px.x as u32, px.y as u32), old, serial) {
                self.small.insert(key, s);
            }
            new = true;
        }
        new
    }

    /// The window's picture; its size tells its proportions only.
    pub fn picture(&self, window: &str) -> Option<(TextureId, Vec2)> {
        let key = self.key(window)?;
        let s = self.small.get(&key)?;
        let there = self.feed.as_ref()?.picture(key)?.2;
        (there || self.old(BLANK)).then_some((s.id, vec2(s.size.0 as f32, s.size.1 as f32)))
    }

    /// There is none and there will be none soon: something else instead.
    pub fn hopeless(&self, window: &str) -> bool {
        self.picture(window).is_none() && (self.feed.is_none() || self.old(BLANK) || self.key(window).is_none())
    }

    /// How soon to look again, while they are out.
    pub fn wait(&self) -> Duration {
        let all = self.feed.as_ref().is_none_or(|f| self.keys.iter().filter_map(|k| k.1).all(|k| f.settled(k)));
        match self.gap {
            _ if !all && !self.old(Duration::from_secs(2)) => Duration::from_millis(4),
            Some(g) => g / 4,
            None => Duration::from_millis(40),
        }
    }

    pub fn any(&self) -> bool {
        self.feed.is_some()
    }

    /// None are out any more. The GL context is current.
    pub fn clear(&mut self, gl: &Gl, painter: &mut egui_glow::Painter) {
        self.drop_all(gl, painter);
        // Its connection too: nobody would read what the compositor tells.
        self.feed = None;
    }

    fn key(&self, window: &str) -> Option<u64> {
        self.keys.iter().find(|k| k.0 == window)?.1
    }

    fn old(&self, t: Duration) -> bool {
        self.since.is_some_and(|s| s.elapsed() > t)
    }

    fn drop_all(&mut self, gl: &Gl, painter: &mut egui_glow::Painter) {
        for (_, s) in self.small.drain() {
            painter.free_texture(s.id);
        }
        if let Some(f) = &mut self.feed {
            f.clear(gl, painter);
        }
        self.keys.clear();
        self.since = None;
    }

    fn fail(&mut self, gl: &Gl, painter: &mut egui_glow::Painter, e: &anyhow::Error) {
        log::info!("thumbnails: none: {e:#}");
        self.clear(gl, painter);
        self.failed = Some(Instant::now());
    }
}

/// Half as big, and with all the sizes under that. `old` is used again if it
/// fits.
fn shrink(gl: &glow::Context, painter: &mut egui_glow::Painter, from: glow::Texture, px: (u32, u32), old: Option<Small>, serial: u32) -> Option<Small> {
    let size = ((px.0 / 2).max(1), (px.1 / 2).max(1));
    let (w, h) = (size.0 as i32, size.1 as i32);
    let small = match old {
        Some(s) if s.size == size => Small { serial, ..s },
        other => {
            if let Some(s) = other {
                painter.free_texture(s.id);
            }
            let tex = unsafe {
                let tex = gl.create_texture().ok()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                for (k, v) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
                }
                tex
            };
            Small { tex, id: painter.register_native_texture(tex), size, serial }
        }
    };
    unsafe {
        let (Ok(a), Ok(b)) = (gl.create_framebuffer(), gl.create_framebuffer()) else { return Some(small) };
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(a));
        gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(from), 0);
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(b));
        gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(small.tex), 0);
        gl.blit_framebuffer(0, 0, px.0 as i32, px.1 as i32, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::LINEAR);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.delete_framebuffer(a);
        gl.delete_framebuffer(b);
        gl.bind_texture(glow::TEXTURE_2D, Some(small.tex));
        gl.generate_mipmap(glow::TEXTURE_2D);
        gl.bind_texture(glow::TEXTURE_2D, None);
    }
    Some(small)
}

/// A picture `size` in proportions, all of it in the middle of `r`.
pub fn within(r: Rect, size: Vec2) -> Rect {
    let k = (r.width() / size.x.max(1.0)).min(r.height() / size.y.max(1.0));
    Rect::from_center_size(r.center(), size * k)
}

pub fn paint(p: &egui::Painter, r: Rect, round: f32, id: TextureId) {
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    p.add(egui::epaint::RectShape::filled(r, round, Color32::WHITE).with_texture(id, uv));
}

/// Around all of these, in the pixels of a surface `high` of them, from its
/// bottom left as EGL counts.
pub fn damage(all: impl Iterator<Item = Rect>, ppp: f32, high: u32) -> Option<[i32; 4]> {
    let r = all.reduce(|a, b| a.union(b))?;
    let r = Rect::from_min_max((r.min * ppp).floor() - vec2(2.0, 2.0), (r.max * ppp).ceil() + vec2(2.0, 2.0));
    Some([r.left() as i32, high as i32 - r.bottom() as i32, r.width() as i32, r.height() as i32])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_proportions() {
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(200.0, 100.0));
        assert_eq!(within(r, vec2(400.0, 100.0)), Rect::from_min_size(pos2(10.0, 35.0), vec2(200.0, 50.0)));
        assert_eq!(within(r, vec2(50.0, 100.0)), Rect::from_min_size(pos2(85.0, 10.0), vec2(50.0, 100.0)));
    }

    #[test]
    fn damage_is_counted_from_the_bottom() {
        let r = |x: f32, y: f32| Rect::from_min_size(pos2(x, y), vec2(10.0, 10.0));
        assert_eq!(damage([r(10.0, 10.0), r(40.0, 10.0)].into_iter(), 2.0, 100), Some([18, 58, 84, 24]));
        assert_eq!(damage(std::iter::empty(), 2.0, 100), None);
    }

    #[test]
    fn modes_by_name() {
        assert_eq!(MODES.iter().map(|m| Mode::of(m.0)).collect::<Vec<_>>(), [Mode::Off, Mode::Still, Mode::Live]);
    }
}
