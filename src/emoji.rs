//! Emoji in colour. egui draws letters in one colour only, so the finished
//! text is gone over: an emoji's outline is taken out and its picture from
//! the system's Noto Color Emoji put there. For every window alike.

use egui::epaint::{ClippedShape, TextShape};
use egui::{Color32, Context, FullOutput, Id, Rect, Shape, TextureHandle, pos2, vec2};
use skrifa::bitmap::{BitmapData, BitmapStrikes};
use skrifa::instance::Size;
use skrifa::{FontRef, MetadataProvider};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Those below U+1F000 that are pictures by themselves; the others there are
/// letters unless U+FE0F follows.
const LOW: &[(u32, u32)] = &[
    (0x231a, 0x231b), (0x23e9, 0x23ec), (0x23f0, 0x23f0), (0x23f3, 0x23f3), (0x25fd, 0x25fe), (0x2614, 0x2615), (0x2648, 0x2653),
    (0x267f, 0x267f), (0x2693, 0x2693), (0x26a1, 0x26a1), (0x26aa, 0x26ab), (0x26bd, 0x26be), (0x26c4, 0x26c5), (0x26ce, 0x26ce),
    (0x26d4, 0x26d4), (0x26ea, 0x26ea), (0x26f2, 0x26f3), (0x26f5, 0x26f5), (0x26fa, 0x26fa), (0x26fd, 0x26fd), (0x2705, 0x2705),
    (0x270a, 0x270b), (0x2728, 0x2728), (0x274c, 0x274c), (0x274e, 0x274e), (0x2753, 0x2755), (0x2757, 0x2757), (0x2795, 0x2797),
    (0x27b0, 0x27b0), (0x27bf, 0x27bf), (0x2b1b, 0x2b1c), (0x2b50, 0x2b50), (0x2b55, 0x2b55),
];

const AS_PICTURE: char = '\u{fe0f}';

/// Shown as a picture, with this after it? Flags' letters are left alone:
/// two of them make one picture.
fn picture(c: char, next: Option<char>) -> bool {
    let n = c as u32;
    if n < 0xa9 || (0x1f1e6..=0x1f1ff).contains(&n) {
        return false;
    }
    n >= 0x1f000 || next == Some(AS_PICTURE) || LOW.iter().any(|(a, b)| (*a..=*b).contains(&n))
}

/// The font, mapped: ten megabytes of it are not read for a few faces.
fn font() -> Option<&'static FontRef<'static>> {
    static FONT: OnceLock<Option<FontRef<'static>>> = OnceLock::new();
    FONT.get_or_init(|| {
        use std::os::fd::AsRawFd;
        let out = std::process::Command::new("fc-match").args(["-f", "%{file}", "Noto Color Emoji"]).output().ok()?;
        let file = std::fs::File::open(String::from_utf8(out.stdout).ok()?).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok().filter(|l| *l > 0)?;
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED {
            return None;
        }
        // Never unmapped; the package manager puts a new file in its place.
        let f = FontRef::new(unsafe { std::slice::from_raw_parts(at.cast::<u8>(), len) }).ok()?;
        let any = !BitmapStrikes::new(&f).is_empty();
        if !any {
            log::info!("no colour emoji: Noto Color Emoji is not installed");
        }
        any.then_some(f)
    })
    .as_ref()
}

/// The picture, `px` high.
fn draw(c: char, px: u32) -> Option<egui::ColorImage> {
    let f = font()?;
    let g = BitmapStrikes::new(f).glyph_for_size(Size::new(128.0), f.charmap().map(c)?)?;
    let BitmapData::Png(png) = g.data else { return None };
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let img = img.resize(px * 2, px, image::imageops::FilterType::CatmullRom).to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img))
}

type Drawn = Arc<Mutex<HashMap<(char, u32), Option<TextureHandle>>>>;

fn texture(ctx: &Context, c: char, high: f32) -> Option<(egui::TextureId, egui::Vec2)> {
    // A few sizes are enough: text grows and shrinks as things open.
    let px = ((high * ctx.pixels_per_point() / 4.0).ceil() as u32 * 4).clamp(12, 128);
    let all: Drawn = ctx.data_mut(|d| d.get_temp_mut_or_default::<Drawn>(Id::new("emoji")).clone());
    let mut all = all.lock().unwrap_or_else(|e| e.into_inner());
    let t = all.entry((c, px)).or_insert_with(|| Some(ctx.load_texture("emoji", draw(c, px)?, egui::TextureOptions::LINEAR)));
    t.as_ref().map(|t| (t.id(), t.size_vec2()))
}

