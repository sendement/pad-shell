//! DualSense and DualShock 4: the kernel (hid_playstation) shows the pad and
//! its touchpad as devices of their own. Both are taken whole, so nobody else
//! hears them there; Steam reads the pad past them (hidraw), as it does with
//! the Steam Controller, and the same holds for it (see `pad`).
//!
//! A game may be started to see the pad itself (it is not in the list of
//! those hidden): then it is the game's, and only Guide is ours.

use crate::steampad::{self, Ev, Rumble, State, Thumb};
use evdev::{
    AbsoluteAxisCode, Device, EventSummary, FFEffect, FFEffectData, FFEffectKind, FFReplay, FFTrigger, KeyCode,
    SynchronizationCode,
};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

const SONY: u16 = 0x054c;
/// DualSense, its Edge; DualShock 4 of both kinds and its dongle.
pub const PRODUCTS: [u16; 5] = [0x0ce6, 0x0df2, 0x05c4, 0x09cc, 0x0ba0];

/// The game in front sees the pad itself.
pub static NATIVE: AtomicBool = AtomicBool::new(false);

/// As bits of `steampad::State`. Square and triangle are where they are, not
/// as the Xbox pad's driver has them.
const KEYS: [(KeyCode, u32); 11] = [
    (KeyCode::BTN_SOUTH, 0),
    (KeyCode::BTN_EAST, 1),
    (KeyCode::BTN_WEST, 2),
    (KeyCode::BTN_NORTH, 3),
    (KeyCode::BTN_THUMBR, 5),
    (KeyCode::BTN_START, 6),
    (KeyCode::BTN_TR, 9),
    (KeyCode::BTN_SELECT, 14),
    (KeyCode::BTN_THUMBL, 15),
    (KeyCode::BTN_MODE, 16),
    (KeyCode::BTN_TL, 19),
];
const GUIDE: u32 = 1 << 16;

/// So much of the touchpad is as far as half of a Steam Controller's.
const REACH: f32 = 640.0;

/// A touch on the touchpad, as it comes.
#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    on: bool,
    x: i32,
    y: i32,
    /// Which finger it is (0: the right one), since it came.
    side: Option<usize>,
}

#[derive(Debug, Default)]
struct Now {
    buttons: u32,
    /// LX, LY, RX, RY: -1..1, down positive.
    sticks: [f32; 4],
    /// 0..255.
    trig: [i32; 2],
    hat: [i32; 2],
    slots: [Slot; 2],
    slot: usize,
    /// The touchpad is one button: whose finger pressed it.
    click: Option<usize>,
    /// The finger that came last.
    last: usize,
}

impl Now {
    fn key(&mut self, k: KeyCode, down: bool) {
        if let Some((_, bit)) = KEYS.iter().find(|x| x.0 == k) {
            self.buttons = self.buttons & !(1 << bit) | (down as u32) << bit;
        }
    }

    /// `v` of `lo..hi`.
    fn axis(&mut self, a: AbsoluteAxisCode, v: i32, (lo, hi): (i32, i32)) {
        let t = (v - lo) as f32 / (hi - lo).max(1) as f32;
        let stick = [AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y, AbsoluteAxisCode::ABS_RX, AbsoluteAxisCode::ABS_RY];
        if let Some(i) = stick.iter().position(|s| *s == a) {
            self.sticks[i] = t * 2.0 - 1.0;
        }
        match a {
            AbsoluteAxisCode::ABS_Z => self.trig[0] = (t * 255.0) as i32,
            AbsoluteAxisCode::ABS_RZ => self.trig[1] = (t * 255.0) as i32,
            AbsoluteAxisCode::ABS_HAT0X => self.hat[0] = v.signum(),
            AbsoluteAxisCode::ABS_HAT0Y => self.hat[1] = v.signum(),
            _ => {}
        }
    }

    fn touch(&mut self, a: AbsoluteAxisCode, v: i32) {
        if a == AbsoluteAxisCode::ABS_MT_SLOT {
            self.slot = v.clamp(0, 1) as usize;
            return;
        }
        let s = &mut self.slots[self.slot];
        match a {
            AbsoluteAxisCode::ABS_MT_TRACKING_ID => *s = Slot { on: v >= 0, side: None, ..*s },
            AbsoluteAxisCode::ABS_MT_POSITION_X => s.x = v,
            AbsoluteAxisCode::ABS_MT_POSITION_Y => s.y = v,
            _ => {}
        }
    }

