//! Corners where the shell's bars and sheets meet the screen's edges:
//! rounded inwards, or flared out so that they flow into the edge.

use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2, vec2};
use std::f32::consts::FRAC_PI_2;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Corners {
    #[default]
    Square,
    /// The bar's own corners are round.
    In,
    /// They stay square, and the edge flows into them from outside.
    Out,
}

impl Corners {
    pub fn of(id: &str) -> Corners {
        match id {
            "in" => Corners::In,
            "out" => Corners::Out,
            _ => Corners::Square,
        }
    }
}

const STEPS: usize = 20;

/// On whole pixels, so that what is put against it leaves no seam.
pub fn snap(p: &Painter, r: Rect) -> Rect {
    let k = p.pixels_per_point();
    Rect::from_min_max(egui::pos2(whole(r.left(), k), whole(r.top(), k)), egui::pos2(whole(r.right(), k), whole(r.bottom(), k)))
}

/// The nearest whole pixel, `k` to a point. A half goes down, however it was
/// come by: two that meet at one would else go apart, or one over the other.
pub fn whole(v: f32, k: f32) -> f32 {
    (v * k - 0.02).round() / k
}

/// So many logical px or a few more (or fewer), to be whole pixels at this
/// scale: a surface that is not has its picture squeezed, and its edge
/// between two.
pub fn fit(v: u32, scale: f32, up: bool) -> u32 {
    let is = |n: &u32| {
        let px = *n as f32 * scale;
        (px - px.round()).abs() < 0.01
    };
    if up { (v..v + 12).find(is) } else { (v.saturating_sub(12)..=v).rev().find(is) }.unwrap_or(v)
}

/// A rectangle with each corner (nw, ne, se, sw) as round as given, whatever
/// the theme's corners are.
pub fn body(p: &Painter, r: Rect, rad: [f32; 4], fill: Color32) {
    if rad.iter().all(|v| *v < 0.5) {
        let s = egui::Shape::rect_filled(r, 0.0, fill);
        crate::glass::note(p, &s);
        p.add(s);
        return;
    }
    let most = r.width().min(r.height()).max(0.0) / 2.0;
    let mut pts = Vec::with_capacity((STEPS + 1) * 4);
    for (i, (corner, into)) in
        [(r.left_top(), vec2(1.0, 1.0)), (r.right_top(), vec2(-1.0, 1.0)), (r.right_bottom(), vec2(-1.0, -1.0)), (r.left_bottom(), vec2(1.0, -1.0))]
            .into_iter()
            .enumerate()
    {
        // Both corners of a side fit it; a lone one may take all of it.
        let lone = rad.iter().filter(|v| **v >= 0.5).count() == 1;
        let k = rad[i].min(if lone { most * 2.0 } else { most });
        if k < 0.5 {
            pts.push(corner);
            continue;
        }
        let c = corner + into * k;
        for s in 0..=STEPS {
            let a = std::f32::consts::PI + FRAC_PI_2 * (i as f32 + s as f32 / STEPS as f32);
            pts.push(c + vec2(a.cos(), a.sin()) * k);
        }
    }
    let s = egui::Shape::convex_polygon(pts, fill, Stroke::NONE);
    crate::glass::note(p, &s);
    p.add(s);
}

/// The flare in a corner two edges make: `into` (±1, ±1) is where the open
/// side is.
pub fn flare(p: &Painter, corner: Pos2, into: Vec2, rad: f32, fill: Color32) {
    if rad < 0.5 || fill.a() == 0 {
        return;
    }
    let s = egui::Shape::mesh(flare_mesh(corner, into, rad, fill, 0.5 / p.pixels_per_point()));
    crate::glass::note(p, &s);
    p.add(s);
}

fn flare_mesh(corner: Pos2, into: Vec2, rad: f32, fill: Color32, soft: f32) -> egui::Mesh {
    let c = corner + into * rad;
    let mut m = egui::Mesh::default();
    m.colored_vertex(corner, fill);
    for s in 0..=STEPS {
        let a = FRAC_PI_2 * s as f32 / STEPS as f32;
        let out = vec2(into.x * a.cos(), into.y * a.sin());
        // Never past the two edges: what is there is drawn already.
        let solid = out * (rad + soft);
        let solid = vec2(solid.x.clamp(-rad, rad), solid.y.clamp(-rad, rad));
        m.colored_vertex(c - solid, fill);
        m.colored_vertex(c - out * (rad - soft).max(0.0), Color32::TRANSPARENT);
        if s > 0 {
            let n = 1 + 2 * s as u32;
            m.add_triangle(0, n - 2, n);
            m.add_triangle(n - 2, n - 1, n);
            m.add_triangle(n - 1, n, n + 1);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn what_meets_meets_on_a_pixel() {
        // 43 logical px at 1.5 are 64.5: both sides of it say 64.
        for noise in [-1e-3, 0.0, 1e-3] {
            assert_eq!(whole(43.0 + noise, 1.5) * 1.5, 64.0);
        }
        assert_eq!((fit(85, 1.5, true), fit(85, 1.5, false), fit(86, 1.5, true)), (86, 84, 86));
        assert_eq!((fit(85, 1.0, true), fit(7, 1.6, true), fit(7, 1.25, false)), (85, 10, 4));
    }

    #[test]
    fn a_flare_fills_the_corner_and_stays_in_it() {
        for into in [vec2(1.0, 1.0), vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(-1.0, -1.0)] {
            let at = pos2(100.0, 50.0);
            let m = flare_mesh(at, into, 20.0, Color32::WHITE, 0.5);
            let square = Rect::from_two_pos(at, at + into * 20.0).expand(0.6);
            assert!(m.vertices.iter().all(|v| square.contains(v.pos)));
            // The solid part: a square less a quarter of a circle.
            let area: f32 = m
                .indices
                .chunks(3)
                .step_by(3)
                .map(|t| {
                    let [a, b, c] = [0, 1, 2].map(|i| m.vertices[t[i] as usize].pos);
                    ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0
                })
                .sum();
            assert!((area - 400.0 * (1.0 - std::f32::consts::FRAC_PI_4)).abs() < 18.0, "{area}");
        }
    }
}