/// After a frame, before its shapes are made into meshes.
pub fn dress(ctx: &Context, out: &mut FullOutput) {
    let mut any = false;
    for ClippedShape { shape, .. } in &mut out.shapes {
        any |= over(ctx, shape);
    }
    if any {
        // Those met for the first time go with this frame.
        let new = ctx.tex_manager().write().take_delta();
        out.textures_delta.append(new);
    }
}

fn over(ctx: &Context, s: &mut Shape) -> bool {
    match s {
        Shape::Vec(v) => v.iter_mut().fold(false, |any, s| over(ctx, s) | any),
        Shape::Text(t) if t.angle == 0.0 && has(t) => {
            let mut all = pictures(ctx, t);
            if all.is_empty() {
                return false;
            }
            all.insert(0, Shape::Text(t.clone()));
            *s = Shape::Vec(all);
            true
        }
        _ => false,
    }
}

fn has(t: &TextShape) -> bool {
    // Nearly all the text there is ends here.
    t.galley.job.text.chars().any(|c| c as u32 >= 0x1f000 || c == AS_PICTURE || ((c as u32) >= 0x231a && picture(c, None)))
}

/// Takes the outlines out of the text; the pictures for their places.
fn pictures(ctx: &Context, t: &mut TextShape) -> Vec<Shape> {
    let mut out = Vec::new();
    // The mark after a letter that makes it a picture is no glyph of its own.
    let text: Vec<char> = t.galley.job.text.chars().collect();
    let marked: Vec<char> = text.windows(2).filter(|w| w[1] == AS_PICTURE).map(|w| w[0]).collect();
    let (at, over, fallback, fade) = (t.pos, t.override_text_color, t.fallback_color, t.opacity_factor);
    for placed in &mut Arc::make_mut(&mut t.galley).rows {
        let from = at + placed.pos.to_vec2();
        let row = &placed.row;
        let found: Vec<(usize, Shape)> = row
            .glyphs
            .iter()
            .filter_map(|g| {
                if !picture(g.chr, marked.contains(&g.chr).then_some(AS_PICTURE)) || g.uv_rect.is_nothing() {
                    return None;
                }
                let first = g.first_vertex as usize;
                // A skin's colour, for the one before: just not a square.
                if ('\u{1f3fb}'..='\u{1f3ff}').contains(&g.chr) {
                    return Some((first, Shape::Noop));
                }
                let ink = over.or(row.visuals.mesh.vertices.get(first).map(|v| v.color))?;
                let ink = if ink == Color32::PLACEHOLDER { fallback } else { ink };
                // As high as the line's letters with their tails.
                let high = (g.font_height * 0.84).min(g.advance_width * 1.15);
                let (id, size) = texture(ctx, g.chr, high)?;
                let mid = pos2(from.x + g.pos.x + g.advance_width / 2.0, from.y + g.pos.y - g.font_ascent + g.font_height * 0.52);
                let r = Rect::from_center_size(mid, vec2(high * size.x / size.y, high));
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                Some((first, Shape::image(id, r, uv, Color32::from_white_alpha((ink.a() as f32 * fade) as u8))))
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        let mesh = &mut Arc::make_mut(&mut placed.row).visuals.mesh;
        for (first, shape) in found {
            if let Some(q) = mesh.vertices.get_mut(first..first + 4) {
                let p = q[0].pos;
                q.iter_mut().for_each(|v| v.pos = p);
            }
            out.push(shape);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_and_letters() {
        for c in ['🟢', '⛔', '🔌', '🚪', '⚫', '🎉'] {
            assert!(picture(c, None), "{c}");
        }
        for c in ['a', 'Ж', '✓', '✕', '♪', '⚙', '1', '⌫', '🇷'] {
            assert!(!picture(c, None), "{c}");
        }
        assert!(picture('⚙', Some(AS_PICTURE)));
        assert!(!picture('1', Some(AS_PICTURE)));
    }

    #[test]
    fn text_goes_with_its_pictures() {
        if font().is_none() {
            return;
        }
        let ctx = Context::default();
        let draw = |ctx: &Context| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.painter().text(pos2(5.0, 5.0), egui::Align2::LEFT_TOP, "🟢 да ⚙\u{fe0f}", egui::FontId::proportional(14.0), Color32::WHITE);
            });
            dress(ctx, &mut out);
            out
        };
        let mut out = draw(&ctx);
        let images = out.shapes.iter().find_map(|s| if let Shape::Vec(v) = &s.shape { Some(v.len() - 1) } else { None });
        assert_eq!(images, Some(2));
        // Their textures come with the very same frame, and once.
        assert!(out.textures_delta.set.len() >= 2);
        // Nothing paints them here; dropped with them, epaint complains.
        out.textures_delta.clear();
        let mut again = draw(&ctx);
        assert!(again.textures_delta.set.is_empty());
        again.textures_delta.clear();
    }
}
