//! Steam Controller of 2026: read from its hidraw node beside Steam, which
//! may have it too (the kernel shows it as a gamepad only while nobody has).
//! Its buttons and sticks come out as the events the built-in pad gives.
//! The reports are as SDL knows them (SDL_hidapi_steam_triton.c), checked on
//! a real one over USB: "view" and "menu" are the other way round there.

use crate::chord::Btn;
use crate::gyro;
use evdev::{AbsoluteAxisCode, EventType, InputEvent, KeyCode};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ev {
    /// As of an evdev pad, in the virtual pad's ranges.
    Input(InputEvent),
    Paddle(Btn, bool),
    /// A trackpad (0: the right one, 1: the left): where the thumb is on it,
    /// -1..1, down positive, and how hard it presses (1: till it clicks);
    /// None: nowhere.
    Touch(usize, Option<(f32, f32, f32)>),
    /// It was turned, while `gyro::AIM`: to the right and up, in degrees, and
    /// in how many seconds.
    Turn(f32, f32, f32),
}

/// Which of the pads beside the built-in one was used last: it rumbles.
pub static IN_HAND: AtomicU8 = AtomicU8::new(0);
pub const STEAM: u8 = 1;
pub const SONY: u8 = 2;

/// To rumble so (both 0: stop), and for how long.
#[derive(Debug, Clone, Copy)]
pub struct Rumble {
    pub strong: u16,
    pub weak: u16,
    pub long: Duration,
}

/// What a thumb on a trackpad feels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Feel {
    /// It moves; the wheel turned by a step.
    Move,
    Wheel,
    /// Another cell, line or way is under it.
    Step,
    /// It was pressed, let go of.
    Press,
    Release,
}

/// The controller's thread, for trying a click out.
static TELL: std::sync::Mutex<Option<Sender<Shake>>> = std::sync::Mutex::new(None);

/// Clicks so under both thumbs, now.
pub fn try_out(what: Feel, gain: i8) {
    if let Ok(t) = TELL.lock()
        && let Some(t) = t.as_ref()
    {
        for i in 0..2 {
            let _ = t.send(Shake::Try(i, what, gain));
        }
    }
}

/// What a pad is told to do.
#[derive(Debug, Clone, Copy)]
pub enum Shake {
    Rumble(Rumble),
    /// On this trackpad (as `Ev::Touch` counts them), so strong (dB).
    Feel(usize, Feel, i8),
    /// The same, whatever was felt before it.
    Try(usize, Feel, i8),
}

const VALVE: u32 = 0x28de;
const USB: u32 = 0x1302;
const BLE: u32 = 0x1303;
/// The puck, and another like it: a controller's reports come from one of
/// their interfaces.
const PUCKS: [u32; 2] = [0x1304, 0x1305];

const KEYS: [(u32, KeyCode); 12] = [
    (0, KeyCode::BTN_SOUTH),
    (1, KeyCode::BTN_EAST),
    (2, KeyCode::BTN_NORTH),
    (3, KeyCode::BTN_WEST),
    // "…": the shell's own panel.
    (4, KeyCode::KEY_PROG1),
    (5, KeyCode::BTN_THUMBR),
    (6, KeyCode::BTN_START),
    (9, KeyCode::BTN_TR),
    (14, KeyCode::BTN_SELECT),
    (15, KeyCode::BTN_THUMBL),
    (16, KeyCode::BTN_MODE),
    (19, KeyCode::BTN_TL),
];
const PADDLES: [(u32, Btn); 4] = [(17, Btn::Paddle1), (7, Btn::Paddle2), (18, Btn::Paddle3), (8, Btn::Paddle4)];
const AXES: [AbsoluteAxisCode; 8] = [
    AbsoluteAxisCode::ABS_X,
    AbsoluteAxisCode::ABS_Y,
    AbsoluteAxisCode::ABS_RX,
    AbsoluteAxisCode::ABS_RY,
    AbsoluteAxisCode::ABS_Z,
    AbsoluteAxisCode::ABS_RZ,
    AbsoluteAxisCode::ABS_HAT0X,
    AbsoluteAxisCode::ABS_HAT0Y,
];

