//! One blur under all the docks and what sticks to them.
//!
//! Each blurred layer of its own smears its neighbour's dark edge into its
//! blur: a band where the dock bar meets the apps dock, or a card the dock.
//! So the docks and the sheets stuck to them have no blur of their own:
//! their backs (drawn by [`crate::edge`]) are told here, and one layer
//! under them all (`pad-shell-glass`, ordered under the shell's own on its
//! level) draws their shapes nearly see-through, and only it is blurred:
//! with what is really there, windows too, and no joints.

use egui::epaint::ClippedShape;
use egui::{Color32, Painter, Pos2, Rect, Shape, emath::TSTransform, vec2};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How much of the shapes shows: the blur threshold sits under it.
pub const ALPHA: u8 = 6;

static ON: AtomicBool = AtomicBool::new(false);

pub fn set_on(on: bool) {
    if ON.swap(on, Ordering::Relaxed) != on {
        crate::bar::redraw();
        crate::dash::redraw();
        crate::popup::send(crate::popup::Cmd::Glass);
    }
}

/// The control panel's back is in it too: no blur of its own.
static PANEL: AtomicBool = AtomicBool::new(false);

pub fn set_panel(on: bool) {
    PANEL.store(on, Ordering::Relaxed);
}

pub fn panel() -> bool {
    on() && PANEL.load(Ordering::Relaxed)
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

thread_local! {
    static REC: RefCell<Option<Vec<ClippedShape>>> = const { RefCell::new(None) };
}

/// What `f` draws as backs (as [`note`]d) while it runs.
pub fn record<T>(f: impl FnOnce() -> T) -> (T, Vec<ClippedShape>) {
    if !on() {
        return (f(), Vec::new());
    }
    keep(f)
}

/// The same whether there is the one blur or not.
pub fn keep<T>(f: impl FnOnce() -> T) -> (T, Vec<ClippedShape>) {
    REC.with(|r| *r.borrow_mut() = Some(Vec::new()));
    let out = f();
    (out, REC.with(|r| r.borrow_mut().take()).unwrap_or_default())
}

/// A back drawn: kept if [`record`] runs.
pub fn note(p: &Painter, shape: &Shape) {
    if p.opacity() < 0.05 {
        return;
    }
    REC.with(|r| {
        if let Some(v) = r.borrow_mut().as_mut() {
            v.push(ClippedShape { clip_rect: p.clip_rect(), shape: shape.clone() });
        }
    });
}

/// A rounded back of its own (the bubbles): drawn, and kept as [`note`].
pub fn filled(p: &Painter, r: Rect, round: f32, fill: Color32) {
    let s = Shape::rect_filled(r, round, fill);
    note(p, &s);
    p.add(s);
}

struct Entry {
    /// Logical px to a point.
    ui: f32,
    shapes: Vec<ClippedShape>,
}

/// (namespace, output) to what it has.
static ALL: Mutex<Option<HashMap<(&'static str, String), Entry>>> = Mutex::new(None);

/// What `ns` on `output` has drawn of its backs now (`ui`: logical px to its
/// point). Nothing: it has none.
pub fn put(ns: &'static str, output: &str, ui: f32, shapes: Vec<ClippedShape>) {
    if !on() && shapes.is_empty() {
        return;
    }
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_default();
    let key = (ns, output.to_owned());
    let same = all.get(&key).is_some_and(|e| e.ui == ui && e.shapes == shapes);
    if same {
        return;
    }
    if shapes.is_empty() {
        all.remove(&key);
    } else {
        all.insert(key, Entry { ui, shapes });
    }
    crate::popup::send(crate::popup::Cmd::Glass);
}

pub fn gone(ns: &'static str, output: &str) {
    put(ns, output, 1.0, Vec::new());
}

pub fn gone_all(ns: &'static str) {
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    let n = all.as_ref().map_or(0, |a| a.len());
    if let Some(a) = all.as_mut() {
        a.retain(|k, _| k.0 != ns);
    }
    if all.as_ref().map_or(0, |a| a.len()) != n {
        crate::popup::send(crate::popup::Cmd::Glass);
    }
}

/// The outputs with something.
pub fn outputs() -> Vec<String> {
    if !on() {
        return Vec::new();
    }
    let all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<String> = all.iter().flat_map(|a| a.keys().map(|k| k.1.clone())).collect();
    out.sort();
    out.dedup();
    out
}

/// Where the layers are on their monitors, logical px: looked up anew now
/// and then.
static AT: Mutex<Option<(Instant, HashMap<(String, String), Pos2>)>> = Mutex::new(None);

/// A layer has another size or place now: looked up again at once.
pub fn moved() {
    *AT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn place(ns: &str, output: &str) -> Option<Pos2> {
    let mut at = AT.lock().unwrap_or_else(|e| e.into_inner());
    if at.as_ref().is_none_or(|a| a.0.elapsed() > Duration::from_secs(2) || !a.1.contains_key(&(ns.to_owned(), output.to_owned()))) {
        let fresh = layers().unwrap_or_default();
        // Not there yet: not again at once.
        let stale = at.as_ref().is_some_and(|a| a.0.elapsed() < Duration::from_millis(250));
        if !stale || !fresh.is_empty() {
            *at = Some((Instant::now(), fresh));
        }
    }
    at.as_ref()?.1.get(&(ns.to_owned(), output.to_owned())).copied()
}

fn layers() -> Option<HashMap<(String, String), Pos2>> {
    let get = |what: &str| -> Option<serde_json::Value> { serde_json::from_str(&crate::hypr::request_blocking(&format!("j/{what}")).ok()?).ok() };
    let mons = get("monitors")?;
    let origin: HashMap<&str, Pos2> = mons
        .as_array()?
        .iter()
        .filter_map(|m| Some((m["name"].as_str()?, Pos2::new(m["x"].as_f64()? as f32, m["y"].as_f64()? as f32))))
        .collect();
    let layers = get("layers")?;
    let mut out = HashMap::new();
    for (mon, v) in layers.as_object()? {
        let o = origin.get(mon.as_str()).copied().unwrap_or(Pos2::ZERO);
        for level in v["levels"].as_object()?.values() {
            for l in level.as_array()? {
                let (Some(ns), Some(x), Some(y)) = (l["namespace"].as_str(), l["x"].as_f64(), l["y"].as_f64()) else { continue };
                out.entry((ns.to_owned(), mon.clone())).or_insert(Pos2::new(x as f32 - o.x, y as f32 - o.y));
            }
        }
    }
    Some(out)
}

/// The shapes for `output`'s glass, logical px, nearly see-through.
pub fn shapes(output: &str) -> Vec<ClippedShape> {
    let all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(all) = all.as_ref() else { return Vec::new() };
    let mut out = Vec::new();
    for ((ns, o), e) in all {
        if o != output {
            continue;
        }
        let Some(at) = place(&format!("pad-shell-{ns}"), output) else { continue };
        let t = TSTransform { scaling: e.ui, translation: vec2(at.x, at.y) };
        for c in &e.shapes {
            let mut shape = c.shape.clone();
            shape.transform(t);
            faint(&mut shape);
            let clip = c.clip_rect;
            let clip = if clip.is_finite() { Rect::from_min_max(t * clip.min, t * clip.max) } else { clip };
            out.push(ClippedShape { clip_rect: clip, shape });
        }
    }
    out
}

/// The shape barely there, its soft edges as soft.
fn faint(s: &mut Shape) {
    let k = |c: Color32| Color32::from_black_alpha((c.a() as u32 * ALPHA as u32 / 255).max(if c.a() > 0 { 1 } else { 0 }) as u8);
    match s {
        Shape::Path(p) => {
            if let egui::epaint::ColorMode::Solid(c) = p.stroke.color {
                p.stroke.color = egui::epaint::ColorMode::Solid(k(c));
            }
            p.fill = k(p.fill);
        }
        Shape::Rect(r) => r.fill = k(r.fill),
        Shape::Mesh(m) => {
            if let Some(m) = std::sync::Arc::get_mut(m) {
                m.vertices.iter_mut().for_each(|v| v.color = k(v.color));
            } else {
                let mut mm = (**m).clone();
                mm.vertices.iter_mut().for_each(|v| v.color = k(v.color));
                *m = std::sync::Arc::new(mm);
            }
        }
        Shape::Vec(v) => v.iter_mut().for_each(faint),
        _ => {}
    }
}
