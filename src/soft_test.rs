//! Painting to a picture without a screen or a graphics card, for tests.

use egui::epaint::{ImageData, Primitive};
use egui::{Painter, Rect, pos2, vec2};
use std::collections::HashMap;

/// RGBA of what `draw` paints on a screen of w x h pixels, `ppp` to a point.
pub fn paint(ctx: &egui::Context, w: u32, h: u32, ppp: f32, mut draw: impl FnMut(&Painter, Rect)) -> Vec<u8> {
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(w as f32, h as f32) / ppp);
    let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
    input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
    // Kept with the context: fonts are sent only once, then what is new.
    let id = egui::Id::new("soft-test-textures");
    type Pics = HashMap<egui::TextureId, (usize, usize, Vec<[f32; 4]>)>;
    let mut pics: Pics = ctx.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    let mut buf = vec![[0.0f32; 4]; (w * h) as usize];
    // The first pass only settles the scale.
    let mut out = ctx.run_ui(input.clone(), |_| {});
    let mut later = out.textures_delta.set.drain().collect::<Vec<_>>();
    let mut out = ctx.run_ui(input, |ui| {
        let p = ui.ctx().layer_painter(egui::LayerId::background());
        draw(&p, screen);
    });
    later.extend(out.textures_delta.set.drain());
    for (t, d) in later.into_iter().flat_map(|(t, all)| all.into_iter().map(move |d| (t, d))) {
        let ImageData::Color(i) = &d.image;
        let (iw, ih) = (i.size[0], i.size[1]);
        let px: Vec<[f32; 4]> = i.pixels.iter().map(|c| c.to_array().map(|v| v as f32 / 255.0)).collect();
        match d.pos {
            None => {
                pics.insert(t, (iw, ih, px));
            }
            Some([x, y]) => {
                let to = pics.get_mut(&t).expect("a part of no picture");
                for r in 0..ih {
                    let at = (y + r) * to.0 + x;
                    to.2[at..at + iw].copy_from_slice(&px[r * iw..(r + 1) * iw]);
                }
            }
        }
    }
    for c in ctx.tessellate(out.shapes, out.pixels_per_point) {
        let Primitive::Mesh(m) = c.primitive else { continue };
        let (tw, th, tex) = &pics[&m.texture_id];
        let clip = c.clip_rect * ppp;
        for t in m.indices.chunks(3) {
            let v = [0, 1, 2].map(|i| m.vertices[t[i] as usize]);
            let p = v.map(|v| v.pos.to_vec2() * ppp);
            let area = (p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[2].x - p[0].x) * (p[1].y - p[0].y);
            if area == 0.0 {
                continue;
            }
            let of = |f: fn(f32, f32) -> f32, g: fn(egui::Vec2) -> f32| f(f(g(p[0]), g(p[1])), g(p[2]));
            let x0 = of(f32::min, |p| p.x).max(clip.left()).max(0.0).floor() as u32;
            let x1 = of(f32::max, |p| p.x).min(clip.right()).min(w as f32).ceil().max(0.0) as u32;
            let y0 = of(f32::min, |p| p.y).max(clip.top()).max(0.0).floor() as u32;
            let y1 = of(f32::max, |p| p.y).min(clip.bottom()).min(h as f32).ceil().max(0.0) as u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let q = vec2(x as f32 + 0.5, y as f32 + 0.5);
                    let edge = |a: egui::Vec2, b: egui::Vec2| ((b.x - a.x) * (q.y - a.y) - (b.y - a.y) * (q.x - a.x)) / area;
                    let l = [edge(p[1], p[2]), edge(p[2], p[0]), edge(p[0], p[1])];
                    // An edge two of them share is painted by one: top and left.
                    let mine = |i: usize| {
                        let (a, b) = (p[(i + 1) % 3], p[(i + 2) % 3]);
                        let d = (b - a) * area.signum();
                        l[i] > 0.0 || (l[i] == 0.0 && (d.y < 0.0 || (d.y == 0.0 && d.x > 0.0)))
                    };
                    if !(mine(0) && mine(1) && mine(2)) {
                        continue;
                    }
                    let mix = |f: &dyn Fn(usize) -> f32| l[0] * f(0) + l[1] * f(1) + l[2] * f(2);
                    let (u, w_) = (mix(&|i| v[i].uv.x) * *tw as f32 - 0.5, mix(&|i| v[i].uv.y) * *th as f32 - 0.5);
                    let at = |x: f32, y: f32| tex[(y.clamp(0.0, *th as f32 - 1.0) as usize) * tw + x.clamp(0.0, *tw as f32 - 1.0) as usize];
                    let (fu, fv) = (u - u.floor(), w_ - w_.floor());
                    let four = [at(u.floor(), w_.floor()), at(u.floor() + 1.0, w_.floor()), at(u.floor(), w_.floor() + 1.0), at(u.floor() + 1.0, w_.floor() + 1.0)];
                    let mut s = [0.0; 4];
                    for (n, s) in s.iter_mut().enumerate() {
                        let t = (four[0][n] * (1.0 - fu) + four[1][n] * fu) * (1.0 - fv) + (four[2][n] * (1.0 - fu) + four[3][n] * fu) * fv;
                        *s = t * mix(&|i| v[i].color.to_array()[n] as f32 / 255.0);
                    }
                    let to = &mut buf[(y * w + x) as usize];
                    for n in 0..4 {
                        to[n] = s[n] + to[n] * (1.0 - s[3]);
                    }
                }
            }
        }
    }
    ctx.data_mut(|d| d.insert_temp(id, pics));
    buf.iter().flat_map(|c| c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)).collect()
}
