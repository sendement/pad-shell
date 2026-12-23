//! DualSense and DualShock 4: the kernel (hid_playstation) shows the pad and
//! its touchpad as devices of their own. Both are taken whole, so nobody else
//! hears them there; Steam reads the pad past them (hidraw), as it does with
//! the Steam Controller, and the same holds for it (see `pad`).
//!
//! While Steam has the pad open, its helper (steamos-manager) turns the
//! touchpad off for everybody else ("inhibited"): then the touches are read
//! past the kernel's device too.
//!
//! A game may be started to see the pad itself (it is not in the list of
//! those hidden): then it is the game's, and only Guide is ours.

use crate::gyro;
use crate::steampad::{self, Ev, Rumble, Shake, State, Thumb};
use evdev::{
    AbsoluteAxisCode, Device, EventSummary, EventType, FFEffect, FFEffectData, FFEffectKind, FFReplay, FFTrigger, KeyCode, MiscCode, PropType,
    SynchronizationCode,
};
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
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
/// A code is pressed: its service has the pads (`pad::Handle::lend`).
pub static LENT: AtomicBool = AtomicBool::new(false);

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

/// What the touchpad does in a pad's own report: each finger's number and
/// place (None: not there), and whether it is pressed. The kernel's
/// hid-playstation has the layouts.
fn raw_touch(product: u16, r: &[u8]) -> Option<([Option<(u8, i32, i32)>; 2], bool)> {
    let sense = matches!(product, 0x0ce6 | 0x0df2);
    // By wire, by Bluetooth.
    let (buttons, points) = match (sense, *r.first()?, r.len()) {
        (true, 0x01, 64..) => (10, 33),
        (true, 0x31, 64..) => (11, 34),
        (false, 0x01, 64..) => (7, 35),
        (false, 0x11, 64..) => (9, 37),
        _ => return None,
    };
    let point = |i: usize| {
        let p = &r[points + i * 4..][..4];
        let (a, b, c, d) = (p[0], p[1] as i32, p[2] as i32, p[3] as i32);
        (a & 0x80 == 0).then_some((a & 0x7f, (c & 0x0f) << 8 | b, d << 4 | c >> 4))
    };
    Some(([point(0), point(1)], r[buttons] & 2 != 0))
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

    /// As `raw_touch` has it. True: something is new.
    fn raw(&mut self, (points, pressed): ([Option<(u8, i32, i32)>; 2], bool), ids: &mut [Option<u8>; 2], was: &mut bool, size: (i32, i32)) -> bool {
        let mut new = false;
        for i in 0..2 {
            let s = &mut self.slots[i];
            let id = points[i].map(|p| p.0);
            if id != ids[i] {
                // Another touch, though none was seen to end.
                *s = Slot { on: id.is_some(), side: None, ..*s };
                ids[i] = id;
                new = true;
            }
            if let Some((_, x, y)) = points[i].filter(|p| (p.1, p.2) != (s.x, s.y)) {
                (s.x, s.y) = (x, y);
                new = true;
            }
        }
        if new {
            self.settle(size);
        }
        if pressed != *was {
            *was = pressed;
            self.click(pressed);
            new = true;
        }
        new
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
    /// Its sensors, while a game has a use for them.
    motion: Option<Motion>,
    /// When they were looked for.
    looked: Option<Instant>,
    ranges: Vec<(u16, (i32, i32))>,
    size: (i32, i32),
    now: Now,
    told: State,
    /// The touchpad's switch (see the top), its pad's own reports while it
    /// is off.
    off: Option<PathBuf>,
    raw: Option<Raw>,
    grabbed: bool,
    effect: Option<FFEffect>,
}

/// A pad's own reports, for its touches.
struct Raw {
    file: File,
    ids: [Option<u8>; 2],
    pressed: bool,
}

/// A pad's sensors: what they show, and when it was.
struct Motion {
    dev: Device,
    now: [i32; 6],
    /// What is one degree a second, one g.
    unit: [f32; 2],
    at: Option<Instant>,
    stamp: Option<i32>,
    sense: gyro::Motion,
}

const SENSORS: [AbsoluteAxisCode; 6] =
    [AbsoluteAxisCode::ABS_RX, AbsoluteAxisCode::ABS_RY, AbsoluteAxisCode::ABS_RZ, AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y, AbsoluteAxisCode::ABS_Z];

impl Motion {
    fn open(sys: &str) -> Option<Motion> {
        let sensors = |path: &PathBuf| {
            let d = Device::open(path).ok()?;
            d.properties().contains(PropType::ACCELEROMETER).then_some(d)
        };
        let dev = nodes().iter().filter(|n| n.0 == sys).find_map(|n| sensors(&n.1))?;
        dev.set_nonblocking(true).ok()?;
        let all: Vec<_> = dev.get_absinfo().ok()?.collect();
        let of = |a: AbsoluteAxisCode| all.iter().find(|x| x.0 == a).map(|x| x.1);
        let unit = |a, usual| of(a).map(|i| i.resolution()).filter(|r| *r > 0).map_or(usual, |r| r as f32);
        Some(Motion {
            now: SENSORS.map(|a| of(a).map_or(0, |i| i.value())),
            unit: [unit(AbsoluteAxisCode::ABS_RX, 1024.0), unit(AbsoluteAxisCode::ABS_X, 8192.0)],
            dev,
            at: None,
            stamp: None,
            sense: Default::default(),
        })
    }

    /// False: it is gone.
    fn read(&mut self, mut turned: impl FnMut(f32, f32, f32)) -> bool {
        let all = match self.dev.fetch_events() {
            Ok(all) => all,
            Err(e) => return matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted),
        };
        let mut stamp = None;
        for ev in all {
            match ev.destructure() {
                EventSummary::AbsoluteAxis(_, a, v) => {
                    if let Some(i) = SENSORS.iter().position(|s| *s == a) {
                        self.now[i] = v;
                    }
                }
                EventSummary::Misc(_, MiscCode::MSC_TIMESTAMP, v) => stamp = Some(v),
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                    // By the pad's own clock (us): over the air they come in
                    // bunches.
                    let now = Instant::now();
                    let dt = match (self.stamp, stamp) {
                        (Some(a), Some(b)) => (b as u32).wrapping_sub(a as u32) as f32 / 1e6,
                        _ => self.at.map_or(0.0, |t| (now - t).as_secs_f32()),
                    };
                    (self.stamp, self.at) = (stamp.take(), Some(now));
                    let of = |i: usize| self.now[i] as f32 / self.unit[i / 3];
                    let aims = gyro::AIM.load(Ordering::SeqCst) && !gyro::OWN.load(Ordering::SeqCst) && steampad::IN_HAND.load(Ordering::SeqCst) == steampad::SONY;
                    let (x, y) = self.sense.read([of(0), of(1), of(2)], [of(3), of(4), of(5)], dt, aims);
                    if aims {
                        turned(x, y, dt);
                    }
                }
                _ => {}
            }
        }
        true
    }
}