/// The sticks at rest are never quite in the middle, and tremble: less than
/// this is nothing, or it would pull at the other pad's.
const REST: f32 = 0.06;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct State {
    pub buttons: u32,
    /// In the order of `AXES`.
    pub axes: [i32; 8],
    /// The thumbs on the trackpads: the right one, the left.
    pub thumbs: [Option<Thumb>; 2],
}

/// Where it is (-1..1, down positive), how hard it presses (1: it clicks).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thumb {
    pub at: (f32, f32),
    pub press: f32,
}

/// The setting of the sensors: 8 is the accelerometer, 16 the gyroscope.
const IMU: u8 = 0x30;

/// The trackpad clicks when pressed so hard (a real one: 8870 to 9040).
const CLICKS: f32 = 8900.0;

/// Of the trackpads, the right one first: touched, clicked, where x is.
const TRACKPADS: [(u32, u32, usize); 2] = [(21, 22, 24), (25, 26, 18)];

impl State {
    /// Of a report; None: it is about something else.
    fn read(r: &[u8]) -> Option<State> {
        // Over USB, over Bluetooth, and with another clock: alike so far.
        if !matches!(r.first()?, 0x42 | 0x45 | 0x47) || r.len() < 18 {
            return None;
        }
        let buttons = u32::from_le_bytes(r[2..6].try_into().ok()?);
        let v: [i32; 6] = std::array::from_fn(|i| i16::from_le_bytes([r[6 + i * 2], r[7 + i * 2]]) as i32);
        // Up is positive here, and negative for evdev.
        let part = |v: i32| v as f32 / 32767.0;
        let thumbs = TRACKPADS.map(|(touched, click, at)| {
            let v = |i: usize| Some(i16::from_le_bytes([*r.get(i)?, *r.get(i + 1)?]) as f32);
            if buttons >> touched & 1 == 0 {
                return None;
            }
            let press = v(at + 4)?.max(0.0) / CLICKS;
            let press = if buttons >> click & 1 == 1 { press.max(1.0) } else { press };
            Some(Thumb { at: (v(at)? / 32768.0, -v(at + 2)? / 32768.0), press })
        });
        let sticks = [part(v[2]), -part(v[3]), part(v[4]), -part(v[5])];
        Some(State::of(buttons, sticks, [v[0], v[1]].map(|t| t.max(0) * 255 / 32767), thumbs))
    }

    /// Sticks: -1..1, down positive; triggers: 0..255.
    pub fn of(buttons: u32, sticks: [f32; 4], trig: [i32; 2], thumbs: [Option<Thumb>; 2]) -> State {
        let stick = |x: f32, y: f32| {
            let mag = x.hypot(y);
            if mag <= REST {
                return [0, 0];
            }
            let k = (mag - REST) / (1.0 - REST) / mag;
            [x, y].map(|v| (v * k * 32767.0).round().clamp(-32768.0, 32767.0) as i32)
        };
        let ([lx, ly], [rx, ry]) = (stick(sticks[0], sticks[1]), stick(sticks[2], sticks[3]));
        let on = |b: u32| (buttons >> b & 1) as i32;
        State { buttons, thumbs, axes: [lx, ly, rx, ry, trig[0], trig[1], on(11) - on(12), on(10) - on(13)] }
    }

    /// What happened since.
    pub fn since(&self, was: &State) -> Vec<Ev> {
        let turned = |bit: u32| (self.buttons ^ was.buttons) >> bit & 1 == 1;
        let on = |bit: u32| self.buttons >> bit & 1 == 1;
        let keys = KEYS.iter().filter(|k| turned(k.0)).map(|k| Ev::Input(InputEvent::new(EventType::KEY.0, k.1.0, on(k.0) as i32)));
        let paddles = PADDLES.iter().filter(|p| turned(p.0)).map(|p| Ev::Paddle(p.1, on(p.0)));
        let axes = (0..8).filter(|i| self.axes[*i] != was.axes[*i]).map(|i| Ev::Input(InputEvent::new(EventType::ABSOLUTE.0, AXES[i].0, self.axes[i])));
        let thumbs = (0..2).filter(|i| self.thumbs[*i] != was.thumbs[*i]).map(|i| {
            Ev::Touch(i, self.thumbs[i].map(|t| (t.at.0, t.at.1, t.press)))
        });
        keys.chain(paddles).chain(axes).chain(thumbs).collect()
    }
}

