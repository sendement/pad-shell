//! Pictures laid out on a small copy of the screen and blurred, all on the
//! graphics card: halved again and again and doubled back, each time
//! smoothed (glBlitFramebuffer; no shaders). For what lives behind the lock.

use anyhow::{Result, ensure};
use glow::HasContext;

struct Level {
    tex: glow::Texture,
    fbo: glow::Framebuffer,
    size: (i32, i32),
}

pub struct Soft {
    /// The biggest first.
    levels: Vec<Level>,
    /// For reading the pictures.
    from: glow::Framebuffer,
    pub id: egui::TextureId,
}

/// A picture: its texture, its size in pixels, and where it is on the screen
/// (parts of it; may stick out).
pub type Part = (glow::Texture, (i32, i32), egui::Rect);

/// The sizes, the biggest first: each twice the next, the least so small
/// that it is blurred by `sigma` (of the width) once back.
fn sizes(screen: (u32, u32), sigma: f32) -> Vec<(i32, i32)> {
    let least = (0.65 / sigma.max(0.001)).clamp(4.0, screen.0 as f32 / 4.0);
    let tall = screen.1 as f32 / screen.0.max(1) as f32;
    let mut out = Vec::new();
    let mut w = least;
    while w <= screen.0 as f32 * 0.6 {
        out.push(((w.round() as i32).max(1), ((w * tall).round() as i32).max(1)));
        w *= 2.0;
    }
    out.reverse();
    out
}

impl Soft {
    pub fn new(gl: &glow::Context, painter: &mut egui_glow::Painter, screen: (u32, u32), sigma: f32) -> Result<Soft> {
        let mut levels = Vec::new();
        unsafe {
            let from = gl.create_framebuffer().map_err(anyhow::Error::msg)?;
            for size in sizes(screen, sigma) {
                let tex = gl.create_texture().map_err(anyhow::Error::msg)?;
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, size.0, size.1);
                for (k, v) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
                }
                let fbo = gl.create_framebuffer().map_err(anyhow::Error::msg)?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
                let ok = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                levels.push(Level { tex, fbo, size });
                ensure!(ok, "no buffer to blur in");
            }
            ensure!(!levels.is_empty(), "nothing to blur in");
            let id = painter.register_native_texture(levels[0].tex);
            Ok(Soft { levels, from, id })
        }
    }

    /// These over one another, blurred, are the picture `id` now.
    pub fn draw(&self, gl: &glow::Context, parts: &[Part]) {
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            let top = &self.levels[0];
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(top.fbo));
            gl.clear_color(0.05, 0.06, 0.08, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            let (w, h) = (top.size.0 as f32, top.size.1 as f32);
            for (tex, size, at) in parts {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.from));
                gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(*tex), 0);
                if gl.check_framebuffer_status(glow::READ_FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    continue;
                }
                let px = |v: f32, most: f32| (v * most).round() as i32;
                let to = [px(at.left(), w), px(at.top(), h), px(at.right(), w), px(at.bottom(), h)];
                gl.blit_framebuffer(0, 0, size.0, size.1, to[0], to[1], to[2], to[3], glow::COLOR_BUFFER_BIT, glow::LINEAR);
            }
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
            let n = self.levels.len();
            for (a, b) in (1..n).map(|i| (i - 1, i)).chain((1..n).rev().map(|i| (i, i - 1))) {
                let (a, b) = (&self.levels[a], &self.levels[b]);
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(a.fbo));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(b.fbo));
                gl.blit_framebuffer(0, 0, a.size.0, a.size.1, 0, 0, b.size.0, b.size.1, glow::COLOR_BUFFER_BIT, glow::LINEAR);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
    }

    pub fn free(self, gl: &glow::Context, painter: &mut egui_glow::Painter) {
        unsafe {
            for (i, l) in self.levels.iter().enumerate() {
                gl.delete_framebuffer(l.fbo);
                if i > 0 {
                    gl.delete_texture(l.tex);
                }
            }
            gl.delete_framebuffer(self.from);
        }
        // The biggest is the painter's.
        painter.free_texture(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_double_up_to_half_the_screen() {
        for sigma in [0.002, 0.012, 0.03, 0.5] {
            let s = sizes((2560, 1600), sigma);
            assert!(!s.is_empty() && s[0].0 <= 1536 && s[0].0 > 700, "{sigma}: {s:?}");
            assert!(s.windows(2).all(|p| (p[0].0 - p[1].0 * 2).abs() <= 2));
        }
        // The more blurred, the smaller the least.
        assert!(sizes((2560, 1600), 0.03).last() < sizes((2560, 1600), 0.01).last());
    }
}
