//! The workspaces in a row, as the dock, stepping through them and the task
//! view show them: those with windows, the one on screen, the empty one kept
//! at the end (hypr/pad-shell.lua), and, where their numbers are left alone,
//! the empty ones between them, which Hyprland itself does not keep.

use serde_json::Value;

/// How the dock shows them: id, English, Russian.
pub const STYLES: [(&str, &str, &str); 6] = [
    ("dots", "Dots", "Точки"),
    ("squares", "Squares", "Квадраты"),
    ("lines", "Lines", "Полоски"),
    ("numbers", "Numbers", "Цифры"),
    ("icons", "Programs' icons", "Значки программ"),
    ("count", "Which of how many", "Номер из скольких"),
];

/// The whole of a canvas (hypr/shell/canvas.lua) in a picture as big as the
/// screen: how much smaller, and moved by how much. `wins`: left, top, width,
/// height, of the screen's. Nothing where all of them are on the screen.
pub fn whole(wins: impl Iterator<Item = [f32; 4]>) -> Option<(f32, f32, f32)> {
    let (mut a, mut b) = ((0.0f32, 0.0f32), (1.0f32, 1.0f32));
    let mut first = true;
    // (Floating ones put away for another monitor are far off.)
    for [x, y, w, h] in wins.filter(|r| r[0] > -8.0 || r[1] > -8.0) {
        if first {
            (a, b, first) = ((x, y), (x + w, y + h), false);
        } else {
            a = (a.0.min(x), a.1.min(y));
            b = (b.0.max(x + w), b.1.max(y + h));
        }
    }
    if first || (a.0 > -0.02 && a.1 > -0.02 && b.0 < 1.02 && b.1 < 1.02) {
        return None;
    }
    let size = (b.0 - a.0, b.1 - a.1);
    let k = (0.96 / size.0.max(size.1)).min(1.0);
    Some((k, 0.5 - (a.0 + size.0 / 2.0) * k, 0.5 - (a.1 + size.1 / 2.0) * k))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Desk {
    pub id: i64,
    /// Its monitor, as listed.
    pub mon: usize,
    pub empty: bool,
}

/// All of them by number, from Hyprland's workspaces and monitors. `tidy`:
/// empty ones between are not to be there (the setting).
pub fn list(spaces: &Value, mons: &Value, tidy: bool) -> Vec<Desk> {
    let mons = mons.as_array().map(Vec::as_slice).unwrap_or_default();
    let active: Vec<Option<i64>> = mons.iter().map(|m| m["activeWorkspace"]["id"].as_i64()).collect();
    let mut all: Vec<Desk> = spaces
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let id = w["id"].as_i64().filter(|id| *id > 0)?;
            let mon = mons.iter().position(|m| m["name"] == w["monitor"])?;
            let empty = w["windows"].as_i64().unwrap_or(0) == 0;
            (!empty || w["ispersistent"] == true || active[mon] == Some(id)).then_some(Desk { id, mon, empty })
        })
        .collect();
    for (mon, id) in active.iter().enumerate().filter_map(|(m, a)| Some((m, a.filter(|a| *a > 0)?))) {
        if !all.iter().any(|d| d.id == id) {
            all.push(Desk { id, mon, empty: true });
        }
    }
    all.sort_by_key(|d| d.id);
    if tidy {
        return all;
    }
    // One missing goes with the nearest before it, else after; to a monitor
    // with the PC profile (in the game one empty ones mean nothing).
    let pc: Vec<bool> = mons.iter().map(|m| crate::profile::of_monitor(m) == "pc").collect();
    gaps(&all, &pc)
}

fn gaps(all: &[Desk], pc: &[bool]) -> Vec<Desk> {
    let last = all.last().map_or(0, |d| d.id);
    // 1 is the launcher's while some monitor has the game profile.
    let first = if pc.iter().all(|p| *p) { 1 } else { 2 };
    let ok = |d: &&Desk| pc.get(d.mon) == Some(&true);
    let mut out = all.to_vec();
    for id in first..last {
        if all.iter().any(|d| d.id == id) {
            continue;
        }
        let near = all.iter().rev().filter(|d| d.id < id).find(ok).or_else(|| all.iter().filter(|d| d.id > id).find(ok));
        if let Some(d) = near {
            out.push(Desk { id, mon: d.mon, empty: true });
        }
    }
    out.sort_by_key(|d| d.id);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids(d: &[Desk], mon: usize) -> Vec<(i64, bool)> {
        d.iter().filter(|d| d.mon == mon).map(|d| (d.id, d.empty)).collect()
    }

    #[test]
    fn a_whole_canvas() {
        assert_eq!(whole([[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 0.5, 1.0]].into_iter()), None);
        assert_eq!(whole(std::iter::empty()), None);
        // Three in a row, looked at from the last; one is put away.
        let (k, x, y) = whole([[-2.0, 0.0, 1.0, 1.0], [-1.0, 0.0, 1.0, 1.0], [0.0, 0.0, 1.0, 1.0], [-15.0, -25.0, 0.3, 0.3]].into_iter()).unwrap();
        assert!((k - 0.32).abs() < 1e-4 && (-2.0 * k + x - 0.02).abs() < 1e-4 && (y + k / 2.0 - 0.5).abs() < 1e-4);
    }

    #[test]
    fn those_there() {
        let mons = json!([{ "name": "A", "activeWorkspace": { "id": 4 } }]);
        let ws = |id: i64, n: i64, kept: bool| json!({ "id": id, "monitor": "A", "windows": n, "ispersistent": kept });
        let spaces = json!([ws(6, 0, true), ws(1, 2, false), ws(4, 0, false), ws(5, 0, false), ws(-98, 1, false)]);
        assert_eq!(ids(&list(&spaces, &mons, true), 0), [(1, false), (4, true), (6, true)]);
        // The one on screen, not told of yet.
        assert_eq!(ids(&list(&json!([]), &mons, true), 0), [(4, true)]);
    }

    #[test]
    fn empty_ones_between() {
        let d = |id, mon| Desk { id, mon, empty: false };
        let one = gaps(&[d(1, 0), d(4, 0), d(6, 0)], &[true]);
        assert_eq!(ids(&one, 0), [(1, false), (2, true), (3, true), (4, false), (5, true), (6, false)]);
        assert_eq!(ids(&gaps(&[d(3, 0)], &[true]), 0), [(1, true), (2, true), (3, false)]);
        // Each beside its neighbour, none on a game's monitor.
        let two = gaps(&[d(1, 0), d(3, 1), d(5, 0)], &[true, true]);
        assert_eq!((ids(&two, 0), ids(&two, 1)), (vec![(1, false), (2, true), (5, false)], vec![(3, false), (4, true)]));
        let game = gaps(&[d(3, 0), d(5, 1)], &[false, true]);
        assert_eq!((ids(&game, 0), ids(&game, 1)), (vec![(3, false)], vec![(2, true), (4, true), (5, false)]));
        assert!(gaps(&[d(2, 0), d(5, 0)], &[false]).len() == 2);
    }
}