/// The switch of an input device.
fn switch(node: &Path) -> Option<PathBuf> {
    Some(Path::new("/sys/class/input").join(node.file_name()?).join("device/inhibited"))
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
            let whose = up.map_or_else(|| called.trim().trim_end_matches(" Touchpad").trim_end_matches(" Motion Sensors").to_owned(), |p| p.to_string_lossy().into_owned());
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
        let (mut pad, mut touch, mut off) = (None, None, None);
        for (_, path) in all.iter().filter(|n| n.0 == *sys) {
            let Ok(d) = Device::open(path) else { continue };
            let has = |k| d.supported_keys().is_some_and(|s| s.contains(k));
            if has(KeyCode::BTN_SOUTH) {
                pad = Some(d);
            } else if has(KeyCode::BTN_TOOL_FINGER) {
                touch = Some(d);
                off = switch(path);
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
                p.off = off;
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
            motion: None,
            looked: None,
            now: Now::default(),
            told: State::default(),
            off,
            raw: None,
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

    /// The touchpad is off: its touches from the pad's reports, or no more.
    fn look_past(&mut self) {
        let off = self.off.as_ref().and_then(|f| std::fs::read(f).ok()).is_some_and(|b| b.starts_with(b"1"));
        if off == self.raw.is_some() {
            return;
        }
        // Where the fingers were is not known now.
        self.now.slots = Default::default();
        self.now.click = None;
        self.raw = None;
        if !off {
            return log::info!("sony pad: its touchpad is on again");
        }
        let node = std::fs::read_dir(Path::new(&self.sys).join("hidraw")).ok().and_then(|mut d| d.next()?.ok()).map(|e| Path::new("/dev").join(e.file_name()));
        let Some(node) = node else { return };
        match File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(&node) {
            Ok(file) => {
                log::info!("sony pad: its touchpad is off, read from {}", node.display());
                self.raw = Some(Raw { file, ids: [None; 2], pressed: false });
            }
            // Tried again by and by.
            Err(e) => log::debug!("sony pad: {}: {e}", node.display()),
        }
    }

    fn read_raw(&mut self, each: &mut impl FnMut(&mut Now)) {
        let Some(raw) = &mut self.raw else { return };
        let product = self.pad.input_id().product();
        let mut buf = [0u8; 128];
        // It comes to an end: the node gives no more than it has.
        while let Ok(n) = raw.file.read(&mut buf) {
            if n == 0 {
                break;
            }
            if let Some(t) = raw_touch(product, &buf[..n])
                && self.now.raw(t, &mut raw.ids, &mut raw.pressed, self.size)
            {
                each(&mut self.now);
            }
        }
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
        if self.raw.is_some() {
            self.read_raw(&mut |now| each(now, &[]));
            return true;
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
pub fn spawn(tx: UnboundedSender<Ev>, held: Arc<AtomicBool>) -> Sender<Shake> {
    let (rtx, rrx) = channel();
    if let Err(e) = std::thread::Builder::new().name("sonypad".into()).spawn(move || run(tx, held, rrx)) {
        log::warn!("sony pad: {e}");
    }
    rtx
}

fn run(tx: UnboundedSender<Ev>, held: Arc<AtomicBool>, asked: Receiver<Shake>) {
    let mut pads: Vec<Pad> = Vec::new();
    let mut looked: Option<Instant> = None;
    // Which of them was used last: another one lying beside does not turn.
    let mut hand = String::new();
    loop {
        if looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            looked = Some(Instant::now());
            find(&mut pads);
            pads.iter_mut().for_each(Pad::look_past);
        }
        let native = || NATIVE.load(Ordering::SeqCst) && !held.load(Ordering::SeqCst);
        for p in &mut pads {
            p.take(!native() && !LENT.load(Ordering::SeqCst));
        }
        let mine = steampad::IN_HAND.load(Ordering::SeqCst) == steampad::SONY;
        while let Ok(r) = asked.try_recv() {
            // Its touchpad has nothing to click with.
            let Shake::Rumble(r) = r else { continue };
            for p in pads.iter_mut().filter(|_| mine || (r.strong, r.weak) == (0, 0)) {
                p.rumble(r);
            }
        }
        // The reports come all the time: not waited for when they are a game's.
        let lent = native();
        let wanted = gyro::WANTED.load(Ordering::SeqCst) && !lent;
        for p in &mut pads {
            if !wanted {
                p.motion = None;
            } else if p.motion.is_none() && p.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                p.looked = Some(Instant::now());
                p.motion = Motion::open(&p.sys);
                if p.motion.is_some() {
                    log::info!("sony pad: its gyroscope is in use");
                }
            }
        }
        let touches = |p: &Pad| match &p.raw {
            Some(r) => (!lent).then(|| r.file.as_raw_fd()),
            None => p.touch.as_ref().map(|t| t.as_raw_fd()),
        };
        let fds = pads.iter().flat_map(|p| [Some(p.pad.as_raw_fd()), touches(p), p.motion.as_ref().map(|m| m.dev.as_raw_fd())]).flatten();
        let mut fds: Vec<libc::pollfd> = fds.map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
        // In hand, it may be told to rumble: that waits no longer.
        let wait = if pads.is_empty() { 2000 } else if mine { 20 } else { 250 };
        // SAFETY: as many as there are; the devices outlive the call.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
        pads.retain_mut(|p| {
            let (size, mut told, sys) = (p.size, p.told, p.sys.clone());
            let here = p.read(|now, _| {
                let mut s = now.state(size);
                if native() {
                    s = State::of(s.buttons & GUIDE, [0.0; 4], [0; 2], [None; 2]);
                }
                for e in s.since(&told) {
                    let used = match e {
                        Ev::Input(e) => e.event_type() == EventType::KEY || crate::pad::tilted(e.code(), e.value()),
                        _ => true,
                    };
                    if used && hand != sys {
                        hand.clone_from(&sys);
                    }
                    steampad::IN_HAND.store(steampad::SONY, Ordering::SeqCst);
                    let _ = tx.send(e);
                }
                told = s;
            });
            p.told = told;
            let turned = |x, y, dt| {
                if hand == p.sys {
                    let _ = tx.send(Ev::Turn(x, y, dt));
                }
            };
            if p.motion.as_mut().is_some_and(|m| !m.read(turned)) {
                p.motion = None;
            }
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
    use evdev::InputEvent;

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
    fn touches_from_the_pads_own_reports() {
        // As a DualSense sent it, by wire: both fingers gone, and where they were.
        let hex = "01807d7e76000082080000001d5876360400fefffaff6d06b01f54005f66575f11ca7f1725ae26f01931090900000000007079575f290800efc492c881b10269";
        let mut r: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        assert_eq!(raw_touch(0x0ce6, &r), Some(([None, None], false)));
        r[33] = 0x4b;
        r[10] |= 2;
        let there = raw_touch(0x0ce6, &r).unwrap();
        assert_eq!(there, ([Some((0x4b, 1919, 593)), None], true));
        // By Bluetooth the same is one byte further; a DualShock's elsewhere.
        let mut b = vec![0x31u8, 0];
        b.extend(&r[1..]);
        assert_eq!(raw_touch(0x0df2, &b), Some(there));
        let mut d = vec![0u8; 64];
        (d[0], d[7], d[39]) = (1, 2, 0x80);
        d[35..39].copy_from_slice(&[5, 0x2c, 0x41, 0x1f]);
        assert_eq!(raw_touch(0x09cc, &d), Some(([Some((5, 0x12c, 0x1f4)), None], true)));
        assert_eq!(raw_touch(0x0ce6, &r[..10]), None);

        let (mut n, mut ids, mut was) = (Now::default(), [None; 2], false);
        assert!(n.raw(there, &mut ids, &mut was, SIZE));
        assert_eq!(n.state(SIZE).thumbs.map(|t| t.map(|t| t.press)), [Some(1.0), None]);
        assert!(!n.raw(there, &mut ids, &mut was, SIZE));
        // Lifted and put down at the left between two reports: the other one.
        assert!(n.raw(([Some((0x4c, 300, 500)), None], false), &mut ids, &mut was, SIZE));
        assert_eq!(n.state(SIZE).thumbs.map(|t| t.map(|t| t.press)), [None, Some(0.0)]);
        assert!(n.raw(([None, None], false), &mut ids, &mut was, SIZE));
        assert_eq!(n.state(SIZE).thumbs, [None, None]);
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