/// What the sensors show: when (us, its own clock), g, degrees a second.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sense {
    stamp: Option<u32>,
    accel: [f32; 3],
    turn: [f32; 3],
}

impl Sense {
    fn read(r: &[u8]) -> Option<Sense> {
        if r.len() < 46 || !matches!(r[0], 0x42 | 0x45 | 0x47) {
            return None;
        }
        let v = |at: usize, unit: f32| gyro::as_pad(std::array::from_fn(|i| i16::from_le_bytes([r[at + i * 2], r[at + 1 + i * 2]]) as f32 * unit));
        let stamp = (r[0] == 0x42).then(|| u32::from_le_bytes([r[30], r[31], r[32], r[33]]));
        Some(Sense { stamp, accel: v(34, 1.0 / 16384.0), turn: v(40, 2000.0 / 32768.0) })
    }
}

/// The sensors, while a game has a use for them.
#[derive(Default)]
struct Turns {
    was: Option<Sense>,
    /// When something new came of them, when they were asked to work.
    at: Option<Instant>,
    asked: Option<Instant>,
    motion: gyro::Motion,
}

struct Pad {
    file: File,
    path: PathBuf,
    turns: Option<Turns>,
    /// None: nothing has come from it yet.
    last: Option<State>,
    kept: Option<Instant>,
}

impl Pad {
    /// Left alone it makes a keyboard and a mouse of itself again.
    fn keep(&mut self) {
        if self.last.is_none() || self.kept.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return;
        }
        // Its keys, once: Menu stays Esc without that (by Bluetooth), with
        // the mode below off and all.
        if self.kept.is_none() {
            self.unkey();
        }
        self.kept = Some(Instant::now());
        // The "lizard mode".
        self.set(9, 0);
    }

    /// Its buttons are no keys (clear digital mappings).
    fn unkey(&self) {
        self.tell(&[0x81, 0]);
    }

    /// Report 1: set settings (0x87), 3 bytes: which, to what.
    fn set(&self, what: u8, to: u16) {
        let [lo, hi] = to.to_le_bytes();
        self.tell(&[0x87, 3, what, lo, hi]);
    }

    fn tell(&self, what: &[u8]) {
        let mut b = [0u8; 64];
        b[0] = 1;
        b[1..=what.len()].copy_from_slice(what);
        const HIDIOCSFEATURE_64: libc::c_ulong = 0xC040_4806;
        // SAFETY: the kernel reads 64 bytes of a buffer that has as many.
        if unsafe { libc::ioctl(self.file.as_raw_fd(), HIDIOCSFEATURE_64, b.as_mut_ptr()) } < 0 {
            log::debug!("steam controller: {}", std::io::Error::last_os_error());
        }
    }

    /// The sensors are off by themselves, and Steam may turn them off again.
    fn sense(&mut self, wanted: bool) {
        if !wanted {
            if self.turns.take().is_some_and(|t| t.asked.is_some()) {
                self.set(IMU, 0);
            }
            return;
        }
        let t = self.turns.get_or_insert_default();
        let quiet = |t: Option<Instant>| t.is_none_or(|t| t.elapsed() > Duration::from_millis(500));
        if self.last.is_some() && quiet(t.at) && quiet(t.asked) {
            if t.asked.is_none() {
                log::info!("steam controller: its gyroscope is in use");
            }
            t.asked = Some(Instant::now());
            self.set(IMU, 0x18);
        }
    }

    /// A report's turn: to the right, up, in so long.
    fn turned(&mut self, r: &[u8], aims: bool) -> Option<(f32, f32, f32)> {
        let t = self.turns.as_mut()?;
        let now = Sense::read(r)?;
        let was = t.was.replace(now)?;
        if was == now {
            return None;
        }
        let at = t.at.replace(Instant::now())?;
        let dt = match (was.stamp, now.stamp) {
            (Some(a), Some(b)) => b.wrapping_sub(a) as f32 / 1e6,
            _ => at.elapsed().as_secs_f32(),
        };
        let (x, y) = t.motion.read(now.turn, now.accel, dt, aims);
        Some((x, y, dt))
    }

    fn rumble(&mut self, strong: u16, weak: u16) {
        let ([a, b], [c, d]) = (strong.to_le_bytes(), weak.to_le_bytes());
        let _ = self.file.write_all(&[0x80, 0, 0, 0, a, b, 0, c, d, 0]);
    }

    fn feel(&mut self, i: usize, what: Feel, gain: i8) {
        let _ = self.file.write_all(&click(i, what, gain));
    }
}

