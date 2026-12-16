//! Virtual fingers: a stick moves a circle over the screen, the bumper on
//! its side touches there. Touches go out through a virtual touch screen,
//! so programs see real touches (taps, drags, their own gestures).
//!
//! Movement follows the stick's tilt (a joystick, not a trackpad): the
//! further out, the faster, slow and precise near the middle.

use crate::config::Config;
use crate::cursor::{self, FINGERS};
use anyhow::Result;
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, PropType,
    UinputAbsSetup,
};
use smithay_client_toolkit::reexports::calloop::channel;
use std::time::SystemTime;

/// The touch screen's coordinate range; Hyprland maps it onto the monitor.
const RANGE: i32 = 32767;
/// Stick tilt (of 1) that does nothing: worn sticks rest a little off.
const DEADZONE: f32 = 0.12;

/// Which monitor, and how the fingers behave there.
#[derive(Debug, Clone)]
pub struct Setup {
    pub output: String,
    /// The monitor's logical size.
    pub screen: (f32, f32),
    /// The shell's zoom there (the circle grows with it).
    pub ui: f32,
}

/// Finger `i`: 0 = right stick and right bumper, 1 = left stick and left bumper.
#[derive(Default, Clone, Copy)]
struct F {
    on: bool,
    x: f32,
    y: f32,
    /// The stick, -1..1, down positive.
    sx: f32,
    sy: f32,
    down: bool,
    id: i32,
}

pub struct Fingers {
    setup: Option<Setup>,
    f: [F; FINGERS],
    speed: f32,
    curve: f32,
    touch: VirtualDevice,
    cursor: channel::Sender<cursor::Cmd>,
    next_id: i32,
    /// The circles' size now.
    size: u32,
    /// config.toml as last read, to follow changes made in lenta.
    seen: Option<SystemTime>,
}

fn make_touch() -> Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for k in [KeyCode::BTN_TOUCH, KeyCode::BTN_TOOL_FINGER, KeyCode::BTN_TOOL_DOUBLETAP] {
        keys.insert(k);
    }
    let mut props = AttributeSet::<PropType>::new();
    props.insert(PropType::DIRECT);
    let pos = AbsInfo::new(0, 0, RANGE, 0, 0, 0);
    let mut b = VirtualDevice::builder()?
        .name("pad-shell finger")
        .input_id(InputId::new(BusType::BUS_VIRTUAL, 0x1209, 0x5046, 1))
        .with_keys(&keys)?
        .with_properties(&props)?;
    for (code, info) in [
        (AbsoluteAxisCode::ABS_X, pos),
        (AbsoluteAxisCode::ABS_Y, pos),
        (AbsoluteAxisCode::ABS_MT_SLOT, AbsInfo::new(0, 0, FINGERS as i32 - 1, 0, 0, 0)),
        (AbsoluteAxisCode::ABS_MT_TRACKING_ID, AbsInfo::new(0, 0, 65535, 0, 0, 0)),
        (AbsoluteAxisCode::ABS_MT_POSITION_X, pos),
        (AbsoluteAxisCode::ABS_MT_POSITION_Y, pos),
    ] {
        b = b.with_absolute_axis(&UinputAbsSetup::new(code, info))?;
    }
    Ok(b.build()?)
}

fn abs(code: AbsoluteAxisCode, v: i32) -> InputEvent {
    InputEvent::new(EventType::ABSOLUTE.0, code.0, v)
}

fn key(code: KeyCode, v: i32) -> InputEvent {
    InputEvent::new(EventType::KEY.0, code.0, v)
}

impl Fingers {
    pub fn new(cursor: channel::Sender<cursor::Cmd>) -> Result<Fingers> {
        Ok(Fingers {
            setup: None,
            f: [F::default(); FINGERS],
            speed: 1200.0,
            curve: 2.0,
            touch: make_touch()?,
            cursor,
            next_id: 1,
            size: 0,
            seen: None,
        })
    }

    pub fn active(&self) -> bool {
        self.setup.is_some()
    }

