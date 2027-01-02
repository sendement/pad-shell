//! Caps Lock and Num Lock: a word at the bottom when one is switched.
//! Hyprland tells of no such change, so its keyboards are looked at a few
//! times a second; the one that changed says how it is now (keyd's virtual
//! keyboard and the real ones behind it need not agree).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static NUM: AtomicBool = AtomicBool::new(false);

/// Num Lock as the keyboards have it: the shell's own virtual one says the
/// same, or the window it typed into would take Num Lock for off.
pub fn num() -> bool {
    NUM.load(Ordering::Relaxed)
}

pub fn spawn() {
    let _ = std::thread::Builder::new().name("locks".into()).spawn(|| {
        let mut was: HashMap<String, (bool, bool)> = HashMap::new();
        loop {
            let Some(now) = states() else {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            };
            if was.is_empty() {
                NUM.store(now.values().any(|(_, num)| *num), Ordering::Relaxed);
            }
            for (text, on) in changed(&was, &now) {
                if text == "Num Lock" {
                    NUM.store(on, Ordering::Relaxed);
                }
                crate::popup::send(crate::popup::Cmd::Hint { what: crate::popup::Said::Lock(text.into(), on), at: None });
            }
            was = now;
            std::thread::sleep(Duration::from_millis(300));
        }
    });
}

/// Each keyboard's Caps Lock and Num Lock (not the shell's own).
fn states() -> Option<HashMap<String, (bool, bool)>> {
    let v: serde_json::Value = serde_json::from_str(&crate::hypr::request_blocking("j/devices").ok()?).ok()?;
    Some(
        v["keyboards"]
            .as_array()?
            .iter()
            .filter_map(|k| {
                let name = k["name"].as_str()?;
                (!name.starts_with("pad-shell") && !name.starts_with("hl-virtual"))
                    .then(|| (name.to_owned(), (k["capsLock"] == true, k["numLock"] == true)))
            })
            .collect(),
    )
}

/// What to say: a lock switched on a keyboard known before (a new one only
/// brings its own state).
fn changed(was: &HashMap<String, (bool, bool)>, now: &HashMap<String, (bool, bool)>) -> Vec<(&'static str, bool)> {
    let mut out = Vec::new();
    for (name, (caps, num)) in now {
        let Some((c0, n0)) = was.get(name) else { continue };
        if caps != c0 && !out.iter().any(|o: &(&str, bool)| o.0 == "Caps Lock") {
            out.push(("Caps Lock", *caps));
        }
        if num != n0 && !out.iter().any(|o: &(&str, bool)| o.0 == "Num Lock") {
            out.push(("Num Lock", *num));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_changed_is_said_once() {
        let was = HashMap::from([("a".to_owned(), (false, true)), ("b".to_owned(), (false, false))]);
        let now = HashMap::from([("a".to_owned(), (true, true)), ("b".to_owned(), (true, false)), ("new".to_owned(), (true, true))]);
        assert_eq!(changed(&was, &now), vec![("Caps Lock", true)]);
        assert!(changed(&now, &now).is_empty());
    }
}
