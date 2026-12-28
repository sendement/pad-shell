//! The docks walked by a keyboard (the "dock" action): the arrows go along
//! one, Tab to the other, Enter is a click, Esc lets go. While it lasts the
//! dock has the keyboard to itself, as a window of the shell's does.
//!
//! And whether such a window is to take the keyboard as it opens.

use crate::{bar, dash};
use std::sync::Mutex;
use std::time::Duration;

/// Untouched for so long, the keyboard goes back to the windows.
pub const IDLE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dock {
    Apps,
    Bar,
}

/// The one walked, and its monitor.
static AT: Mutex<Option<(String, Dock)>> = Mutex::new(None);

fn there(output: &str, d: Dock) -> bool {
    match d {
        Dock::Apps => dash::here(output),
        Dock::Bar => bar::here(output),
    }
}

fn put(to: Option<(String, Dock)>) {
    let mut at = AT.lock().unwrap_or_else(|e| e.into_inner());
    if *at == to {
        return;
    }
    let of = |v: &Option<(String, Dock)>, d: Dock| v.as_ref().filter(|a| a.1 == d).map(|a| a.0.clone());
    // First the one that lets go: two cannot have it.
    let mut all = [Dock::Apps, Dock::Bar];
    all.sort_by_key(|d| of(&to, *d).is_some());
    for d in all {
        let (was, now) = (of(&at, d), of(&to, d));
        if was != now {
            match d {
                Dock::Apps => dash::walk(now),
                Dock::Bar => bar::walk(now),
            }
        }
    }
    *at = to;
}

/// To the docks of this monitor, or away from them. False: it shows none.
pub fn toggle(output: &str) -> bool {
    if AT.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        leave();
        return true;
    }
    let Some(d) = [Dock::Apps, Dock::Bar].into_iter().find(|d| there(output, *d)) else { return false };
    put(Some((output.to_owned(), d)));
    true
}

/// On to the other one, if there is one.
pub fn other() {
    let at = AT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((o, d)) = at {
        let to = if d == Dock::Apps { Dock::Bar } else { Dock::Apps };
        if there(&o, to) {
            put(Some((o, to)));
        }
    }
}

pub fn leave() {
    put(None);
}

/// Does a window of the shell's take the keyboard as it opens? In the PC
/// profile always. In the game one a game left without it may stop or go
/// silent: not when the pad opened it over a game.
pub fn takes_keys() -> bool {
    let pc = crate::profile::current() == "pc";
    let by_pad = crate::pad::used_ago() < Duration::from_secs(3);
    pc || takes(crate::devices::keyboard(), by_pad, || {
        let w = crate::hypr::request_blocking("j/activewindow").ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        w.is_some_and(|w| {
            let launcher = crate::actions::is_launcher(w["class"].as_str().unwrap_or_default());
            !launcher && (crate::game::is_game(&w) || w["fullscreen"].as_i64() == Some(2))
        })
    })
}

fn takes(keyboard: bool, by_pad: bool, game: impl Fn() -> bool) -> bool {
    keyboard && (!by_pad || !game())
}

/// The next of `n` that way, round the ends.
pub fn step(at: usize, n: usize, by: i32) -> usize {
    if n == 0 { 0 } else { (at as i64 + by as i64).rem_euclid(n as i64) as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_keeps_the_keyboard_from_the_pad_only() {
        assert!(takes(true, false, || true));
        assert!(takes(true, true, || false));
        assert!(!takes(true, true, || true));
        // None to type on: a handheld.
        assert!(!takes(false, false, || false));
    }

    #[test]
    fn round_the_ends() {
        assert_eq!((step(0, 3, -1), step(2, 3, 1), step(1, 3, 1), step(5, 0, 1)), (2, 0, 2, 0));
    }
}