/// The report for it: the side (0: the left one), which of its own, dB.
fn click(i: usize, what: Feel, gain: i8) -> [u8; 4] {
    [0x82, (i == 0) as u8, if what == Feel::Press { 2 } else { 1 }, gain as u8]
}

/// Is it a key it presses as a keyboard?
fn typed(r: &[u8]) -> bool {
    r.first() == Some(&0x41) && r[1..].iter().any(|b| *b != 0)
}

/// Vendor, product and the USB interface of a hidraw node.
fn ids(uevent: &str) -> Option<(u32, u32, Option<u32>)> {
    let of = |k: &str| uevent.lines().find_map(|l| l.strip_prefix(k));
    let mut id = of("HID_ID=")?.split(':').skip(1).map(|h| u32::from_str_radix(h, 16));
    let face = of("HID_PHYS=").and_then(|p| p.rsplit_once("/input")?.1.parse().ok());
    Some((id.next()?.ok()?, id.next()?.ok()?, face))
}

/// Nodes that may be a controller's, and whether for sure.
fn nodes() -> Vec<(PathBuf, bool)> {
    // For tests: a pipe with reports instead.
    if let Some(p) = std::env::var_os("PAD_SHELL_STEAMPAD") {
        return vec![(p.into(), true)];
    }
    let all = std::fs::read_dir("/sys/class/hidraw").into_iter().flatten().flatten();
    all.filter_map(|e| {
        let (v, p, face) = ids(&std::fs::read_to_string(e.path().join("device/uevent")).ok()?)?;
        let sure = p == USB || p == BLE;
        let puck = PUCKS.contains(&p) && face.is_some_and(|f| (2..=5).contains(&f));
        (v == VALVE && (sure || puck)).then(|| (PathBuf::from("/dev").join(e.file_name()), sure))
    })
    .collect()
}

/// Is one plugged in, or connected by Bluetooth?
pub fn here() -> bool {
    nodes().iter().any(|n| n.1)
}

pub fn spawn(tx: UnboundedSender<Ev>) -> Sender<Shake> {
    let (rtx, rrx) = channel();
    if let Ok(mut t) = TELL.lock() {
        *t = Some(rtx.clone());
    }
    if let Err(e) = std::thread::Builder::new().name("steampad".into()).spawn(move || run(tx, rrx)) {
        log::warn!("steam controller: {e}");
    }
    rtx
}

