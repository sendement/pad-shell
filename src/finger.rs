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
//!
//! A pad's trackpads (`steampad`) are fingers without any mode: the thumb
//! moves the circle as a laptop's touchpad does, pressing on the trackpad
//! (how hard is a setting) touches there. Speed, size, look and the lower trigger are the same.
//! For a game a trackpad can be something else (`Pad`, chosen in `remap`):
//! the mouse, pressed it clicks; a wheel, pressed it is the middle button;
//! or nothing.

use crate::config::Config;
use crate::cursor::{self, FINGERS};
use anyhow::Result;
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, PropType,
    RelativeAxisCode, UinputAbsSetup,
};
use crate::radial;
use crate::steampad::Feel;
use smithay_client_toolkit::reexports::calloop::channel;
use std::time::{Duration, Instant};
use std::time::SystemTime;

/// The touch screen's coordinate range; Hyprland maps it onto the monitor.
const RANGE: i32 = 32767;
/// Stick tilt (of 1) that does nothing: worn sticks rest a little off.
const DEADZONE: f32 = 0.12;

/// How far a thumb goes on a trackpad (of its half) before that is a move: it
/// is never quite still, and shifts as it presses.
const STILL: f32 = 0.006;
const PRESSED: f32 = 0.08;
/// Clicks of a moving thumb are no closer than this, seconds: a controller
/// takes no more by Bluetooth, and with some left out they would be ragged.
const APART: f32 = 0.036;
/// A circle nobody moves goes away.
const IDLE: Duration = Duration::from_secs(2);

/// Which monitor, and how the fingers behave there.
#[derive(Debug, Clone)]
pub struct Setup {
    pub output: String,
    /// The monitor's logical size.
    pub screen: (f32, f32),
    /// The shell's zoom there (the circle grows with it).
    pub ui: f32,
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
    /// Moved by a trackpad, whatever the stick does.
    by_pad: bool,
}

impl F {
    fn finger(&self) -> bool {
        self.mode == Mode::Finger || self.by_pad
    }
}

/// The wheel turns what is under the pointer, and without a stick for that
/// the pointer is wherever it was left: it is put right as scrolling starts.
#[derive(Default, Clone, Copy, PartialEq)]
enum Aim {
    #[default]
    No,
    Wanted,
    Asked,
    Done,
}

/// Where to scroll in a window in front (`at`, `size`): where the finger is,
/// if it is over it; where the pointer is, if it is (None: it stays); else
/// in the middle.
pub fn scroll_at(at: (f32, f32), size: (f32, f32), finger: Option<(f32, f32)>, pointer: (f32, f32)) -> Option<(f32, f32)> {
    let over = |p: &(f32, f32)| p.0 >= at.0 && p.1 >= at.1 && p.0 < at.0 + size.0 && p.1 < at.1 + size.1;
    match finger.filter(over) {
        None if over(&pointer) => None,
        None => Some((at.0 + size.0 / 2.0, at.1 + size.1 / 2.0)),
        f => f,
    }
}

/// A thumb on a trackpad.
#[derive(Clone, Copy)]
struct Thumb {
    at: (f32, f32),
    /// The circle follows this, which lags `slack` behind the thumb.
    from: (f32, f32),
    slack: f32,
    when: Instant,
    /// Of the half a second, smoothed.
    pace: f32,
    /// Since the last click it felt.
    way: f32,
}

impl Thumb {
    fn new(at: (f32, f32)) -> Thumb {
        Thumb { at, from: at, slack: STILL, when: Instant::now(), pace: 0.0, way: 0.0 }
    }

    /// Has it gone far enough to feel it?
    fn notch(&mut self, way: f32) -> bool {
        let far = self.way >= way.max(self.pace * APART);
        if far {
            self.way = 0.0;
        }
        far
    }

    /// The same for a wheel, `step`: how far its step is, `now`: one just was.
    /// A click a step; too fast for that, evenly without regard to them.
    fn turned(&mut self, step: f32, now: bool) -> bool {
        if self.pace * APART > step { self.notch(step) } else { now && self.notch(0.0) }
    }

