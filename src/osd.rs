//! Sound and brightness changed past the control panel: from the dock's
//! zones, by keys, by any other program. All of it ends in a chip that shows
//! the level (`popup::Said::Level`).
//!
//! A thread of its own: a monitor asked by its cable takes its time, and a
//! drag brings more than it can take. What has come meanwhile goes as one.

use crate::config::Config;
use crate::popup::{self, Place, Said};
use crate::quick::{self, LIGHT, Level};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Debug)]
enum Cmd {
    /// By so much of the whole; where on a dock it was done.
    Nudge(Level, f32, Option<Place>),
    /// Something about the sound outputs changed.
    Heard,
}

static TO: OnceLock<Sender<Cmd>> = OnceLock::new();

pub fn nudge(l: Level, by: f32, at: Option<Place>) {
    if let Some(t) = TO.get() {
        let _ = t.send(Cmd::Nudge(l, by, at));
    }
}

pub fn heard() {
    if let Some(t) = TO.get() {
        let _ = t.send(Cmd::Heard);
    }
}

pub fn spawn() {
    let (tx, rx) = channel();
    if TO.set(tx).is_ok()
        && let Err(e) = std::thread::Builder::new().name("levels".into()).spawn(move || run(rx))
    {
        log::error!("levels: {e}");
    }
}

/// The nudges that came together: one of each level, in their order.
fn sum(all: Vec<Cmd>) -> (Vec<(Level, f32, Option<Place>)>, bool) {
    let (mut out, mut heard) = (Vec::<(Level, f32, Option<Place>)>::new(), false);
    for c in all {
        match c {
            Cmd::Heard => heard = true,
            Cmd::Nudge(l, by, at) => match out.iter_mut().find(|o| o.0 == l) {
                Some(o) => (o.1, o.2) = (o.1 + by, at.or(o.2.take())),
                None => out.push((l, by, at)),
            },
        }
    }
    (out, heard)
}

/// What the default output is, how loud, muted or not.
type Sound = (String, f32, bool);

fn sound() -> Option<Sound> {
    let (v, m) = quick::sound(Level::Speaker)?;
    Some((crate::lenta_net::run("pactl", &["get-default-sink"]).trim().to_owned(), v, m))
}

/// Is it another level of the same output? Another output has its own.
fn changed(was: &Option<Sound>, now: &Option<Sound>) -> bool {
    matches!((was, now), (Some(a), Some(b)) if a.0 == b.0 && ((a.1 - b.1).abs() > 0.006 || a.2 != b.2))
}

fn show(l: Level, v: f32, muted: bool, at: Option<Place>) {
    // The panel shows it itself.
    if Config::load().level_card && crate::panel::where_open() != Some(false) {
        popup::send(popup::Cmd::Hint { what: Said::Level(l, v, muted), at });
    }
}

fn run(rx: Receiver<Cmd>) {
    let mut last = sound();
    // The level a drag goes on from: finer than what is read back.
    let mut fine: Option<(Level, String, f32, bool, Instant)> = None;
    while let Ok(first) = rx.recv() {
        let (nudges, heard) = sum(std::iter::once(first).chain(rx.try_iter()).collect());
        for (l, by, at) in nudges {
            let output = if l != Level::Brightness {
                String::new()
            } else {
                match &at {
                    Some(p) => p.output.clone(),
                    None => crate::screen::monitors().into_iter().find(|m| m.focused).map(|m| m.name).unwrap_or_default(),
                }
            };
            let kept = fine.take().filter(|f| f.0 == l && f.1 == output && f.4.elapsed() < Duration::from_secs(2));
            let mut light = LIGHT.lock().unwrap_or_else(|e| e.into_inner());
            let now = match (&kept, l) {
                (Some(f), _) => Some((f.2, f.3)),
                (None, Level::Brightness) => {
                    light.forget();
                    light.look_at(&output);
                    light.level().map(|v| (v, false))
                }
                (None, _) => quick::sound(l),
            };
            let Some((v, muted)) = now else {
                log::debug!("levels: no {l:?} here");
                continue;
            };
            // Over 100 % it may be set elsewhere, and is not thrown down.
            let low = if l == Level::Brightness { 0.01 } else { 0.0 };
            let to = (v + by).clamp(low, v.max(1.0));
            // Louder is to be heard.
            let unmute = muted && by > 0.0;
            show(l, to, muted && !unmute, at);
            let (ok, e) = if l == Level::Brightness { light.look_at(&output); light.set(to) } else { quick::set_level(l, to) };
            drop(light);
            if !ok {
                log::warn!("levels: {l:?}: {e}");
            }
            if unmute {
                quick::mute(l, false);
            }
            if l == Level::Speaker
                && let Some(s) = &mut last
            {
                (s.1, s.2) = (to, muted && !unmute);
            }
            fine = Some((l, output, to, muted && !unmute, Instant::now()));
        }
        if heard {
            let now = sound();
            if changed(&last, &now) && !quick::just_set() {
                // It goes on from what others have set.
                fine = fine.filter(|f| f.0 != Level::Speaker);
                if let Some((_, v, m)) = &now {
                    show(Level::Speaker, *v, *m, None);
                }
            }
            last = now.or(last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_goes_as_one() {
        let n = |l, by| Cmd::Nudge(l, by, None);
        let (all, heard) = sum(vec![n(Level::Speaker, 0.05), n(Level::Brightness, 0.1), Cmd::Heard, n(Level::Speaker, 0.05), n(Level::Speaker, -0.02)]);
        assert!(heard && all.len() == 2);
        assert!((all[0].1 - 0.08).abs() < 1e-5 && all[1].0 == Level::Brightness);
    }

    #[test]
    fn only_another_level_shows() {
        let s = |n: &str, v, m| Some((n.to_owned(), v, m));
        let was = s("a", 0.5, false);
        assert!(changed(&was, &s("a", 0.55, false)) && changed(&was, &s("a", 0.5, true)));
        // Rounded; headphones came; there was none.
        assert!(!changed(&was, &s("a", 0.504, false)) && !changed(&was, &s("b", 0.9, false)));
        assert!(!changed(&None, &was) && !changed(&was, &None));
    }
}
