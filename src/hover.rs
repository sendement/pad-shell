//! The virtual finger hovering over the shell's own surfaces: they react to
//! it as to the mouse (the dock's icons grow, the tray's lists open, rows
//! light up). A finger is a touch, and touches have no hover in Wayland; the
//! circles' thread (src/cursor.rs) knows where it is, finds the shell's
//! surface under it in Hyprland's list of layers, and tells the module that
//! drew it, which takes it as the pointer's motion.
//!
//! A surface that takes input in parts of itself only (the dock's icons, a
//! list over the whole screen) says which here, so that the finger finds
//! what is under those parts, as the mouse does.

use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use std::collections::HashMap;
use std::sync::Mutex;
use wayland_client::protocol::wl_surface::WlSurface;

/// Where a finger hovers over one of the shell's surfaces.
#[derive(Debug, Clone, PartialEq)]
pub struct At {
    pub namespace: String,
    pub output: String,
    /// On the surface, logical px.
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone)]
pub struct Hover {
    pub at: At,
    /// It went away from there.
    pub gone: bool,
}

impl Hover {
    /// As the mouse would have it on that surface.
    pub fn event(&self, surface: &WlSurface) -> PointerEvent {
        PointerEvent {
            surface: surface.clone(),
            position: (self.at.x, self.at.y),
            kind: if self.gone { PointerEventKind::Leave { serial: 0 } } else { PointerEventKind::Motion { time: 0 } },
        }
    }
}

type Sink = Box<dyn Fn(Hover) + Send>;

static SINKS: Mutex<Vec<(&'static [&'static str], Sink)>> = Mutex::new(Vec::new());

/// Rectangles added to and taken from a surface's input, in order
/// (`true`: added), by namespace and output.
type Ops = Vec<(bool, [i32; 4])>;
static REGIONS: Mutex<Option<HashMap<(String, String), Ops>>> = Mutex::new(None);

/// A module takes the finger's hover over its surfaces with these namespaces.
pub fn sink(namespaces: &'static [&'static str], f: impl Fn(Hover) + Send + 'static) {
    SINKS.lock().unwrap_or_else(|e| e.into_inner()).push((namespaces, Box::new(f)));
}

/// Some module takes it.
pub fn takes(namespace: &str) -> bool {
    SINKS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(ns, _)| ns.contains(&namespace))
}

pub fn send(h: Hover) {
    if let Some((_, f)) = SINKS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(ns, _)| ns.contains(&h.at.namespace.as_str())) {
        f(h);
    }
}

/// Where the surface takes input now (as given to set_input_region).
pub fn region(namespace: &str, output: &str, ops: Ops) {
    REGIONS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert((namespace.into(), output.into()), ops);
}

/// The surface takes input at (x, y) on it; one that never told takes it
/// all over.
pub fn inside(namespace: &str, output: &str, x: f32, y: f32) -> bool {
    let all = REGIONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ops) = all.as_ref().and_then(|a| a.get(&(namespace.to_owned(), output.to_owned()))) else { return true };
    hits(ops, x, y)
}

fn hits(ops: &[(bool, [i32; 4])], x: f32, y: f32) -> bool {
    let mut on = false;
    for (add, [rx, ry, w, h]) in ops {
        if x >= *rx as f32 && y >= *ry as f32 && x < (rx + w) as f32 && y < (ry + h) as f32 {
            on = *add;
        }
    }
    on
}

/// A layer of Hyprland's list, on its monitor (logical px).
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub namespace: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The layers of a monitor that are over its windows, the topmost first,
/// from `j/layers`; those of the top level not when a full-screen window
/// covers them.
pub fn over_windows(layers: &serde_json::Value, output: &str, origin: (f32, f32), fullscreen: bool) -> Vec<Layer> {
    let mut out = Vec::new();
    let Some(levels) = layers[output]["levels"].as_object() else { return out };
    for level in ["3", "2"] {
        if level == "2" && fullscreen {
            continue;
        }
        let Some(list) = levels.get(level).and_then(|l| l.as_array()) else { continue };
        for l in list.iter().rev() {
            let f = |k: &str| l[k].as_f64().unwrap_or(0.0) as f32;
            out.push(Layer {
                namespace: l["namespace"].as_str().unwrap_or_default().to_owned(),
                x: f("x") - origin.0,
                y: f("y") - origin.1,
                w: f("w"),
                h: f("h"),
            });
        }
    }
    out
}

/// What the finger at (x, y) on the monitor hovers over: the first layer
/// there that takes input at that spot, if it is one of the shell's
/// (the circles and the lens take none; the edges' strips are a few pixels
/// the dock under them is told of by itself).
pub fn pick(layers: &[Layer], output: &str, x: f32, y: f32) -> Option<At> {
    const NONE: [&str; 4] = ["pad-shell-finger", "pad-shell-lens", "pad-shell-edge", "pad-shell-joint"];
    for l in layers {
        if x < l.x || y < l.y || x >= l.x + l.w || y >= l.y + l.h || NONE.iter().any(|n| l.namespace.starts_with(n)) {
            continue;
        }
        let (lx, ly) = (x - l.x, y - l.y);
        if !inside(&l.namespace, output, lx, ly) {
            continue;
        }
        return takes(&l.namespace).then(|| At { namespace: l.namespace.clone(), output: output.into(), x: lx as f64, y: ly as f64 });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_go_in_order() {
        let ops = vec![(true, [0, 0, 100, 100]), (false, [40, 40, 20, 20])];
        assert!(hits(&ops, 10.0, 10.0));
        assert!(!hits(&ops, 50.0, 50.0));
        assert!(!hits(&ops, 150.0, 10.0));
        assert!(!hits(&[], 1.0, 1.0));
    }

    #[test]
    fn the_topmost_that_takes_it() {
        sink(&["pad-shell-testbar", "pad-shell-testlist"], |_| {});
        let layers = serde_json::json!({ "X-1": { "levels": {
            "2": [ { "namespace": "pad-shell-testbar", "x": 100, "y": 0, "w": 1280, "h": 40 } ],
            "3": [ { "namespace": "pad-shell-testlist", "x": 100, "y": 0, "w": 1280, "h": 720 },
                   { "namespace": "pad-shell-finger0", "x": 100, "y": 0, "w": 60, "h": 60 } ] } } });
        let all = over_windows(&layers, "X-1", (100.0, 0.0), false);
        assert_eq!(all.len(), 3);
        // The list over the whole screen takes only its rows.
        region("pad-shell-testlist", "X-1", vec![(true, [500, 40, 200, 300])]);
        assert_eq!(pick(&all, "X-1", 20.0, 20.0).map(|a| a.namespace), Some("pad-shell-testbar".into()));
        let on = pick(&all, "X-1", 600.0, 100.0).unwrap();
        assert_eq!((on.namespace.as_str(), on.x, on.y), ("pad-shell-testlist", 600.0, 100.0));
        // Under a full-screen window the bar of the top level is not there.
        let over = over_windows(&layers, "X-1", (100.0, 0.0), true);
        assert_eq!(pick(&over, "X-1", 20.0, 20.0), None);
        // Something not the shell's on top: nothing.
        let other = vec![Layer { namespace: "waybar".into(), x: 0.0, y: 0.0, w: 1280.0, h: 40.0 }, all[2].clone()];
        assert_eq!(pick(&other, "X-1", 20.0, 20.0), None);
    }
}
