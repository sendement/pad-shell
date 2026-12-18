//! What the shell's own overlays show, for the finger's magnifier. The
//! magnifier captures the window under it (never the whole screen: it would
//! see itself there), so the menus, the panel and the lists of the shell
//! hand it their last picture instead, and it lays them over the window's.
//! Kept only while a magnifier is open.

use glow::HasContext;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// One overlay's picture.
pub struct Shot {
    /// Its layer's namespace (where Hyprland put it says `j/layers`).
    pub ns: &'static str,
    pub output: String,
    pub w: usize,
    pub h: usize,
    /// Its pixels per logical point.
    pub scale: f32,
    /// Premultiplied RGBA, top row first.
    pub rgba: Vec<u8>,
}

impl Shot {
    /// The pixel at logical (x, y) from its top left, premultiplied.
    pub fn at(&self, x: f32, y: f32) -> Option<[u8; 4]> {
        let (sx, sy) = (x * self.scale, y * self.scale);
        if sx < 0.0 || sy < 0.0 {
            return None;
        }
        let (sx, sy) = (sx as usize, sy as usize);
        if sx >= self.w || sy >= self.h {
            return None;
        }
        let i = (sy * self.w + sx) * 4;
        self.rgba.get(i..i + 4).map(|p| [p[0], p[1], p[2], p[3]])
    }
}

type Waker = Box<dyn Fn() + Send>;

static SHOTS: Mutex<Vec<Arc<Shot>>> = Mutex::new(Vec::new());
static WAKERS: Mutex<Vec<Waker>> = Mutex::new(Vec::new());
static WANT: AtomicBool = AtomicBool::new(false);
static GEN: AtomicU64 = AtomicU64::new(0);

fn shots_mut() -> std::sync::MutexGuard<'static, Vec<Arc<Shot>>> {
    SHOTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// An overlay's way to be drawn again (its pictures are taken as it draws).
pub fn register(f: impl Fn() + Send + 'static) {
    WAKERS.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(f));
}

/// A magnifier is open (or none is any more).
pub fn want(on: bool) {
    let was = WANT.swap(on, Ordering::SeqCst);
    if on && !was {
        for w in WAKERS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            w();
        }
    }
    if !on && was {
        shots_mut().clear();
        GEN.fetch_add(1, Ordering::SeqCst);
    }
}

/// Changes whenever a picture does.
pub fn generation() -> u64 {
    GEN.load(Ordering::SeqCst)
}

pub fn shots(output: &str) -> Vec<Arc<Shot>> {
    shots_mut().iter().filter(|s| s.output == output).cloned().collect()
}

/// Just drawn (before the swap): keep it, if a magnifier is open.
pub fn publish(ns: &'static str, output: &str, gl: &glow::Context, px: [u32; 2], scale: f32) {
    if !WANT.load(Ordering::SeqCst) || px[0] == 0 || px[1] == 0 {
        return;
    }
    let (w, h) = (px[0] as usize, px[1] as usize);
    let mut raw = vec![0u8; w * h * 4];
    unsafe {
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
        gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut raw)));
    }
    // GL's rows go from the bottom.
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        rgba[y * w * 4..(y + 1) * w * 4].copy_from_slice(&raw[(h - 1 - y) * w * 4..(h - y) * w * 4]);
    }
    let shot = Arc::new(Shot { ns, output: output.to_owned(), w, h, scale, rgba });
    let mut all = shots_mut();
    all.retain(|s| s.ns != ns);
    all.push(shot);
    GEN.fetch_add(1, Ordering::SeqCst);
}

/// That overlay closed.
pub fn gone(ns: &str) {
    let mut all = shots_mut();
    let n = all.len();
    all.retain(|s| s.ns != ns);
    if all.len() != n {
        GEN.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_by_logical_points() {
        let mut rgba = vec![0u8; 4 * 2 * 4];
        rgba[(1 * 4 + 3) * 4..(1 * 4 + 3) * 4 + 4].copy_from_slice(&[1, 2, 3, 4]);
        let s = Shot { ns: "x", output: "o".into(), w: 4, h: 2, scale: 2.0, rgba };
        assert_eq!(s.at(1.6, 0.6), Some([1, 2, 3, 4]));
        assert_eq!(s.at(2.0, 0.0), None);
        assert_eq!(s.at(-0.1, 0.0), None);
    }
}