    /// It is at `at` after `dt` seconds: how far the circle goes, of what
    /// it would at an even pace.
    fn go(&mut self, at: (f32, f32), dt: f32, curve: f32) -> (f32, f32) {
        let way = (at.0 - self.at.0).hypot(at.1 - self.at.1);
        self.at = at;
        self.way += way;
        self.pace += (way / dt - self.pace) * 0.3;
        let (dx, dy) = (at.0 - self.from.0, at.1 - self.from.1);
        let d = dx.hypot(dy);
        if d <= self.slack {
            return (0.0, 0.0);
        }
        let k = (d - self.slack) / d;
        self.from = if self.slack > STILL { at } else { (self.from.0 + dx * k, self.from.1 + dy * k) };
        self.slack = STILL;
        // Slow is precise, fast goes far: as much as the sticks' curve says.
        let g = (self.pace / 3.0).clamp(0.05, 4.0).powf((curve - 1.0) * 0.5).clamp(0.3, 2.0);
        (dx * k * g, dy * k * g)
    }
}

/// What a trackpad is for the window in front.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pad {
    pub mode: Mode,
    pub sens: f32,
    /// Scrolling the other way: as a wheel, not as paper under the thumb.
    pub turned: bool,
    /// Its press is not a click: something else is made of it.
    pub quiet: bool,
}

impl Default for Pad {
    fn default() -> Pad {
        Pad { mode: Mode::Finger, sens: 1.0, turned: false, quiet: false }
    }
}

/// The pointer's way for half of a trackpad, and the wheel's steps.
const RUB: f32 = 800.0;
const STEPS: f32 = 8.0;
/// So far it is not clear which way one scrolls; if it seems aside, so far:
/// a thumb coming down slips a little that way.
const UNSURE: f32 = 0.04;
const ASIDE: f32 = 0.15;

/// A thumb on a trackpad that is the mouse or a wheel.
#[derive(Clone, Copy)]
struct Rub {
    t: Thumb,
    pad: Pad,
    down: bool,
    came: (f32, f32),
    /// Scrolling goes one way at a time: aside or not.
    aside: Option<bool>,
    /// How far it went lately, aside and up or down.
    lately: (f32, f32),
    /// Parts of a pixel or a wheel step not sent yet.
    rest: (f32, f32),
    steps: (f32, f32),
}

impl Rub {
    fn new(at: (f32, f32), pad: Pad) -> Rub {
        Rub { t: Thumb::new(at), pad, down: false, came: at, aside: None, lately: (0.0, 0.0), rest: (0.0, 0.0), steps: (0.0, 0.0) }
    }

    fn button(&self) -> KeyCode {
        if self.pad.mode == Mode::Scroll { KeyCode::BTN_MIDDLE } else { KeyCode::BTN_LEFT }
    }

    /// The thumb is at `at` after `dt` seconds: what the mouse does.
    fn go(&mut self, at: (f32, f32), dt: f32, curve: f32) -> Vec<InputEvent> {
        let whole = |rest: &mut (f32, f32), x: f32, y: f32| {
            let (x, y) = (rest.0 + x, rest.1 + y);
            *rest = (x.fract(), y.fract());
            (x.trunc(), y.trunc())
        };
        if self.pad.mode == Mode::Scroll {
            let was = self.t.at;
            let Some(aside) = self.aside else {
                let (dx, dy) = ((at.0 - self.came.0).abs(), (at.1 - self.came.1).abs());
                let far = dx.hypot(dy);
                if far < UNSURE || dx > dy && far < ASIDE {
                    return Vec::new();
                }
                self.aside = Some(dx > dy * 1.5);
                return self.go(at, dt, curve);
            };
            // It turned: so does the scrolling. Aside is seldom meant.
            let keep = 1.0 - dt / 0.08;
            self.lately = (self.lately.0 * keep + (at.0 - was.0).abs(), self.lately.1 * keep + (at.1 - was.1).abs());
            let (x, y) = self.lately;
            if x + y > ASIDE && if aside { y > x } else { x > y * 2.5 } {
                self.aside = Some(!aside);
            }
            // Evenly: what is under the thumb goes with it.
            let (gx, gy) = self.t.go(at, dt, 1.0);
            let k = STEPS * 120.0 * self.pad.sens * if self.pad.turned { -1.0 } else { 1.0 };
            let (x, y) = if self.aside == Some(true) { (-gx * k, 0.0) } else { (0.0, gy * k) };
            let (x, y) = whole(&mut self.rest, x, y);
            return wheel(x, y, &mut self.steps);
        }
        let (gx, gy) = self.t.go(at, dt, curve);
        let k = RUB * self.pad.sens;
        let (x, y) = whole(&mut self.rest, gx * k, gy * k);
        if (x, y) == (0.0, 0.0) { Vec::new() } else { vec![rel(RelativeAxisCode::REL_X, x as i32), rel(RelativeAxisCode::REL_Y, y as i32)] }
    }
}

