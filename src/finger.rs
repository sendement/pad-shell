//! What the sticks do while stick modes are on (Xbox + R3), each its own:
//!
//! - finger: a circle over the screen, the bumper on its side touches
//!   there, through a virtual touch screen, so programs see real touches
//!   (taps, drags, their own gestures);
//! - mouse: the pointer, the bumper clicks (held: drags), the stick's
//!   press is the right button;
//! - scroll: a mouse wheel both ways;
//! - none: left to games.
//!
//! Movement follows the stick's tilt (a joystick, not a trackpad): the
//! further out, the faster, slow and precise near the middle.

use crate::config::Config;
use crate::cursor::{self, FINGERS};
use anyhow::Result;
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, PropType,
    RelativeAxisCode, UinputAbsSetup,
};
use crate::radial;
use smithay_client_toolkit::reexports::calloop::channel;
use std::time::Instant;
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
    /// And that of the panel, the apps menu and the windows.
    pub menu: f32,
}

impl Setup {
    /// Speeds are set for a screen 1920 wide; on others it takes as long to
    /// cross one, whatever its scale.
    fn pace(&self) -> f32 {
        (self.screen.0.max(self.screen.1) / 1920.0).clamp(0.4, 4.0)
    }
}

/// What a stick does.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    #[default]
    None,
    Finger,
    Mouse,
    Scroll,
}

impl Mode {
    pub fn parse(s: &str) -> Mode {
        match s {
            "finger" => Mode::Finger,
            "mouse" => Mode::Mouse,
            "scroll" => Mode::Scroll,
            _ => Mode::None,
        }
    }

    /// In words, for the PC layout's note.
    pub fn desk_words(self) -> &'static str {
        match self {
            Mode::None => "ничего",
            Mode::Finger => "палец",
            Mode::Mouse => "курсор",
            Mode::Scroll => "прокрутка",
        }
    }

    /// In words, for notes.
    pub fn words(self) -> &'static str {
        match self {
            Mode::None => "игре",
            Mode::Finger => "палец",
            Mode::Mouse => "мышь",
            Mode::Scroll => "прокрутка",
        }
    }
}

/// What a finger's lower trigger does.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Left to games.
    None,
    #[default]
    Lens,
    Menu,
}

/// An open radial menu: the item pointed at, and when the stick last
/// pointed somewhere (let go of both at once, it still counts).
#[derive(Clone, Copy)]
struct Menu {
    sel: Option<usize>,
    out_at: Option<Instant>,
}

/// A menu item chosen with finger `i` at (x, y) on the monitor.
#[derive(Debug, Clone)]
pub struct Chosen {
    pub action: String,
    pub output: String,
    pub at: (f32, f32),
}

/// Stick `i`: 0 = right stick and right bumper, 1 = left stick and left bumper.
#[derive(Default, Clone, Copy)]
struct F {
    mode: Mode,
    x: f32,
    y: f32,
    /// The stick, -1..1, down positive.
    sx: f32,
    sy: f32,
    down: bool,
    id: i32,
    /// Finger: the lower trigger is held (magnifier or menu open).
    trig: bool,
    menu: Option<Menu>,
    /// Mouse: buttons held (bumper: left, stick press: right).
    left: bool,
    right: bool,
    /// Parts of a pixel or a wheel step not sent yet.
    rest: (f32, f32),
    wheel: (f32, f32),
}

pub struct Fingers {
    setup: Option<Setup>,
    f: [F; FINGERS],
    speed: f32,
    curve: f32,
    mouse_speed: f32,
    scroll_speed: f32,
    touch: VirtualDevice,
    mouse: VirtualDevice,
    cursor: channel::Sender<cursor::Cmd>,
    next_id: i32,
    /// The circles' size and look now.
    size: u32,
    look: cursor::Look,
    lens: Option<cursor::Lens>,
    trigger: Trigger,
    items: Vec<String>,
    radial: Option<channel::Sender<radial::Cmd>>,
    chosen: Option<Chosen>,
    /// PC layout: right stick the mouse, left the wheel, buttons not ours.
    desk: bool,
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

fn make_mouse() -> Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for k in [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE, KeyCode::BTN_SIDE, KeyCode::BTN_EXTRA] {
        keys.insert(k);
    }
    let mut rel = AttributeSet::<RelativeAxisCode>::new();
    for r in [
        RelativeAxisCode::REL_X,
        RelativeAxisCode::REL_Y,
        RelativeAxisCode::REL_WHEEL,
        RelativeAxisCode::REL_HWHEEL,
        RelativeAxisCode::REL_WHEEL_HI_RES,
        RelativeAxisCode::REL_HWHEEL_HI_RES,
    ] {
        rel.insert(r);
    }
    Ok(VirtualDevice::builder()?
        .name("pad-shell mouse")
        .input_id(InputId::new(BusType::BUS_VIRTUAL, 0x1209, 0x5047, 1))
        .with_keys(&keys)?
        .with_relative_axes(&rel)?
        .build()?)
}