    /// A report is over: whose each new touch is. The half it came to says,
    /// unless that finger is there already.
    fn settle(&mut self, (w, _): (i32, i32)) {
        for i in 0..2 {
            let s = self.slots[i];
            if s.on && s.side.is_none() {
                let side = (s.x < w / 2) as usize;
                let side = if self.slots[1 - i].on && self.slots[1 - i].side == Some(side) { 1 - side } else { side };
                self.slots[i].side = Some(side);
                self.last = side;
            }
        }
        if self.click.is_some_and(|c| !self.slots.iter().any(|s| s.on && s.side == Some(c))) {
            self.click = None;
        }
    }

    fn click(&mut self, down: bool) {
        // With both there, the one that came last presses.
        let there = |side: usize| self.slots.iter().any(|s| s.on && s.side == Some(side));
        self.click = match down {
            true if there(self.last) => Some(self.last),
            true if there(1 - self.last) => Some(1 - self.last),
            _ => None,
        };
    }

    fn state(&self, (w, h): (i32, i32)) -> State {
        let bit = |b: u32, on: bool| (on as u32) << b;
        let buttons = self.buttons | bit(11, self.hat[0] > 0) | bit(12, self.hat[0] < 0) | bit(10, self.hat[1] > 0) | bit(13, self.hat[1] < 0);
        let thumbs = [0, 1].map(|side| {
            let s = self.slots.iter().find(|s| s.on && s.side == Some(side))?;
            let mid = if side == 1 { w / 4 } else { w * 3 / 4 };
            let click = self.click == Some(side);
            Some(Thumb { at: ((s.x - mid) as f32 / REACH, (s.y - h / 2) as f32 / REACH), press: if click { 1.0 } else { 0.0 } })
        });
        State::of(buttons, self.sticks, self.trig, thumbs)
    }
}

struct Pad {
    sys: String,
    pad: Device,
    touch: Option<Device>,
    ranges: Vec<(u16, (i32, i32))>,
    size: (i32, i32),
    now: Now,
    told: State,
    grabbed: bool,
    effect: Option<FFEffect>,
}

/// Nodes of the kernel's devices of Sony's pads: which pad (by its HID
/// device), the node.
fn nodes() -> Vec<(String, PathBuf)> {
    let all = std::fs::read_dir("/sys/class/input").into_iter().flatten().flatten();
    let mut v: Vec<_> = all
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = |k: &str| u16::from_str_radix(std::fs::read_to_string(e.path().join("device/id").join(k)).ok()?.trim(), 16).ok();
            if !name.starts_with("event") || id("vendor")? != SONY || !PRODUCTS.contains(&id("product")?) {
                return None;
            }
            // A pad and its touchpad have one parent (virtual ones, for
            // tests, one name's beginning).
            let up = std::fs::canonicalize(e.path().join("device/device")).ok();
            let called = std::fs::read_to_string(e.path().join("device/name")).unwrap_or_default();
            let whose = up.map_or_else(|| called.trim().trim_end_matches(" Touchpad").to_owned(), |p| p.to_string_lossy().into_owned());
            Some((whose, PathBuf::from("/dev/input").join(name)))
        })
        .collect();
    v.sort();
    v
}

pub fn here() -> bool {
    !nodes().is_empty()
}

fn ranges(d: &Device) -> Vec<(u16, (i32, i32))> {
    d.get_absinfo().map(|a| a.map(|(c, i)| (c.0, (i.minimum(), i.maximum()))).collect()).unwrap_or_default()
}

fn find(pads: &mut Vec<Pad>) {
    let all = nodes();
    let mut whose: Vec<&String> = all.iter().map(|n| &n.0).collect();
    whose.dedup();
    for sys in whose {
        if pads.iter().any(|p| p.sys == *sys && p.touch.is_some()) {
            continue;
        }
        let (mut pad, mut touch) = (None, None);
        for (_, path) in all.iter().filter(|n| n.0 == *sys) {
            let Ok(d) = Device::open(path) else { continue };
            let has = |k| d.supported_keys().is_some_and(|s| s.contains(k));
            if has(KeyCode::BTN_SOUTH) {
                pad = Some(d);
            } else if has(KeyCode::BTN_TOOL_FINGER) {
                touch = Some(d);
            }
        }
        let size = |t: &Device| {
            let r = ranges(t);
            let of = |a: AbsoluteAxisCode| r.iter().find(|x| x.0 == a.0).map_or(1, |x| x.1.1 + 1);
            (of(AbsoluteAxisCode::ABS_MT_POSITION_X), of(AbsoluteAxisCode::ABS_MT_POSITION_Y))
        };
        for d in pad.iter_mut().chain(touch.iter_mut()) {
            if let Err(e) = d.set_nonblocking(true) {
                log::debug!("sony pad: {e}");
            }
        }
        // Its touchpad may come a moment later than the pad.
        if let Some(p) = pads.iter_mut().find(|p| p.sys == *sys) {
            if let Some(mut t) = touch {
                if p.grabbed {
                    let _ = t.grab();
                }
                p.size = size(&t);
                p.touch = Some(t);
            }
            continue;
        }
        let Some(pad) = pad else { continue };
        log::info!("sony pad: {}", pad.name().unwrap_or("?"));
        pads.push(Pad {
            sys: sys.clone(),
            ranges: ranges(&pad),
            size: touch.as_ref().map_or((1920, 1080), size),
            pad,
            touch,
            now: Now::default(),
            told: State::default(),
            grabbed: false,
            effect: None,
        });
    }
}

