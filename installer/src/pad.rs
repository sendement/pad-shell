//! The gamepad, where the system lets us read it and nobody else makes keys
//! of it: pad-shell and Steam do.

use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode};
use ratatui::crossterm::event::KeyCode as Key;
use std::sync::mpsc::Sender;
use std::time::Duration;

fn others() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
        || std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| matches!(c.trim(), "pad-shell" | "steam")))
}

pub fn watch(tx: Sender<Key>) {
    std::thread::spawn(move || {
        let mut have: Vec<std::path::PathBuf> = Vec::new();
        loop {
            if !others() {
                for (path, d) in evdev::enumerate() {
                    if have.contains(&path) || !d.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_SOUTH) && k.contains(KeyCode::BTN_START)) {
                        continue;
                    }
                    have.push(path);
                    let tx = tx.clone();
                    std::thread::spawn(move || read(d, tx));
                }
                have.retain(|p| p.exists());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

fn read(mut d: Device, tx: Sender<Key>) {
    // The stick as a cross: once each time it goes over.
    let half = d.get_abs_state().ok().map(|a| a[AbsoluteAxisCode::ABS_X.0 as usize]).map_or((0, i32::MAX), |a| ((a.maximum + a.minimum) / 2, (a.maximum - a.minimum) / 4));
    let mut out = [0i32; 2];
    while let Ok(ev) = d.fetch_events() {
        for e in ev {
            let key = match e.destructure() {
                EventSummary::Key(_, k, 1) => match k {
                    KeyCode::BTN_SOUTH => Some(Key::Enter),
                    KeyCode::BTN_EAST => Some(Key::Esc),
                    KeyCode::BTN_START => Some(Key::F(10)),
                    KeyCode::BTN_DPAD_UP => Some(Key::Up),
                    KeyCode::BTN_DPAD_DOWN => Some(Key::Down),
                    KeyCode::BTN_DPAD_LEFT => Some(Key::Left),
                    KeyCode::BTN_DPAD_RIGHT => Some(Key::Right),
                    _ => None,
                },
                EventSummary::AbsoluteAxis(_, a, v) => {
                    let (i, v) = match a {
                        AbsoluteAxisCode::ABS_HAT0X => (2, v.signum()),
                        AbsoluteAxisCode::ABS_HAT0Y => (3, v.signum()),
                        AbsoluteAxisCode::ABS_X => (0, if (v - half.0).abs() > half.1 { (v - half.0).signum() } else { 0 }),
                        AbsoluteAxisCode::ABS_Y => (1, if (v - half.0).abs() > half.1 { (v - half.0).signum() } else { 0 }),
                        _ => continue,
                    };
                    if i < 2 && std::mem::replace(&mut out[i], v) == v {
                        continue;
                    }
                    match (i % 2, v) {
                        (0, 1) => Some(Key::Right),
                        (0, -1) => Some(Key::Left),
                        (1, 1) => Some(Key::Down),
                        (1, -1) => Some(Key::Up),
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(k) = key
                && tx.send(k).is_err()
            {
                return;
            }
        }
    }
}