    /// Turn the fingers on (on this monitor) or off.
    pub fn set(&mut self, setup: Option<Setup>) {
        self.lift_all();
        match setup {
            None => {
                self.setup = None;
                self.f = [F::default(); FINGERS];
                let _ = self.cursor.send(cursor::Cmd::Hide);
            }
            Some(s) => {
                let (w, h) = s.screen;
                // Start in the middle: right finger a bit right, left a bit left.
                self.f[0] = F { x: w * 0.55, y: h * 0.5, ..F::default() };
                self.f[1] = F { x: w * 0.45, y: h * 0.5, ..F::default() };
                self.setup = Some(s);
                self.seen = None;
                self.reload();
            }
        }
    }

    /// Settings from config.toml (again, when it changed).
    pub fn reload(&mut self) {
        let Some(s) = self.setup.clone() else { return };
        let path = crate::config::path();
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if self.seen.is_some() && mtime == self.seen {
            return;
        }
        let first = self.seen.is_none();
        self.seen = mtime.or(Some(SystemTime::UNIX_EPOCH));
        let cfg = Config::load();
        self.speed = cfg.finger_speed.clamp(100.0, 10000.0);
        self.curve = cfg.finger_curve.clamp(0.5, 4.0);
        let (right, left) = match cfg.finger_stick.as_str() {
            "left" => (false, true),
            "both" => (true, true),
            _ => (true, false),
        };
        let size = (40.0 * s.ui * cfg.finger_size.clamp(0.3, 4.0)).round() as u32;
        if first || self.size != size {
            let _ = self.cursor.send(cursor::Cmd::Show { output: s.output.clone(), size });
            self.size = size;
        }
        self.lift_all();
        self.f[0].on = right;
        self.f[1].on = left;
        for i in 0..FINGERS {
            self.show(i);
        }
    }

    /// Make the circles again, so they are on top of a screen that
    /// appeared after them.
    pub fn raise(&mut self) {
        let Some(s) = &self.setup else { return };
        let _ = self.cursor.send(cursor::Cmd::Show { output: s.output.clone(), size: self.size });
        for i in 0..FINGERS {
            self.show(i);
        }
    }

    /// Put finger `i` here (logical px; for tests).
    pub fn place(&mut self, i: usize, x: f32, y: f32) {
        self.f[i].x = x;
        self.f[i].y = y;
        if self.f[i].down {
            let (px, py) = self.pos(i);
            let _ = self.touch.emit(&[
                abs(AbsoluteAxisCode::ABS_MT_SLOT, i as i32),
                abs(AbsoluteAxisCode::ABS_MT_POSITION_X, px),
                abs(AbsoluteAxisCode::ABS_MT_POSITION_Y, py),
                abs(AbsoluteAxisCode::ABS_X, px),
                abs(AbsoluteAxisCode::ABS_Y, py),
            ]);
        }
        self.show(i);
    }

    /// Does finger `i` read this axis? (x or y of its stick)
    pub fn axis(&mut self, code: AbsoluteAxisCode, v: i32) -> bool {
        let (i, is_x) = match code {
            AbsoluteAxisCode::ABS_RX => (0, true),
            AbsoluteAxisCode::ABS_RY => (0, false),
            AbsoluteAxisCode::ABS_X => (1, true),
            AbsoluteAxisCode::ABS_Y => (1, false),
            _ => return false,
        };
        if !self.active() || !self.f[i].on {
            return false;
        }
        let f = (v as f32 / 32767.0).clamp(-1.0, 1.0);
        if is_x { self.f[i].sx = f } else { self.f[i].sy = f }
        true
    }

    /// Does a finger touch with this button? Touches or lifts if so.
    pub fn button(&mut self, code: KeyCode, down: bool) -> bool {
        let i = match code {
            KeyCode::BTN_TR => 0,
            KeyCode::BTN_TL => 1,
            _ => return false,
        };
        if !self.active() || !self.f[i].on {
            return false;
        }
        if down != self.f[i].down {
            if down { self.touch_down(i) } else { self.lift(i) }
        }
        true
    }

    /// Fingers that move: the stick is off the middle.
    pub fn moving(&self) -> bool {
        self.active() && self.f.iter().any(|f| f.on && f.sx.hypot(f.sy) > DEADZONE)
    }