impl Pad {
    /// Takes it from everybody else, or gives it back.
    fn take(&mut self, on: bool) {
        if on == self.grabbed {
            return;
        }
        for d in std::iter::once(&mut self.pad).chain(self.touch.as_mut()) {
            if let Err(e) = if on { d.grab() } else { d.ungrab() } {
                // Tried again by and by.
                log::debug!("sony pad: {e}");
                return;
            }
        }
        self.grabbed = on;
    }

    /// Reads what has come. False: it is gone.
    fn read(&mut self, mut each: impl FnMut(&mut Now, &[(u16, (i32, i32))])) -> bool {
        let gone = |e: &std::io::Error| !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted);
        match self.pad.fetch_events() {
            Ok(all) => {
                for ev in all {
                    match ev.destructure() {
                        EventSummary::Key(_, k, v) if v != 2 => self.now.key(k, v == 1),
                        EventSummary::AbsoluteAxis(_, a, v) => {
                            let r = self.ranges.iter().find(|r| r.0 == a.0).map_or((0, 255), |r| r.1);
                            self.now.axis(a, v, r);
                        }
                        EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => each(&mut self.now, &self.ranges),
                        _ => {}
                    }
                }
            }
            Err(e) if gone(&e) => return false,
            Err(_) => {}
        }
        let Some(t) = &mut self.touch else { return true };
        match t.fetch_events() {
            Ok(all) => {
                let mut click = None;
                for ev in all {
                    match ev.destructure() {
                        EventSummary::Key(_, KeyCode::BTN_LEFT, v) => click = Some(v == 1),
                        EventSummary::AbsoluteAxis(_, a, v) => self.now.touch(a, v),
                        EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                            self.now.settle(self.size);
                            if let Some(down) = click.take() {
                                self.now.click(down);
                            }
                            each(&mut self.now, &self.ranges);
                        }
                        _ => {}
                    }
                }
                true
            }
            Err(e) => !gone(&e),
        }
    }

    fn rumble(&mut self, r: Rumble) {
        if let Some(e) = &mut self.effect {
            let _ = e.stop();
        }
        if (r.strong, r.weak) == (0, 0) {
            return;
        }
        let data = FFEffectData {
            direction: 0,
            trigger: FFTrigger { button: 0, interval: 0 },
            replay: FFReplay { length: r.long.as_millis().min(60_000) as u16, delay: 0 },
            kind: FFEffectKind::Rumble { strong_magnitude: r.strong, weak_magnitude: r.weak },
        };
        let same = self.effect.as_mut().is_some_and(|e| e.update(data).is_ok());
        if !same {
            self.effect = self.pad.upload_ff_effect(data).map_err(|e| log::debug!("sony pad: rumble: {e}")).ok();
        }
        if let Some(e) = &mut self.effect {
            let _ = e.play(1);
        }
    }
}

/// `held`: the shell has the pad.
pub fn spawn(tx: UnboundedSender<Ev>, held: Arc<AtomicBool>) -> Sender<Rumble> {
    let (rtx, rrx) = channel();
    if let Err(e) = std::thread::Builder::new().name("sonypad".into()).spawn(move || run(tx, held, rrx)) {
        log::warn!("sony pad: {e}");
    }
    rtx
}