/// The wheel turned by so many high-resolution units (right, up), with whole
/// steps for programs that read only those; `rest`: of a step.
fn wheel(x: f32, y: f32, rest: &mut (f32, f32)) -> Vec<InputEvent> {
    let mut ev = Vec::new();
    let mut add = |v: f32, rest: &mut f32, fine, coarse| {
        if v != 0.0 {
            ev.push(rel(fine, v as i32));
        }
        let new = *rest + v;
        let n = (new / 120.0).trunc();
        *rest = new - n * 120.0;
        if n != 0.0 {
            ev.push(rel(coarse, n as i32));
        }
    };
    add(y, &mut rest.1, RelativeAxisCode::REL_WHEEL_HI_RES, RelativeAxisCode::REL_WHEEL);
    add(x, &mut rest.0, RelativeAxisCode::REL_HWHEEL_HI_RES, RelativeAxisCode::REL_HWHEEL);
    ev
}

/// A press that was broken off, not by the thumb (the shell took the pad):
/// till it is let go of it is not a new one, or whatever it opened gets a
/// press too and closes.
#[derive(Clone, Copy, Default)]
struct Press {
    down: bool,
    spent: bool,
}

impl Press {
    /// How hard the thumb presses (None: it is gone), whoever it is for.
    fn see(&mut self, press: Option<f32>, firm: f32, ours: bool) {
        self.down = press.is_some_and(|p| p >= firm * if self.down { 0.6 } else { 1.0 });
        self.spent = self.down && (self.spent || !ours);
    }

    fn cut(&mut self) {
        self.spent = self.down;
    }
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
    aim: Aim,
    /// The trackpads' thumbs; the fingers are here for them alone; since
    /// when they are idle; where they were, on which monitor.
    thumbs: [Option<Thumb>; FINGERS],
    rubs: [Option<Rub>; FINGERS],
    /// Pressed so hard (1: till the trackpad clicks) it is a touch.
    press: f32,
    pressed: [Press; FINGERS],
    /// What the thumbs are to feel, and how.
    feel: Vec<(usize, Feel)>,
    clicks: crate::config::Clicks,
    pads_only: bool,
    idle: Option<Instant>,
    were: Option<(String, [(f32, f32); FINGERS])>,
    /// config.toml as last read, to follow changes made in lenta.
    seen: Option<SystemTime>,
}

