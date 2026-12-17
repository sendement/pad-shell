//! Buttons as a code: d-pad, A B X Y, the bumpers and the triggers.

use evdev::{AbsoluteAxisCode as Abs, EventSummary, InputEvent, KeyCode as Key};

pub const MIN: usize = 6;
pub const MAX: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum In {
    /// One of the twelve.
    Sym(u8),
    /// Menu.
    Done,
    /// View.
    Erase,
    /// Guide: the password instead.
    Password,
}

/// A new code that will do.
pub fn good(code: &[u8]) -> Result<(), &'static str> {
    let mut kinds = code.to_vec();
    kinds.sort();
    kinds.dedup();
    let many = kinds.len();
    zeroize::Zeroize::zeroize(&mut kinds);
    if code.len() < MIN {
        Err("short")
    } else if many < 3 {
        Err("simple")
    } else {
        Ok(())
    }
}

/// One pad's axes, as buttons.
#[derive(Debug, Clone)]
pub struct Axes {
    /// Of the two triggers (Z, RZ), and whether they are pulled.
    pub range: [(i32, i32); 2],
    pub pulled: [bool; 2],
    pub hat: (i32, i32),
}

impl Axes {
    pub fn pull(&self, i: usize, v: i32) -> bool {
        let (lo, hi) = self.range[i];
        let part = (v - lo) as f32 / (hi - lo).max(1) as f32;
        // With some give, so that a half-pulled one does not chatter.
        if self.pulled[i] { part > 0.3 } else { part > 0.6 }
    }

    /// What this event presses, if anything; letting go is nothing.
    pub fn feed(&mut self, e: InputEvent) -> Option<In> {
        match e.destructure() {
            EventSummary::Key(_, k, 1) => Some(match k {
                Key::BTN_DPAD_UP => In::Sym(0),
                Key::BTN_DPAD_DOWN => In::Sym(1),
                Key::BTN_DPAD_LEFT => In::Sym(2),
                Key::BTN_DPAD_RIGHT => In::Sym(3),
                Key::BTN_SOUTH => In::Sym(4),
                Key::BTN_EAST => In::Sym(5),
                Key::BTN_NORTH => In::Sym(6),
                Key::BTN_WEST => In::Sym(7),
                Key::BTN_TL => In::Sym(8),
                Key::BTN_TR => In::Sym(9),
                Key::BTN_START => In::Done,
                Key::BTN_SELECT => In::Erase,
                Key::BTN_MODE => In::Password,
                _ => return None,
            }),
            EventSummary::AbsoluteAxis(_, a, v) => match a {
                Abs::ABS_HAT0X => {
                    let was = std::mem::replace(&mut self.hat.0, v.signum());
                    (v != 0 && was != v.signum()).then_some(In::Sym(if v < 0 { 2 } else { 3 }))
                }
                Abs::ABS_HAT0Y => {
                    let was = std::mem::replace(&mut self.hat.1, v.signum());
                    (v != 0 && was != v.signum()).then_some(In::Sym(if v < 0 { 0 } else { 1 }))
                }
                Abs::ABS_Z | Abs::ABS_RZ => {
                    let i = (a == Abs::ABS_RZ) as usize;
                    let on = self.pull(i, v);
                    let was = std::mem::replace(&mut self.pulled[i], on);
                    (on && !was).then_some(In::Sym(10 + i as u8))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evdev::EventType;

    #[test]
    fn twelve_symbols_each_once_a_press() {
        let mut x = Axes { range: [(0, 1023); 2], pulled: [false; 2], hat: (0, 0) };
        let key = |k: Key, v| InputEvent::new(EventType::KEY.0, k.0, v);
        let abs = |a: Abs, v| InputEvent::new(EventType::ABSOLUTE.0, a.0, v);
        let mut got = Vec::new();
        for e in [
            abs(Abs::ABS_HAT0Y, -1), abs(Abs::ABS_HAT0Y, 0), abs(Abs::ABS_HAT0Y, 1), abs(Abs::ABS_HAT0Y, 0),
            abs(Abs::ABS_HAT0X, -1), abs(Abs::ABS_HAT0X, 1), abs(Abs::ABS_HAT0X, 0),
            key(Key::BTN_SOUTH, 1), key(Key::BTN_SOUTH, 2), key(Key::BTN_SOUTH, 0),
            key(Key::BTN_EAST, 1), key(Key::BTN_NORTH, 1), key(Key::BTN_WEST, 1), key(Key::BTN_TL, 1), key(Key::BTN_TR, 1),
            abs(Abs::ABS_Z, 300), abs(Abs::ABS_Z, 700), abs(Abs::ABS_Z, 500), abs(Abs::ABS_Z, 700), abs(Abs::ABS_Z, 0),
            abs(Abs::ABS_RZ, 1023), abs(Abs::ABS_X, 30000), key(Key::BTN_THUMBL, 1),
        ] {
            got.extend(x.feed(e));
        }
        assert_eq!(got, (0..12).map(In::Sym).collect::<Vec<_>>());
        assert_eq!(x.feed(key(Key::BTN_START, 1)), Some(In::Done));
    }

    #[test]
    fn codes_that_will_do() {
        assert_eq!(good(&[1, 2, 3, 4, 5]), Err("short"));
        assert_eq!(good(&[1, 2, 1, 2, 1, 2, 1]), Err("simple"));
        assert_eq!(good(&[1, 2, 3, 1, 2, 3]), Ok(()));
    }
}