fn run(tx: UnboundedSender<Ev>, held: Arc<AtomicBool>, rumble: Receiver<Rumble>) {
    let mut pads: Vec<Pad> = Vec::new();
    let mut looked: Option<Instant> = None;
    loop {
        if looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            looked = Some(Instant::now());
            find(&mut pads);
        }
        let native = || NATIVE.load(Ordering::SeqCst) && !held.load(Ordering::SeqCst);
        for p in &mut pads {
            p.take(!native());
        }
        let mine = steampad::IN_HAND.load(Ordering::SeqCst) == steampad::SONY;
        while let Ok(r) = rumble.try_recv() {
            for p in pads.iter_mut().filter(|_| mine || (r.strong, r.weak) == (0, 0)) {
                p.rumble(r);
            }
        }
        let fds = pads.iter().flat_map(|p| [Some(p.pad.as_raw_fd()), p.touch.as_ref().map(|t| t.as_raw_fd())]).flatten();
        let mut fds: Vec<libc::pollfd> = fds.map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
        // In hand, it may be told to rumble: that waits no longer.
        let wait = if pads.is_empty() { 2000 } else if mine { 20 } else { 250 };
        // SAFETY: as many as there are; the devices outlive the call.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
        pads.retain_mut(|p| {
            let (size, mut told) = (p.size, p.told);
            let here = p.read(|now, _| {
                let mut s = now.state(size);
                if native() {
                    s = State::of(s.buttons & GUIDE, [0.0; 4], [0; 2], [None; 2]);
                }
                for e in s.since(&told) {
                    steampad::IN_HAND.store(steampad::SONY, Ordering::SeqCst);
                    let _ = tx.send(e);
                }
                told = s;
            });
            p.told = told;
            if !here {
                log::info!("sony pad gone");
                for e in State::default().since(&told) {
                    let _ = tx.send(e);
                }
            }
            here
        });
        if tx.is_closed() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chord::Btn;
    use evdev::{EventType, InputEvent};

    const SIZE: (i32, i32) = (1920, 1080);

    #[test]
    fn buttons_are_where_they_are() {
        let mut n = Now::default();
        let rest = n.state(SIZE);
        // Square is X: the virtual pad calls that "north".
        n.key(KeyCode::BTN_WEST, true);
        assert_eq!(n.state(SIZE).since(&rest), [Ev::Input(InputEvent::new(EventType::KEY.0, KeyCode::BTN_NORTH.0, 1))]);
        assert_eq!(crate::pad::btn_of(KeyCode::BTN_NORTH), Some(Btn::X));
        n.key(KeyCode::BTN_WEST, false);
        // At rest the sticks are at 127..129 of 255.
        for a in [AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y, AbsoluteAxisCode::ABS_RX, AbsoluteAxisCode::ABS_RY] {
            n.axis(a, 129, (0, 255));
        }
        assert!(n.state(SIZE).since(&rest).is_empty());
        n.axis(AbsoluteAxisCode::ABS_Y, 0, (0, 255));
        n.axis(AbsoluteAxisCode::ABS_HAT0Y, -1, (-1, 1));
        let s = n.state(SIZE);
        assert!(s.axes[1] < -32700 && s.axes[7] == -1, "{s:?}");
    }

    #[test]
    fn two_thumbs_on_one_touchpad() {
        let mut n = Now::default();
        let put = |n: &mut Now, slot, id, x, y| {
            n.touch(AbsoluteAxisCode::ABS_MT_SLOT, slot);
            n.touch(AbsoluteAxisCode::ABS_MT_TRACKING_ID, id);
            n.touch(AbsoluteAxisCode::ABS_MT_POSITION_X, x);
            n.touch(AbsoluteAxisCode::ABS_MT_POSITION_Y, y);
            n.settle(SIZE);
        };
        put(&mut n, 0, 1, 480, 540);
        let s = n.state(SIZE);
        assert_eq!((s.thumbs[0], s.thumbs[1].map(|t| (t.at, t.press))), (None, Some(((0.0, 0.0), 0.0))));
        // Over the middle it is the same finger still.
        n.touch(AbsoluteAxisCode::ABS_MT_POSITION_X, 1500);
        n.settle(SIZE);
        assert!(n.state(SIZE).thumbs[0].is_none());
        // Another one there: the other finger; it came last, it presses.
        put(&mut n, 1, 2, 300, 540);
        n.click(true);
        let press = |n: &Now| n.state(SIZE).thumbs.map(|t| t.map(|t| t.press));
        assert_eq!(press(&n), [Some(1.0), Some(0.0)]);
        n.touch(AbsoluteAxisCode::ABS_MT_TRACKING_ID, -1);
        n.settle(SIZE);
        assert_eq!(press(&n), [None, Some(0.0)]);
    }
}