/// Has the file changed since it was last `seen`? One that is not there (a
/// new system) stays the same too: a reading anew lifts the fingers.
fn news(seen: &mut Option<SystemTime>, mtime: Option<SystemTime>) -> bool {
    let now = Some(mtime.unwrap_or(SystemTime::UNIX_EPOCH));
    std::mem::replace(seen, now) != now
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
            aim: Aim::No,
            thumbs: [None; FINGERS],
            rubs: [None; FINGERS],
            press: 0.5,
            pressed: Default::default(),
            feel: Vec::new(),
            clicks: Config::load().clicks(),
            pads_only: false,
            idle: None,
            were: None,
            seen: None,
        })
    }

    /// The sticks do something (and not only a trackpad).
    pub fn active(&self) -> bool {
        self.setup.is_some() && !self.pads_only
    }

    /// There are circles, whoever moves them.
    pub fn shown(&self) -> bool {
        self.setup.is_some()
    }

    /// Fingers for the trackpads alone, on this monitor.
    pub fn set_pads(&mut self, s: Setup) {
        // Let go of while this was on its way, or the sticks have them.
        if self.active() || self.thumbs.iter().all(Option::is_none) {
            return;
        }
        if self.setup.as_ref().is_some_and(|o| o.output == s.output && o.screen == s.screen && o.ui == s.ui) {
            return self.reload();
        }
        let output = s.output.clone();
        let (w, h) = s.screen;
        self.set(Some(s));
        self.pads_only = true;
        for i in 0..FINGERS {
            self.f[i].mode = Mode::None;
            if let Some((_, at)) = self.were.as_ref().filter(|w| w.0 == output) {
                (self.f[i].x, self.f[i].y) = (at[i].0.clamp(0.0, w - 1.0), at[i].1.clamp(0.0, h - 1.0));
            }
            self.f[i].by_pad = self.thumbs[i].is_some();
            self.show(i);
        }
    }

    /// When the circles of the trackpads are to go.
    pub fn idle_till(&self) -> Option<Instant> {
        self.idle.map(|t| t + IDLE)
    }

    /// Nobody touched a trackpad for a while.
    pub fn pads_idle(&mut self) {
        self.idle = None;
        if self.pads_only {
            // Gone altogether: nothing of ours over a game.
            self.set(None);
        } else {
            for i in 0..FINGERS {
                self.f[i].by_pad = false;
                self.show(i);
            }
        }
    }

    /// A thumb came to trackpad `i`, moved on it, left it, pressing
    /// so hard. True: it came.
    pub fn thumb(&mut self, i: usize, at: Option<(f32, f32, f32)>) -> bool {
        let Some((x, y, press)) = at else {
            if self.thumbs[i].take().is_some() {
                if self.f[i].down && self.f[i].by_pad {
                    self.lift(i);
                }
                if self.thumbs.iter().all(Option::is_none) && self.shown() {
                    self.idle = Some(Instant::now());
                }
            }
            return false;
        };
        let at = (x, y);
        let Some(mut t) = self.thumbs[i] else {
            self.thumbs[i] = Some(Thumb::new(at));
            self.idle = None;
            if self.shown() {
                self.f[i].by_pad = true;
                self.show(i);
            }
            return true;
        };
        let dt = t.when.elapsed().as_secs_f32().clamp(0.002, 0.05);
        t.when = Instant::now();
        let (gx, gy) = t.go(at, dt, self.curve);
        let notch = t.notch(self.clicks.way);
        self.thumbs[i] = Some(t);
        if !self.f[i].by_pad {
            return false;
        }
        if notch {
            self.feel.push((i, Feel::Move));
        }
        // The thumb points at a menu's items, the finger stays.
        if self.f[i].menu.is_some() {
            (self.f[i].sx, self.f[i].sy) = at;
            self.point(i);
            return false;
        }
        let Some((w, h)) = self.setup.as_ref().map(|s| s.screen) else { return false };
        // From side to side (2) is as far as a stick goes in a second.
        let (nx, ny) = ((self.f[i].x + gx * self.speed / 2.0).clamp(0.0, w - 1.0), (self.f[i].y + gy * self.speed / 2.0).clamp(0.0, h - 1.0));
        if (nx, ny) != (self.f[i].x, self.f[i].y) {
            self.place(i, nx, ny);
        }
        // With some give: a drag does not break off.
        self.thumb_press(i, !self.pressed[i].spent && press >= self.press * if self.f[i].down { 0.6 } else { 1.0 });
        false
    }

    /// Trackpad `i` is pressed, or let go: a touch.
    fn thumb_press(&mut self, i: usize, down: bool) {
        if !self.f[i].by_pad || down == self.f[i].down {
            return;
        }
        if let Some(t) = &mut self.thumbs[i] {
            (t.from, t.slack) = (t.at, if down { PRESSED } else { STILL });
        }
        self.feel.push((i, if down { Feel::Press } else { Feel::Release }));
        if down { self.touch_down(i) } else { self.lift(i) }
    }

    /// The thumb on trackpad `i` presses so hard; it may be not for us.
    pub fn pressing(&mut self, i: usize, press: Option<f32>, ours: bool) {
        self.pressed[i].see(press, self.press, ours);
    }

    /// How hard a trackpad is to be pressed; `came`: a thumb just did, the
    /// settings may be others by now.
    pub fn firm(&mut self, i: usize, came: bool) -> f32 {
        if came {
            let cfg = Config::load();
            self.press = (cfg.finger_press / 100.0).clamp(0.1, 1.0);
            self.clicks = cfg.clicks();
        }
        if self.pressed[i].spent { f32::INFINITY } else { self.press }
    }

    /// What the thumbs are to feel, with `more` of the mapped ones: a
    /// trackpad, what, how strong (dB).
    pub fn felt(&mut self, more: Vec<(usize, Feel)>) -> Vec<(usize, Feel, i8)> {
        let all = std::mem::take(&mut self.feel);
        all.into_iter().chain(more).filter_map(|(i, f)| Some((i, f, self.clicks.of(f)?))).collect()
    }

    pub fn notch(&self) -> f32 {
        self.clicks.way
    }

    /// Is the thumb on trackpad `i`, or the one coming to it, a mouse or a
    /// wheel (or nothing)? What it came as it stays.
    pub fn rubs(&self, i: usize, pad: &Pad) -> bool {
        self.rubs[i].is_some() || self.thumbs[i].is_none() && pad.mode != Mode::Finger
    }

    /// As `thumb`, for a trackpad that is something else for this game.
    pub fn rub(&mut self, i: usize, at: Option<(f32, f32, f32)>, pad: Pad) -> bool {
        let Some((x, y, press)) = at else {
            if let Some(r) = self.rubs[i].take() {
                if r.down && !r.pad.quiet {
                    self.click(r.button(), false);
                }
                if r.pad.mode == Mode::Scroll {
                    self.aim = Aim::No;
                }
            }
            return false;
        };
        let Some(mut r) = self.rubs[i] else {
            self.curve = Config::load().finger_curve.clamp(0.5, 4.0);
            if pad.mode == Mode::Scroll {
                self.aim = Aim::Wanted;
            }
            self.rubs[i] = Some(Rub::new((x, y), pad));
            return pad.mode != Mode::None;
        };
        // Nothing, or the pointer is not where it is to scroll yet.
        if r.pad.mode == Mode::None || r.pad.mode == Mode::Scroll && matches!(self.aim, Aim::Wanted | Aim::Asked) {
            return false;
        }
        let dt = r.t.when.elapsed().as_secs_f32().clamp(0.002, 0.05);
        r.t.when = Instant::now();
        let ev = r.go((x, y), dt, self.curve);
        if !ev.is_empty() {
            let _ = self.mouse.emit(&ev);
            // A wheel is felt by its steps.
            let step = |e: &InputEvent| e.event_type() == EventType::RELATIVE && [RelativeAxisCode::REL_WHEEL.0, RelativeAxisCode::REL_HWHEEL.0].contains(&e.code());
            let notch = if r.pad.mode == Mode::Scroll { r.t.turned(1.0 / (STEPS * r.pad.sens.max(0.01)), ev.iter().any(step)) } else { r.t.notch(self.clicks.way) };
            if notch {
                self.feel.push((i, if r.pad.mode == Mode::Scroll { Feel::Wheel } else { Feel::Move }));
            }
        }
        let down = !self.pressed[i].spent && press >= self.press * if r.down { 0.6 } else { 1.0 };
        if down != r.down {
            r.down = down;
            // The thumb shifts as it presses: the pointer stays.
            (r.t.from, r.t.slack) = (r.t.at, if down { PRESSED } else { STILL });
            if !r.pad.quiet {
                self.click(r.button(), down);
                self.feel.push((i, if down { Feel::Press } else { Feel::Release }));
            }
        }
        self.rubs[i] = Some(r);
        false
    }

    /// The trackpads are not ours now.
    pub fn thumbs_off(&mut self) {
        for i in 0..FINGERS {
            self.pressed[i].cut();
            self.rub(i, None, Pad::default());
            self.thumb(i, None);
        }
    }

    /// Turn the fingers on (on this monitor) or off.
    pub fn set(&mut self, setup: Option<Setup>) {
        self.lift_all();
        if let Some(s) = self.setup.as_ref().filter(|_| self.pads_only) {
            self.were = Some((s.output.clone(), self.f.map(|f| (f.x, f.y))));
        }
        self.pads_only = false;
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
        let first = self.seen.is_none();
        if !news(&mut self.seen, std::fs::metadata(&path).and_then(|m| m.modified()).ok()) {
            return;
        }
        let cfg = Config::load();
        self.speed = cfg.finger_speed.clamp(100.0, 10000.0) * s.pace();
        self.curve = cfg.finger_curve.clamp(0.5, 4.0);
        self.press = (cfg.finger_press / 100.0).clamp(0.1, 1.0);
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
        if self.pads_only {
        } else if self.desk {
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
            let has = self.f[i].trig || self.active() && self.f[i].mode == Mode::Finger || self.f[i].by_pad && self.thumbs[i].is_some();
            if !has || self.trigger == Trigger::None {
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
        if self.f[i].mode == Mode::Scroll && self.f[i].sx.hypot(self.f[i].sy) <= DEADZONE {
            self.aim = Aim::No;
        }
        self.point(i);
        true
    }

    /// A menu open: the stick points at its items, the finger stays.
    fn point(&mut self, i: usize) {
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
    }

    /// Made beforehand, a ring opens at once.
    pub fn ring_ready(&mut self) -> bool {
        if self.radial.is_none() {
            self.radial = radial::spawn().map_err(|e| log::warn!("radial menu: {e:#}")).ok();
        }
        self.radial.is_some()
    }

    /// A game's hotkeys, in the middle of the screen; not a finger's.
    pub fn ring_open(&mut self, s: &Setup, items: Vec<String>) {
        for i in 0..FINGERS {
            self.close_menu(i, false);
        }
        if self.ring_ready()
            && let Some(r) = &self.radial
        {
            let at = (s.screen.0 / 2.0, s.screen.1 / 2.0);
            let _ = r.send(radial::Cmd::Open { output: s.output.clone(), at, items, ui: s.ui * 1.25 });
        }
    }

    pub fn ring_point(&self, at: Option<usize>) {
        if let Some(r) = &self.radial {
            let _ = r.send(radial::Cmd::Select(at));
        }
    }

    pub fn ring_close(&self, chose: bool) {
        if let Some(r) = &self.radial {
            let _ = r.send(radial::Cmd::Close);
        }
        if chose {
            crate::sfx::play(crate::sfx::Sound::Activate);
        }
    }

    fn open_menu(&mut self, i: usize) {
        let Some(s) = self.setup.clone() else { return };
        if self.items.is_empty() {
            return;
        }
        if !self.ring_ready() {
            return;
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
            let _ = r.send(radial::Cmd::Open { output: s.output.clone(), at, items: self.items.iter().map(|i| radial::words(i).to_owned()).collect(), ui: s.ui });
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
        if f.by_pad {
            // That was the thumb, not the stick.
            (self.f[i].sx, self.f[i].sy) = (0.0, 0.0);
        }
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

    /// Scrolling waits for the pointer to be put right: on which monitor, and
    /// where a finger is there. Asked once, then `aimed`.
    pub fn aim_wanted(&mut self) -> Option<(String, Option<(f32, f32)>)> {
        if self.aim != Aim::Wanted {
            return None;
        }
        self.aim = Aim::Asked;
        // A trackpad scrolls with no finger anywhere.
        let Some(s) = self.setup.as_ref() else { return Some((String::new(), None)) };
        Some((s.output.clone(), self.f.iter().find(|f| f.finger()).map(|f| (f.x, f.y))))
    }

    pub fn aimed(&mut self) {
        self.aim = Aim::Done;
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
                // A stick that is the mouse puts the pointer itself.
                Mode::Scroll if self.aim != Aim::Done && !self.f.iter().any(|f| f.mode == Mode::Mouse) => {
                    if self.aim == Aim::No {
                        self.aim = Aim::Wanted;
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
                    let ev = wheel(sx, sy, &mut self.f[i].rest);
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
                self.pressed[i].cut();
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
        let at = (self.shown() && f.finger()).then_some((f.x, f.y));
        let _ = self.cursor.send(cursor::Cmd::Move { i, at, down: f.down });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_that_are_not_there_do_not_change() {
        let (mut seen, t) = (None, SystemTime::now());
        assert!(news(&mut seen, None));
        assert!(!news(&mut seen, None));
        assert!(news(&mut seen, Some(t)));
        assert!(!news(&mut seen, Some(t)));
        assert!(news(&mut seen, None));
    }

    #[test]
    fn a_thumb_that_slips_aside_still_scrolls() {
        // As a real one came down, a report each 7.5 ms.
        const CAME: [(f32, f32); 40] = [(-0.163, 0.535), (-0.151, 0.540), (-0.133, 0.551), (-0.122, 0.552), (-0.110, 0.546), (-0.107, 0.548), (-0.095, 0.535), (-0.091, 0.529), (-0.083, 0.508), (-0.071, 0.459), (-0.047, 0.383), (-0.018, 0.288), (0.014, 0.184), (0.029, 0.139), (0.055, 0.058), (0.075, -0.009), (0.093, -0.055), (0.104, -0.093), (0.117, -0.130), (0.127, -0.167), (0.137, -0.210), (0.143, -0.236), (0.152, -0.289), (0.159, -0.350), (0.165, -0.416), (0.161, -0.485), (0.159, -0.542), (0.151, -0.585), (0.143, -0.619), (0.139, -0.629), (0.127, -0.656), (0.116, -0.677), (0.104, -0.694), (0.092, -0.712), (0.079, -0.728), (0.073, -0.731), (0.060, -0.750), (0.049, -0.761), (0.035, -0.781), (0.024, -0.796)];
        let turned = |way: &[(f32, f32)]| {
            let mut r = Rub::new(way[0], Pad { mode: Mode::Scroll, ..Default::default() });
            let mut sum = (0, 0);
            for e in way[1..].iter().flat_map(|&at| r.go(at, 0.0075, 1.0)) {
                if e.code() == RelativeAxisCode::REL_WHEEL_HI_RES.0 {
                    sum.1 += e.value().abs();
                } else if e.code() == RelativeAxisCode::REL_HWHEEL_HI_RES.0 {
                    sum.0 += e.value().abs();
                }
            }
            sum
        };
        let (x, y) = turned(&CAME);
        assert!(y > 400 && x < 60, "{x} {y}");
        // Aside when it is meant, and back again without letting go.
        let aside: Vec<_> = (0..60).map(|n| (n as f32 * 0.02 - 0.6, n as f32 * 0.004)).collect();
        let (x, y) = turned(&aside);
        assert!(x > 900 && y == 0, "{x} {y}");
        let more: Vec<_> = aside.iter().copied().chain((0..60).map(|n| (0.6, 0.24 + n as f32 * 0.012))).collect();
        assert!(turned(&more).1 > 400);
    }

    #[test]
    fn clicks_of_a_fast_wheel_are_even() {
        // Half a trackpad in so many seconds, a report each 7.5 ms.
        let clicks = |half: f32| {
            let mut r = Rub::new((0.0, -1.0), Pad { mode: Mode::Scroll, ..Default::default() });
            let (mut at, mut out) = (-1.0, Vec::new());
            for n in 0.. {
                at += 0.0075 / half;
                if at > 1.0 {
                    break;
                }
                let ev = r.go((0.0, at), 0.0075, 1.0);
                if r.t.turned(1.0 / STEPS, ev.iter().any(|e| e.code() == RelativeAxisCode::REL_WHEEL.0)) {
                    out.push(n);
                }
            }
            out.windows(2).map(|w| w[1] - w[0]).collect::<Vec<i32>>()
        };
        for half in [0.1, 0.15, 0.2, 0.25] {
            let gaps = clicks(half);
            assert!(gaps.len() > 2 && gaps[1..].iter().all(|g| (5..=6).contains(g)), "{half}: {gaps:?}");
        }
        // Slowly: one for each step.
        let gaps = clicks(1.0);
        assert!(gaps.len() >= 13 && gaps.iter().all(|g| (16..=18).contains(g)), "{gaps:?}");
    }

    #[test]
    fn a_press_broken_off_is_not_another() {
        let mut p = Press::default();
        p.see(Some(0.9), 0.8, true);
        assert!(p.down && !p.spent);
        // The shell takes the pad for what was pressed, and gives it back.
        p.cut();
        p.see(Some(1.0), 0.8, false);
        p.see(Some(1.1), 0.8, true);
        p.see(Some(0.6), 0.8, true);
        assert!(p.spent);
        p.see(Some(0.4), 0.8, true);
        p.see(Some(0.9), 0.8, true);
        assert!(p.down && !p.spent);
        // Nothing to break off.
        let mut p = Press::default();
        p.cut();
        p.see(Some(0.9), 0.8, true);
        assert!(!p.spent);
        p.see(None, 0.8, true);
        assert!(!p.down);
    }

    #[test]
    fn a_trackpad_as_mouse_and_wheel() {
        let sum = |ev: &[InputEvent], c: RelativeAxisCode| ev.iter().filter(|e| e.code() == c.0).map(|e| e.value()).sum::<i32>();
        let slide = |pad: Pad, to: (f32, f32)| {
            let mut r = Rub::new((0.0, 0.0), pad);
            (1..=50).flat_map(|n| { let t = n as f32 / 50.0; r.go((to.0 * t, to.1 * t), 0.01, 1.0) }).collect::<Vec<_>>()
        };
        let mouse = Pad { mode: Mode::Mouse, ..Default::default() };
        let ev = slide(mouse, (0.5, -0.25));
        let (x, y) = (sum(&ev, RelativeAxisCode::REL_X), sum(&ev, RelativeAxisCode::REL_Y));
        assert!((390..=400).contains(&x) && (-200..=-194).contains(&y), "{x} {y}");
        let x2 = sum(&slide(Pad { sens: 2.0, ..mouse }, (0.5, 0.0)), RelativeAxisCode::REL_X);
        assert!((780..=800).contains(&x2), "{x2}");
        // Down: what is above comes, as paper under the thumb; one way only.
        let scroll = Pad { mode: Mode::Scroll, ..Default::default() };
        let ev = slide(scroll, (0.1, 0.5));
        let (fine, steps) = (sum(&ev, RelativeAxisCode::REL_WHEEL_HI_RES), sum(&ev, RelativeAxisCode::REL_WHEEL));
        assert!((460..=480).contains(&fine) && steps == fine / 120 && sum(&ev, RelativeAxisCode::REL_HWHEEL_HI_RES) == 0, "{fine} {steps}");
        let ev = slide(Pad { turned: true, ..scroll }, (0.5, 0.1));
        assert!(sum(&ev, RelativeAxisCode::REL_HWHEEL_HI_RES) > 400 && sum(&ev, RelativeAxisCode::REL_WHEEL_HI_RES) == 0);
        // A thumb that only rests there.
        assert!(slide(scroll, (0.02, 0.02)).is_empty());
    }

    #[test]
    fn scrolls_in_the_window_in_front() {
        let (at, size) = ((1000.0, 40.0), (800.0, 600.0));
        // The pointer was left in another window.
        assert_eq!(scroll_at(at, size, None, (10.0, 100.0)), Some((1400.0, 340.0)));
        assert_eq!(scroll_at(at, size, Some((20.0, 100.0)), (10.0, 100.0)), Some((1400.0, 340.0)));
        // Under the finger first, then where the pointer is.
        assert_eq!(scroll_at(at, size, Some((1010.0, 100.0)), (1100.0, 100.0)), Some((1010.0, 100.0)));
        assert_eq!(scroll_at(at, size, Some((20.0, 100.0)), (1100.0, 100.0)), None);
    }

    #[test]
    fn a_thumb_moves_the_circle_as_a_touchpad_does() {
        // Trembling in place: nothing.
        let mut t = Thumb::new((0.2, 0.2));
        for i in 0..50 {
            let d = if i % 2 == 0 { 0.004 } else { -0.001 };
            assert_eq!(t.go((0.2 + d, 0.2), 0.004, 2.0), (0.0, 0.0));
        }
        let swipe = |secs: f32, curve: f32| {
            let (mut t, n) = (Thumb::new((-0.8, 0.0)), (secs / 0.004) as i32);
            (1..=n).map(|i| t.go((-0.8 + 1.6 * i as f32 / n as f32, 0.0), 0.004, curve).0).sum::<f32>()
        };
        // The faster, the further; all the same with an even curve.
        assert!(swipe(0.2, 2.0) > 1.5 * swipe(1.5, 2.0), "{} {}", swipe(0.2, 2.0), swipe(1.5, 2.0));
        assert!((swipe(0.2, 1.0) - swipe(1.5, 1.0)).abs() < 0.02);
        assert!((swipe(0.5, 1.0) - 1.6).abs() < 0.02);
        // Pressing shifts the thumb a little: the touch stays a tap.
        let mut t = Thumb::new((0.0, 0.0));
        t.slack = PRESSED;
        assert_eq!(t.go((0.05, 0.03), 0.02, 2.0), (0.0, 0.0));
        let (x, _) = t.go((0.1, 0.0), 0.02, 1.0);
        assert!(x > 0.0 && x < 0.03, "no jump: {x}");
    }
}