    /// Move by the sticks over `dt` seconds.
    pub fn tick(&mut self, dt: f32) {
        let Some((w, h)) = self.setup.as_ref().map(|s| s.screen) else { return };
        for i in 0..FINGERS {
            let f = self.f[i];
            if !f.on {
                continue;
            }
            let mag = f.sx.hypot(f.sy);
            if mag <= DEADZONE {
                continue;
            }
            let t = ((mag - DEADZONE) / (1.0 - DEADZONE)).clamp(0.0, 1.0);
            let v = self.speed * t.powf(self.curve);
            let (dx, dy) = (f.sx / mag * v * dt, f.sy / mag * v * dt);
            let (nx, ny) = ((f.x + dx).clamp(0.0, w - 1.0), (f.y + dy).clamp(0.0, h - 1.0));
            if (nx, ny) != (f.x, f.y) {
                self.f[i].x = nx;
                self.f[i].y = ny;
                if f.down {
                    let (px, py) = self.pos(i);
                    let _ = self.touch.emit(&[
                        abs(AbsoluteAxisCode::ABS_MT_SLOT, i as i32),
                        abs(AbsoluteAxisCode::ABS_MT_POSITION_X, px),
                        abs(AbsoluteAxisCode::ABS_MT_POSITION_Y, py),
                        abs(AbsoluteAxisCode::ABS_X, px),
                        abs(AbsoluteAxisCode::ABS_Y, py),
                    ]);
                }
                self.show(i);
            }
        }
    }

    /// Lift every finger (the shell took the pad, or they go off).
    pub fn lift_all(&mut self) {
        for i in 0..FINGERS {
            if self.f[i].down {
                self.lift(i);
            }
        }
    }

    fn pos(&self, i: usize) -> (i32, i32) {
        let (w, h) = self.setup.as_ref().map(|s| s.screen).unwrap_or((1.0, 1.0));
        let f = &self.f[i];
        ((f.x / w * RANGE as f32).round() as i32, (f.y / h * RANGE as f32).round() as i32)
    }

    fn touching(&self) -> usize {
        self.f.iter().filter(|f| f.down).count()
    }

    fn tools(&self, n: usize) -> [InputEvent; 3] {
        [
            key(KeyCode::BTN_TOUCH, (n > 0) as i32),
            key(KeyCode::BTN_TOOL_FINGER, (n == 1) as i32),
            key(KeyCode::BTN_TOOL_DOUBLETAP, (n == 2) as i32),
        ]
    }

    fn touch_down(&mut self, i: usize) {
        let (px, py) = self.pos(i);
        let id = self.next_id;
        self.next_id = self.next_id % 65535 + 1;
        self.f[i].down = true;
        self.f[i].id = id;
        let mut ev = vec![
            abs(AbsoluteAxisCode::ABS_MT_SLOT, i as i32),
            abs(AbsoluteAxisCode::ABS_MT_TRACKING_ID, id),
            abs(AbsoluteAxisCode::ABS_MT_POSITION_X, px),
            abs(AbsoluteAxisCode::ABS_MT_POSITION_Y, py),
            abs(AbsoluteAxisCode::ABS_X, px),
            abs(AbsoluteAxisCode::ABS_Y, py),
        ];
        ev.extend(self.tools(self.touching()));
        let _ = self.touch.emit(&ev);
        self.show(i);
    }

    fn lift(&mut self, i: usize) {
        self.f[i].down = false;
        let mut ev = vec![
            abs(AbsoluteAxisCode::ABS_MT_SLOT, i as i32),
            abs(AbsoluteAxisCode::ABS_MT_TRACKING_ID, -1),
        ];
        ev.extend(self.tools(self.touching()));
        let _ = self.touch.emit(&ev);
        self.show(i);
    }

    fn show(&self, i: usize) {
        let f = &self.f[i];
        let at = (self.active() && f.on).then_some((f.x, f.y));
        let _ = self.cursor.send(cursor::Cmd::Move { i, at, down: f.down });
    }
}