fn run(tx: UnboundedSender<Ev>, asked: Receiver<Shake>) {
    let mut pads: Vec<Pad> = Vec::new();
    let mut looked: Option<Instant> = None;
    let mut shake: Option<(Rumble, Instant)> = None;
    let mut sent = Instant::now();
    let mut felt = Instant::now();
    loop {
        if looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            looked = Some(Instant::now());
            for (path, _) in nodes() {
                if pads.iter().any(|p| p.path == path) {
                    continue;
                }
                match File::options().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(&path) {
                    Ok(file) => pads.push(Pad { file, path, last: None, kept: None, turns: None }),
                    Err(e) => log::debug!("{}: {e}", path.display()),
                }
            }
        }
        while let Ok(r) = asked.try_recv() {
            let r = match r {
                Shake::Rumble(r) => r,
                Shake::Try(i, what, gain) => {
                    pads.iter_mut().filter(|p| p.last.is_some()).for_each(|p| p.feel(i, what, gain));
                    continue;
                }
                Shake::Feel(i, what, gain) => {
                    // By Bluetooth some 45 reports a second get through, the
                    // rest would come later and later.
                    let apart = match what { Feel::Press => 12, _ if shake.is_some() => 60, _ => 30 };
                    if IN_HAND.load(Ordering::SeqCst) == STEAM && felt.elapsed() >= Duration::from_millis(apart) {
                        felt = Instant::now();
                        pads.iter_mut().filter(|p| p.last.is_some()).for_each(|p| p.feel(i, what, gain));
                    }
                    continue;
                }
            };
            // The new one now, and not when the old one is due again.
            if IN_HAND.load(Ordering::SeqCst) != STEAM && (r.strong, r.weak) != (0, 0) {
                continue;
            }
            sent = Instant::now() - Duration::from_secs(1);
            let until = Instant::now() + r.long;
            shake = Some((r, until));
        }
        // It stops by itself in some 50 ms: told again till it is over.
        if let Some((r, until)) = &shake
            && sent.elapsed() >= Duration::from_millis(40)
        {
            sent = Instant::now();
            let over = Instant::now() >= *until || (r.strong, r.weak) == (0, 0);
            for p in pads.iter_mut().filter(|p| p.last.is_some()) {
                p.rumble(if over { 0 } else { r.strong }, if over { 0 } else { r.weak });
            }
            if over {
                shake = None;
            }
        }
        let wait = if shake.is_some() { 20 } else if pads.is_empty() { 2000 } else { 250 };
        let mut fds: Vec<libc::pollfd> = pads.iter().map(|p| libc::pollfd { fd: p.file.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        // SAFETY: as many as there are; the files outlive the call.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
        let mut gone = Vec::new();
        for (i, p) in pads.iter_mut().enumerate().filter(|(i, _)| fds[*i].revents != 0) {
            let mut b = [0u8; 128];
            loop {
                match p.file.read(&mut b) {
                    Ok(0) => gone.push(i),
                    Ok(n) => {
                        let aims = gyro::AIM.load(Ordering::SeqCst) && !gyro::OWN.load(Ordering::SeqCst) && IN_HAND.load(Ordering::SeqCst) == STEAM;
                        if let Some((x, y, dt)) = p.turned(&b[..n], aims).filter(|_| aims) {
                            let _ = tx.send(Ev::Turn(x, y, dt));
                        }
                        if typed(&b[..n]) {
                            log::info!("steam controller: a key of its own, cleared");
                            p.unkey();
                        }
                        let Some(now) = State::read(&b[..n]) else { continue };
                        if p.last.is_none() {
                            log::info!("steam controller: {}", p.path.display());
                        }
                        for e in now.since(&p.last.unwrap_or_default()) {
                            IN_HAND.store(STEAM, Ordering::SeqCst);
                            if tx.send(e).is_err() {
                                return;
                            }
                        }
                        p.last = Some(now);
                        continue;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => gone.push(i),
                }
                break;
            }
            p.keep();
            p.sense(gyro::WANTED.load(Ordering::SeqCst));
        }
        for i in gone.into_iter().rev() {
            let p = pads.remove(i);
            if let Some(last) = p.last {
                log::info!("steam controller gone: {}", p.path.display());
                // What it held it holds no more.
                for e in State::default().since(&last) {
                    let _ = tx.send(e);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At rest, as it came from a real one.
    const REST_REPORT: [u8; 54] = [
        0x42, 0x58, 0, 0, 0, 0x10, 0, 0, 0, 0, 0xf5, 0xfd, 0xa9, 0xff, 0x9d, 0x01, 0x73, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x2d, 0x72, 0x11, 0, 0xd3, 0xfe, 0x53, 0x0d, 0x18, 0x40, 0x74, 0,
        0x45, 0, 0x19, 0xff, 0xd1, 0x77, 0x53, 0x19, 0xa1, 0xfc, 0xf1, 0xda,
    ];

    #[test]
    fn keys_of_its_own() {
        // Menu as Esc, let go, and a report of the pad's.
        assert!(typed(&[0x41, 0, 0, 0x29, 0, 0, 0, 0, 0]));
        assert!(!typed(&[0x41, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!typed(&REST_REPORT) && !typed(&[]));
    }

    #[test]
    fn its_sensors() {
        // Lying on a table, from a real one: its weight is all upwards.
        let s = Sense::read(&REST_REPORT).unwrap();
        assert_eq!(s.stamp, Some(0x0011_722d));
        assert!((s.accel[1] - 1.0).abs() < 0.03 && s.accel[2].abs() < 0.3, "{s:?}");
        assert!(s.turn.iter().all(|w| w.abs() < 20.0), "{s:?}");
        // By Bluetooth its clock is not the same.
        let mut r = REST_REPORT;
        r[0] = 0x45;
        assert_eq!(Sense::read(&r).unwrap().stamp, None);
        assert!(Sense::read(&r[..40]).is_none());
    }

    #[test]
    fn a_click_under_the_thumb() {
        assert_eq!(click(1, Feel::Step, -12), [0x82, 0, 1, 0xf4]);
        assert_eq!(click(0, Feel::Press, 3), [0x82, 1, 2, 3]);
    }

    fn key(k: KeyCode, v: i32) -> Ev {
        Ev::Input(InputEvent::new(EventType::KEY.0, k.0, v))
    }

    fn axis(a: AbsoluteAxisCode, v: i32) -> Ev {
        Ev::Input(InputEvent::new(EventType::ABSOLUTE.0, a.0, v))
    }

    #[test]
    fn reports_become_events() {
        let rest = State::read(&REST_REPORT).unwrap();
        assert!(rest.since(&State::default()).is_empty(), "{rest:?}");
        let with = |bits: u32, at: usize, v: i16| {
            let mut r = REST_REPORT;
            r[2..6].copy_from_slice(&(bits | 0x1000_0000).to_le_bytes());
            if at > 0 {
                r[at..at + 2].copy_from_slice(&v.to_le_bytes());
            }
            State::read(&r).unwrap()
        };
        assert_eq!(with(1 << 14, 0, 0).since(&rest), [key(KeyCode::BTN_SELECT, 1)]);
        assert_eq!(rest.since(&with(1 << 6, 0, 0)), [key(KeyCode::BTN_START, 0)]);
        assert_eq!(with(1 << 18, 0, 0).since(&rest), [Ev::Paddle(Btn::Paddle3, true)]);
        assert_eq!(with(1 << 13 | 1 << 12, 0, 0).since(&rest), [axis(AbsoluteAxisCode::ABS_HAT0X, -1), axis(AbsoluteAxisCode::ABS_HAT0Y, -1)]);
        assert_eq!(with(0, 8, 32767).since(&rest), [axis(AbsoluteAxisCode::ABS_RZ, 255)]);
        // Pushed up.
        assert!(with(0, 12, 32767).axes[1] < -32700);
        // A thumb on the left trackpad, up from the middle, then pressed.
        let on = with(1 << 25, 20, 16384);
        assert_eq!(on.since(&rest), [Ev::Touch(1, Some((0.0, -0.5, 0.0)))]);
        assert_eq!(with(1 << 25 | 1 << 26, 20, 16384).since(&on), [Ev::Touch(1, Some((0.0, -0.5, 1.0)))]);
        assert_eq!(rest.since(&on), [Ev::Touch(1, None)]);
        assert_eq!(with(1 << 25, 22, 4450).since(&rest), [Ev::Touch(1, Some((0.0, 0.0, 0.5)))]);
        // The battery: nothing.
        assert_eq!(State::read(&[0x43; 15]), None);
        assert_eq!(State::read(&[0x42; 10]), None);
    }

    #[test]
    fn whose_node_it_is() {
        let e = "DRIVER=hid-steam\nHID_ID=0003:000028DE:00001304\nHID_NAME=x\nHID_PHYS=usb-0000:66:00.3-1/input3\n";
        assert_eq!(ids(e), Some((0x28de, 0x1304, Some(3))));
        assert_eq!(ids("HID_ID=0005:000028DE:00001303\nHID_PHYS=aa:bb"), Some((0x28de, 0x1303, None)));
        assert_eq!(ids("DRIVER=x"), None);
    }
}