fn rel(code: RelativeAxisCode, v: i32) -> InputEvent {
    InputEvent::new(EventType::RELATIVE.0, code.0, v)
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
            mouse_speed: 1500.0,
            scroll_speed: 15.0,
            touch: make_touch()?,
            mouse: make_mouse()?,
            cursor,
            next_id: 1,
            size: 0,
            look: cursor::Look::default(),
            lens: None,
            trigger: Trigger::Lens,
            items: Vec::new(),
            radial: None,
            chosen: None,
            desk: false,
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
        self.speed = cfg.finger_speed.clamp(100.0, 10000.0) * s.pace();
        self.curve = cfg.finger_curve.clamp(0.5, 4.0);
        self.mouse_speed = cfg.mouse_speed.clamp(100.0, 10000.0) * s.pace();
        self.scroll_speed = cfg.scroll_speed.clamp(1.0, 200.0);
        let (right, left) = cfg.stick_modes();
        let (right, left) = (Mode::parse(&right), Mode::parse(&left));
        let size = (40.0 * s.ui * cfg.finger_size.clamp(0.3, 4.0)).round() as u32;
        let look = cursor::Look {
            style: cfg.finger_style.clone(),
            color: cfg.finger_color.clone(),
            outline: cfg.finger_outline,
            shadow: cfg.finger_shadow,
            glow: cfg.finger_glow,
            opacity: cfg.finger_opacity.clamp(0.1, 1.0),
        };
        self.trigger = match cfg.finger_trigger.as_deref() {
            Some("menu") => Trigger::Menu,
            Some("none") => Trigger::None,
            Some(_) => Trigger::Lens,
            None if cfg.lens => Trigger::Lens,
            None => Trigger::None,
        };
        self.items = cfg
            .radial_items
            .clone()
            .unwrap_or_else(|| radial::DEFAULT.iter().map(|s| s.to_string()).collect());
        let lens = (self.trigger == Trigger::Lens).then(|| cursor::Lens {
            size: cfg.lens_size.clamp(80.0, 900.0).round() as u32,
            zoom: cfg.lens_zoom.clamp(1.1, 8.0),
        });
        if first || self.size != size || self.look != look || self.lens.map(|l| (l.size, l.zoom)) != lens.map(|l| (l.size, l.zoom)) {
            let shown = lens.unwrap_or(cursor::Lens { size: size * 4, zoom: 2.0 });
            let _ = self.cursor.send(cursor::Cmd::Show { output: s.output.clone(), size, look: look.clone(), lens: shown });
            self.size = size;
            self.look = look;
        }
        self.lens = lens;
        self.lift_all();
        if self.desk {
            // A finger keeps its lower trigger (magnifier, menu); other
            // sticks leave theirs as clicks (see pad.rs).
            self.f[0].mode = Mode::parse(&cfg.desk_right);
            self.f[1].mode = Mode::parse(&cfg.desk_left);
        } else {
            self.f[0].mode = right;
            self.f[1].mode = left;
        }
        for i in 0..FINGERS {
            self.show(i);
        }
    }

    /// Make the circles again, so they are on top of a screen that
    /// appeared after them.
    pub fn raise(&mut self) {
        let Some(s) = &self.setup else { return };
        let lens = self.lens.unwrap_or(cursor::Lens { size: self.size * 4, zoom: 2.0 });
        let _ = self.cursor.send(cursor::Cmd::Show { output: s.output.clone(), size: self.size, look: self.look.clone(), lens });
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
        // A finger's lower trigger: its magnifier (virtual range 0..255,
        // with some give).
        if let Some(i) = match code {
            AbsoluteAxisCode::ABS_RZ => Some(0),
            AbsoluteAxisCode::ABS_Z => Some(1),
            _ => None,
        } {
            if !self.active() || self.f[i].mode != Mode::Finger || self.trigger == Trigger::None {
                return false;
            }
            let on = if self.f[i].trig { v > 64 } else { v > 160 };
            if on != self.f[i].trig {
                self.f[i].trig = on;
                match self.trigger {
                    Trigger::Lens => {
                        let _ = self.cursor.send(cursor::Cmd::Lens { i, on });
                    }
                    Trigger::Menu if on => self.open_menu(i),
                    Trigger::Menu => self.close_menu(i, true),
                    Trigger::None => {}
                }
            }
            return true;
        }
        let (i, is_x) = match code {
            AbsoluteAxisCode::ABS_RX => (0, true),
            AbsoluteAxisCode::ABS_RY => (0, false),
            AbsoluteAxisCode::ABS_X => (1, true),
            AbsoluteAxisCode::ABS_Y => (1, false),
            _ => return false,
        };
        if !self.active() || self.f[i].mode == Mode::None {
            return false;
        }
        let f = (v as f32 / 32767.0).clamp(-1.0, 1.0);
        if is_x { self.f[i].sx = f } else { self.f[i].sy = f }
        // A menu open: the stick points at its items, the finger stays.
        if let Some(mut m) = self.f[i].menu {
            let (x, y) = (self.f[i].sx, self.f[i].sy);
            let mag = x.hypot(y);
            let shown = if mag > 0.5 {
                let n = self.items.len().max(1);
                m.sel = Some(radial::item_at(x, y, n));
                m.out_at = Some(Instant::now());
                m.sel
            } else if mag < 0.3 {
                None
            } else {
                m.sel
            };
            self.f[i].menu = Some(m);
            if let Some(r) = &self.radial {
                let _ = r.send(radial::Cmd::Select(shown));
            }
        }
        true
    }

    fn open_menu(&mut self, i: usize) {
        let Some(s) = self.setup.clone() else { return };
        if self.items.is_empty() {
            return;
        }
        if self.radial.is_none() {
            match radial::spawn() {
                Ok(r) => self.radial = Some(r),
                Err(e) => {
                    log::warn!("radial menu: {e:#}");
                    return;
                }
            }
        }
        // Another finger's menu goes: there is one.
        for j in 0..FINGERS {
            if j != i && self.f[j].menu.is_some() {
                self.f[j].menu = None;
            }
        }
        self.f[i].menu = Some(Menu { sel: None, out_at: None });
        let at = (self.f[i].x, self.f[i].y);
        if let Some(r) = &self.radial {
            let _ = r.send(radial::Cmd::Open { output: s.output.clone(), at, items: self.items.clone(), ui: s.ui });
        }
    }

    /// Close finger `i`'s menu; `choose`: do what it points at (or did
    /// a moment ago).
    fn close_menu(&mut self, i: usize, choose: bool) {
        let Some(m) = self.f[i].menu.take() else { return };
        if let Some(r) = &self.radial {
            let _ = r.send(radial::Cmd::Close);
        }
        let f = self.f[i];
        let pointing = f.sx.hypot(f.sy) > 0.3 || m.out_at.is_some_and(|t| t.elapsed().as_millis() < 200);
        if choose
            && pointing
            && let (Some(sel), Some(s)) = (m.sel, &self.setup)
            && let Some(action) = self.items.get(sel)
        {
            crate::sfx::play(crate::sfx::Sound::Activate);
            self.chosen = Some(Chosen { action: action.clone(), output: s.output.clone(), at: (f.x, f.y) });
        }
    }

    /// What a menu just chose, once.
    pub fn take_chosen(&mut self) -> Option<Chosen> {
        self.chosen.take()
    }

    /// PC layout on or off (takes effect with the next `set`).
    pub fn set_desk(&mut self, on: bool) {
        self.desk = on;
        self.seen = None;
    }

    /// Is this button a stick mode's (a finger's touch, a mouse button)?
    /// Does it if so.
    pub fn button(&mut self, code: KeyCode, down: bool) -> bool {
        let (i, bumper) = match code {
            KeyCode::BTN_TR => (0, true),
            KeyCode::BTN_TL => (1, true),
            KeyCode::BTN_THUMBR => (0, false),
            KeyCode::BTN_THUMBL => (1, false),
            _ => return false,
        };
        if !self.active() {
            return false;
        }
        // PC layout keeps the buttons, but a finger's bumper still touches.
        if self.desk && !(bumper && self.f[i].mode == Mode::Finger) {
            return false;
        }
        match (self.f[i].mode, bumper) {
            (Mode::Finger, true) => {
                if down != self.f[i].down {
                    if down { self.touch_down(i) } else { self.lift(i) }
                }
            }
            (Mode::Mouse, true) => {
                self.f[i].left = down;
                self.click(KeyCode::BTN_LEFT, down);
            }
            (Mode::Mouse, false) => {
                self.f[i].right = down;
                self.click(KeyCode::BTN_RIGHT, down);
            }
            _ => return false,
        }
        true
    }

    /// A whole click (press and release).
    pub fn click_now(&mut self, b: KeyCode) {
        self.click(b, true);
        self.click(b, false);
    }

    pub fn click(&mut self, b: KeyCode, down: bool) {
        let _ = self.mouse.emit(&[key(b, down as i32)]);
    }

    /// The mouse moved, by something else than a finger.
    pub fn shift(&mut self, (x, y): (i32, i32)) {
        if (x, y) != (0, 0) {
            let _ = self.mouse.emit(&[rel(RelativeAxisCode::REL_X, x), rel(RelativeAxisCode::REL_Y, y)]);
        }
    }

    /// Fingers that move: the stick is off the middle.
    pub fn moving(&self) -> bool {
        self.active() && self.f.iter().any(|f| f.mode != Mode::None && f.menu.is_none() && f.sx.hypot(f.sy) > DEADZONE)
    }

    /// Move by the sticks over `dt` seconds.
    pub fn tick(&mut self, dt: f32) {
        let Some((w, h)) = self.setup.as_ref().map(|s| s.screen) else { return };
        for i in 0..FINGERS {
            let f = self.f[i];
            if f.mode == Mode::None || f.menu.is_some() {
                continue;
            }
            let mag = f.sx.hypot(f.sy);
            if mag <= DEADZONE {
                continue;
            }
            let t = ((mag - DEADZONE) / (1.0 - DEADZONE)).clamp(0.0, 1.0);
            let (ux, uy) = (f.sx / mag, f.sy / mag);
            match f.mode {
                Mode::Mouse => {
                    let v = self.mouse_speed * t.powf(self.curve);
                    let fx = f.rest.0 + ux * v * dt;
                    let fy = f.rest.1 + uy * v * dt;
                    let (px, py) = (fx.trunc(), fy.trunc());
                    self.f[i].rest = (fx - px, fy - py);
                    if px != 0.0 || py != 0.0 {
                        let _ = self.mouse.emit(&[
                            rel(RelativeAxisCode::REL_X, px as i32),
                            rel(RelativeAxisCode::REL_Y, py as i32),
                        ]);
                    }
                    continue;
                }
                Mode::Scroll => {
                    // Wheel steps of 120 high-resolution units; up is up.
                    let v = self.scroll_speed * t.powf(self.curve) * 120.0;
                    let hx = f.wheel.0 + ux * v * dt;
                    let hy = f.wheel.1 - uy * v * dt;
                    let (sx, sy) = (hx.trunc(), hy.trunc());
                    self.f[i].wheel = (hx - sx, hy - sy);
                    let mut ev = Vec::new();
                    if sy != 0.0 {
                        ev.push(rel(RelativeAxisCode::REL_WHEEL_HI_RES, sy as i32));
                    }
                    if sx != 0.0 {
                        ev.push(rel(RelativeAxisCode::REL_HWHEEL_HI_RES, sx as i32));
                    }
                    // Whole steps for programs that read only those.
                    let (old, new) = (self.f[i].rest, (f.rest.0 + sx, f.rest.1 + sy));
                    let steps = |a: f32, b: f32| (b / 120.0).trunc() as i32 - (a / 120.0).trunc() as i32;
                    let (wx, wy) = (steps(old.0, new.0), steps(old.1, new.1));
                    self.f[i].rest = (new.0 % 120.0, new.1 % 120.0);
                    if wy != 0 {
                        ev.push(rel(RelativeAxisCode::REL_WHEEL, wy));
                    }
                    if wx != 0 {
                        ev.push(rel(RelativeAxisCode::REL_HWHEEL, wx));
                    }
                    if !ev.is_empty() {
                        let _ = self.mouse.emit(&ev);
                    }
                    continue;
                }
                _ => {}
            }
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

    /// Lift every finger and let go of the mouse buttons (the shell took
    /// the pad, or the modes go off).
    pub fn lift_all(&mut self) {
        for i in 0..FINGERS {
            if self.f[i].down {
                self.lift(i);
            }
            if std::mem::take(&mut self.f[i].trig) {
                let _ = self.cursor.send(cursor::Cmd::Lens { i, on: false });
            }
            self.close_menu(i, false);
            if std::mem::take(&mut self.f[i].left) {
                self.click(KeyCode::BTN_LEFT, false);
            }
            if std::mem::take(&mut self.f[i].right) {
                self.click(KeyCode::BTN_RIGHT, false);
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
        let at = (self.active() && f.mode == Mode::Finger).then_some((f.x, f.y));
        let _ = self.cursor.send(cursor::Cmd::Move { i, at, down: f.down });
    }
}
