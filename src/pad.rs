//! Our own pad: the built-in controller is read (and grabbed, so nothing
//! else sees it), and programs get a virtual Xbox 360 pad made here through
//! uinput. Guide and everything pressed while the shell has the pad (chords,
//! the switcher) stay with us; the rest goes on to the virtual pad.
//!
//! The virtual pad lives as long as the shell does: when the real one goes
//! away and comes back (suspend, a driver reload) games keep their pad.
//! Rumble sent to it is played on the real one.

use crate::chord::Btn;
use crate::finger::{self, Fingers};
use crate::gyro;
use crate::remap::{self, Act};
use crate::steampad;
use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, Device, EventSummary, EventType, FFEffect,
    FFEffectCode, InputEvent, InputId, KeyCode, UInputCode, UinputAbsSetup,
};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

/// What the shell hears from the pad.
#[derive(Debug, Clone)]
pub enum Event {
    Button(Btn, bool),
    /// A radial menu item chosen.
    Radial(finger::Chosen),
}

/// Lets the shell give the pad back to programs.
#[derive(Clone)]
pub struct Handle {
    held: Arc<AtomicBool>,
    wake: Arc<Notify>,
    fingers: mpsc::UnboundedSender<FingerCmd>,
    /// The virtual pad's /dev/input/event*, to see who reads it (once it
    /// is made: when a real pad is first there).
    node: Arc<std::sync::OnceLock<PathBuf>>,
}

pub enum FingerCmd {
    Set(Option<finger::Setup>),
    /// The shell's own screen opened or closed: fingers work over it too.
    Ui(bool),
    /// Click this mouse button (the pointer is where it should be).
    Click(KeyCode),
    /// PC layout on (on this monitor) or off.
    Desk(Option<finger::Setup>),
    /// The pointer is where the wheel is to turn.
    Aimed,
    /// Where a thumb on a trackpad is a finger.
    Pads(finger::Setup),
    /// Press Guide on the virtual pad, with A or alone.
    Guide(bool),
    /// Let go of the real pad for a while (the code's service reads it),
    /// or take it back.
    Lend(bool),
    /// What the buttons are for the window in front (see `remap`).
    Buttons(remap::Rules),
    /// The ring of hotkeys is to be shown on this monitor, with these words.
    Ring(finger::Setup, Vec<String>),
    /// A surface of the shell came up over the fingers: theirs again on top.
    Raise,
}

static RAISE: std::sync::OnceLock<mpsc::UnboundedSender<FingerCmd>> = std::sync::OnceLock::new();

/// The fingers over what the shell just put up (from any thread).
pub fn raise_fingers() {
    if let Some(t) = RAISE.get() {
        let _ = t.send(FingerCmd::Raise);
    }
}

impl Handle {
    /// Programs get the pad again (after a chord, when the switcher closes).
    pub fn pass(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// The shell takes the pad (a switcher opened by touch).
    pub fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// Virtual fingers on (on this monitor) or off.
    pub fn fingers(&self, setup: Option<finger::Setup>) {
        let _ = self.fingers.send(FingerCmd::Set(setup));
    }

    /// The shell's own screen (the switcher) is up, or gone.
    pub fn ui(&self, open: bool) {
        let _ = self.fingers.send(FingerCmd::Ui(open));
    }

    /// PC layout: the pad as keyboard and mouse (`None`: off).
    pub fn desk(&self, setup: Option<finger::Setup>) {
        let _ = self.fingers.send(FingerCmd::Desk(setup));
    }

    /// Press Guide for programs, with A (Steam's side panel) or alone.
    pub fn press_guide(&self, with_a: bool) {
        let _ = self.fingers.send(FingerCmd::Guide(with_a));
    }

    /// What the buttons are from now on.
    pub fn buttons(&self, map: remap::Rules) {
        let _ = self.fingers.send(FingerCmd::Buttons(map));
    }

    /// Let another have the real pad, or take it back.
    pub fn lend(&self, away: bool) {
        let _ = self.fingers.send(FingerCmd::Lend(away));
    }

    /// Programs listening to our virtual pad now, by name.
    pub fn listeners(&self) -> Vec<String> {
        let Some(node) = self.node.get() else { return Vec::new() };
        let me = std::process::id().to_string();
        let mut names: Vec<String> = std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().parse::<u32>().is_ok() && e.file_name().to_string_lossy() != me)
            .filter(|e| {
                // Others' processes are closed to us, and not asked about.
                std::fs::read_dir(e.path().join("fd"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|f| std::fs::read_link(f.path()).is_ok_and(|l| l == *node))
            })
            .filter_map(|e| std::fs::read_to_string(e.path().join("comm")).ok().map(|c| c.trim().to_owned()))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub fn click(&self, b: KeyCode) {
        let _ = self.fingers.send(FingerCmd::Click(b));
    }
}

/// Built-in controllers we know, by evdev name.
const SOURCES: &[&str] = &["ASUS ROG Ally X Gamepad", "ASUS ROG Ally Gamepad"];

/// The Ally X on a kernel without the driver for it (only the handheld ones
/// have it): the pad is one of several devices of this id, all of one name.
const PLAIN: (u16, u16) = (0x0b05, 0x1b4c);

fn is_plain(dev: &Device) -> bool {
    let id = dev.input_id();
    // With the driver the ids are the same, and the buttons are right.
    plain_id(dev.name().unwrap_or(""), (id.vendor(), id.product()))
        && dev.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_SOUTH))
        && dev.supported_absolute_axes().is_some_and(|a| a.contains(AbsoluteAxisCode::ABS_RX))
}

fn plain_id(name: &str, id: (u16, u16)) -> bool {
    id == PLAIN && !SOURCES.contains(&name)
}

/// Its buttons are only numbered there, in this order (pressed one by one
/// on the device).
fn plain_key(k: KeyCode) -> KeyCode {
    const ORDER: [KeyCode; 11] = [
        KeyCode::BTN_SOUTH,
        KeyCode::BTN_EAST,
        KeyCode::BTN_NORTH,
        KeyCode::BTN_WEST,
        KeyCode::BTN_TL,
        KeyCode::BTN_TR,
        KeyCode::BTN_SELECT,
        KeyCode::BTN_START,
        KeyCode::BTN_THUMBL,
        KeyCode::BTN_THUMBR,
        KeyCode::BTN_MODE,
    ];
    let n = k.0.checked_sub(KeyCode::BTN_SOUTH.0).map(usize::from);
    // The rest of the numbers are no buttons of it.
    n.map_or(k, |n| ORDER.get(n).copied().unwrap_or(KeyCode::KEY_RESERVED))
}

/// The name, ids and ranges of the virtual pad: a wired Xbox 360 pad, which
/// SDL, gilrs, Wine and Steam all know.
const VIRTUAL_NAME: &str = "Microsoft X-Box 360 pad";
const VIRTUAL_ID: (u16, u16, u16) = (0x045e, 0x028e, 0x0114);

/// Stick pushed this far (of 1) is a d-pad press for the shell's own UI.
const STICK_ON: f32 = 0.6;
const STICK_OFF: f32 = 0.35;

pub fn spawn(
    tx: mpsc::Sender<Event>,
    cursor: smithay_client_toolkit::reexports::calloop::channel::Sender<crate::cursor::Cmd>,
) -> Result<Handle> {
    let fingers = Fingers::new(cursor).context("virtual touch screen")?;
    let (ftx, frx) = mpsc::unbounded_channel();
    let _ = RAISE.set(ftx.clone());
    let handle = Handle {
        held: Arc::new(AtomicBool::new(false)),
        wake: Arc::new(Notify::new()),
        fingers: ftx,
        node: Default::default(),
    };
    let h = handle.clone();
    tokio::spawn(async move {
        if let Err(e) = run(fingers, frx, tx, h).await {
            log::error!("pad: {e:#}");
        }
    });
    Ok(handle)
}

/// Keys the PC layout presses.
const DESK_KEYS: &[KeyCode] = &[
    KeyCode::KEY_ENTER,
    KeyCode::KEY_ESC,
    KeyCode::KEY_BACKSPACE,
    KeyCode::KEY_SPACE,
    KeyCode::KEY_TAB,
    KeyCode::KEY_COMPOSE,
    KeyCode::KEY_LEFTALT,
    KeyCode::KEY_LEFT,
    KeyCode::KEY_RIGHT,
    KeyCode::KEY_UP,
    KeyCode::KEY_DOWN,
];

fn make_keys() -> Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for k in DESK_KEYS.iter().chain(remap::KEYS.iter().map(|k| &k.0)) {
        keys.insert(*k);
    }
    Ok(VirtualDevice::builder()?
        .name("pad-shell keys")
        .input_id(InputId::new(BusType::BUS_VIRTUAL, 0x1209, 0x5048, 1))
        .with_keys(&keys)?
        .build()?)
}

/// PC layout: what a pad button presses (keys, in order; let go in reverse).
fn desk_keys(k: KeyCode) -> Option<&'static [KeyCode]> {
    Some(match k {
        KeyCode::BTN_SOUTH => &[KeyCode::KEY_ENTER],
        KeyCode::BTN_EAST => &[KeyCode::KEY_ESC],
        KeyCode::BTN_NORTH => &[KeyCode::KEY_BACKSPACE],
        KeyCode::BTN_WEST => &[KeyCode::KEY_SPACE],
        KeyCode::BTN_TL => &[KeyCode::KEY_LEFTALT, KeyCode::KEY_LEFT],
        KeyCode::BTN_TR => &[KeyCode::KEY_LEFTALT, KeyCode::KEY_RIGHT],
        KeyCode::BTN_SELECT => &[KeyCode::KEY_TAB],
        KeyCode::BTN_START => &[KeyCode::KEY_COMPOSE],
        _ => return None,
    })
}

fn press(dev: &mut VirtualDevice, keys: &[KeyCode], down: bool) {
    let mut ev: Vec<InputEvent> = keys.iter().map(|k| InputEvent::new(EventType::KEY.0, k.0, down as i32)).collect();
    if !down {
        ev.reverse();
    }
    let _ = dev.emit(&ev);
}

/// The back paddles' device (Ally: its keyboard, KEY_F14/F15). Read
/// without taking it: its other keys stay the system's.
fn find_paddles() -> Option<evdev::EventStream> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir("/dev/input")
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")))
        .collect();
    paths.sort();
    for path in paths {
        let Ok(dev) = Device::open(&path) else { continue };
        if !dev.name().is_some_and(|n| n.contains("N-KEY")) {
            continue;
        }
        if !dev.supported_keys().is_some_and(|k| k.contains(KeyCode::KEY_F14) && k.contains(KeyCode::KEY_F15)) {
            continue;
        }
        log::info!("paddles: {} ({})", dev.name().unwrap_or("?"), path.display());
        return dev.into_event_stream().ok();
    }
    None
}

/// The pad programs see: made when a real one is first there, so that a
/// machine without one shows games no pad at all.
struct Virt {
    stream: Option<evdev::uinput::VirtualEventStream>,
    node: Arc<std::sync::OnceLock<PathBuf>>,
    failed: bool,
}

impl Virt {
    fn ensure(&mut self) {
        if self.stream.is_some() || self.failed {
            return;
        }
        let made = make_virtual().context("virtual pad (is /dev/uinput writable?)").and_then(|mut v| {
            let node = v.enumerate_dev_nodes_blocking().ok().and_then(|mut n| n.find_map(|p| p.ok().filter(|p| p.to_string_lossy().contains("/event"))));
            if let Some(n) = node {
                let _ = self.node.set(n);
            }
            Ok(v.into_event_stream()?)
        });
        match made {
            Ok(s) => {
                log::info!("virtual pad made");
                self.stream = Some(s);
            }
            Err(e) => {
                log::error!("pad: {e:#}");
                self.failed = true;
            }
        }
    }

    fn dev(&mut self) -> Option<&mut VirtualDevice> {
        self.stream.as_mut().map(|s| s.device_mut())
    }

    /// What games ask of it (rumble); never, while it isn't there.
    async fn next(&mut self) -> std::io::Result<InputEvent> {
        match self.stream.as_mut() {
            Some(s) => s.next_event().await,
            None => std::future::pending().await,
        }
    }
}

fn make_virtual() -> Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for k in [
        KeyCode::BTN_SOUTH,
        KeyCode::BTN_EAST,
        KeyCode::BTN_NORTH,
        KeyCode::BTN_WEST,
        KeyCode::BTN_TL,
        KeyCode::BTN_TR,
        KeyCode::BTN_SELECT,
        KeyCode::BTN_START,
        KeyCode::BTN_MODE,
        KeyCode::BTN_THUMBL,
        KeyCode::BTN_THUMBR,
    ] {
        keys.insert(k);
    }
    let stick = AbsInfo::new(0, -32768, 32767, 16, 128, 0);
    let trigger = AbsInfo::new(0, 0, 255, 0, 0, 0);
    let hat = AbsInfo::new(0, -1, 1, 0, 0, 0);
    let mut ff = AttributeSet::<FFEffectCode>::new();
    ff.insert(FFEffectCode::FF_RUMBLE);
    let (v, p, ver) = VIRTUAL_ID;
    let mut b = VirtualDevice::builder()?
        .name(VIRTUAL_NAME)
        .input_id(InputId::new(BusType::BUS_USB, v, p, ver))
        .with_keys(&keys)?
        .with_ff(&ff)?
        .with_ff_effects_max(16);
    for (code, info) in [
        (AbsoluteAxisCode::ABS_X, stick),
        (AbsoluteAxisCode::ABS_Y, stick),
        (AbsoluteAxisCode::ABS_RX, stick),
        (AbsoluteAxisCode::ABS_RY, stick),
        (AbsoluteAxisCode::ABS_Z, trigger),
        (AbsoluteAxisCode::ABS_RZ, trigger),
        (AbsoluteAxisCode::ABS_HAT0X, hat),
        (AbsoluteAxisCode::ABS_HAT0Y, hat),
    ] {
        b = b.with_absolute_axis(&UinputAbsSetup::new(code, info))?;
    }
    Ok(b.build()?)
}

/// A real controller we read from.
struct Source {
    stream: evdev::EventStream,
    path: PathBuf,
    /// Its axes' ranges, to turn values into the virtual pad's.
    ranges: HashMap<u16, (i32, i32)>,
    /// Its buttons are only numbered ([`plain_key`]).
    plain: bool,
    /// The USB controller it hangs off (PCI address), should it die.
    usb: Option<String>,
    /// Its folder in /sys, if it is soldered in: such a one never goes away
    /// by itself.
    built_in: Option<PathBuf>,
}

/// The hidden pad has been reported.
static HIDDEN_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn find_source() -> Option<Source> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir("/dev/input")
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")))
        .collect();
    paths.sort();
    for path in paths {
        let mut dev = match Device::open(&path) {
            Ok(d) => d,
            Err(e) => {
                // Hidden from us (InputPlumber makes them mode 000): say so,
                // once, if it is the pad.
                let name = path.file_name().map(|n| format!("/sys/class/input/{}/device/name", n.to_string_lossy()));
                let name = name.and_then(|n| std::fs::read_to_string(n).ok()).unwrap_or_default();
                if SOURCES.contains(&name.trim()) && !HIDDEN_SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    log::warn!(
                        "{}: {e}: the pad is hidden (InputPlumber running? it is started by udev even when disabled: mask it)",
                        path.display()
                    );
                }
                continue;
            }
        };
        let plain = is_plain(&dev);
        if !plain && !dev.name().is_some_and(|n| SOURCES.contains(&n)) {
            continue;
        }
        let mut ranges = HashMap::new();
        if let Ok(abs) = dev.get_absinfo() {
            for (code, info) in abs {
                ranges.insert(code.0, (info.minimum(), info.maximum()));
            }
        }
        if let Err(e) = dev.grab() {
            log::warn!("{}: grab: {e} (InputPlumber still running?)", path.display());
            continue;
        }
        log::info!("pad: {} ({}){}", dev.name().unwrap_or("?"), path.display(), if plain { ", without its driver: no rumble" } else { "" });
        let qam = path.file_name().map(|n| Path::new("/sys/class/input").join(n).join("device/device/qam_mode"));
        if qam.and_then(|q| std::fs::read_to_string(q).ok()).is_some_and(|v| v.trim() != "0") {
            log::warn!("the ASUS buttons pretend to be the Xbox one (qam_mode): packaging/71-pad-shell-ally.rules is not installed");
        }
        let id = dev.input_id();
        hide(Some((id.vendor(), id.product())));
        match dev.into_event_stream() {
            Ok(stream) => {
                let usb = usb_controller(&path);
                let built_in = built_in(&path);
                return Some(Source { stream, path, ranges, plain, usb, built_in });
            }
            Err(e) => log::warn!("{}: {e}", path.display()),
        }
    }
    None
}

/// Games started from now on leave the real pad alone: it is silent while
/// the shell has it, and would be one more player. So would the copies
/// Steam makes of our pad, each press twice. SDL (Wine's pads too) reads
/// this; Steam gives its games a list of its own, and lets its copies in
/// (SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD goes before the list).
/// `own`: the built-in one, once it is found; those that are connected are
/// read by the shell on any machine, and hidden from the start.
fn hide(own: Option<(u16, u16)>) {
    const VAR: &str = crate::native::VAR;
    static TOLD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let pads = hidden_pads(own);
    std::thread::spawn(move || {
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        // What the user has there stays, and what was told before.
        let list = with_pads(told.clone().or_else(|| std::env::var(VAR).ok()).unwrap_or_default(), &pads);
        if told.as_ref() == Some(&list) {
            return;
        }
        let lua = format!("eval hl.env(\"{VAR}\", {})", crate::hypr::lua_str(&list));
        match crate::hypr::request_blocking(&lua) {
            Ok(r) if r.trim() == "ok" => log::info!("hidden from games: {list}"),
            Ok(r) => log::warn!("hiding the real pad: {}", r.trim()),
            Err(e) => log::warn!("hiding the real pad: {e:#}"),
        }
        // For what systemd and D-Bus start.
        let _ = std::process::Command::new("systemctl").args(["--user", "set-environment", &format!("{VAR}={list}")]).status();
        *told = Some(list);
    });
}

/// SDL's names of the pads the shell reads itself: the built-in one, the
/// Steam Controller with its Bluetooth and pucks, Sony's, and Steam's copies.
fn hidden_pads(own: Option<(u16, u16)>) -> Vec<String> {
    let mut pads: Vec<String> = own.iter().map(|(v, p)| format!("0x{v:04x}/0x{p:04x}")).collect();
    pads.extend(["11ff", "1302", "1303", "1304", "1305"].map(|p| format!("0x28de/0x{p}")));
    pads.extend(crate::sonypad::PRODUCTS.map(|p| format!("0x054c/0x{p:04x}")));
    pads
}

fn with_pads(mut list: String, pads: &[String]) -> String {
    for pad in pads {
        if !list.split(',').any(|d| d.trim().eq_ignore_ascii_case(pad)) {
            if !list.is_empty() {
                list.push(',');
            }
            list.push_str(pad);
        }
    }
    list
}

/// The PCI address of the USB controller under an input device.
fn usb_controller(event: &Path) -> Option<String> {
    let real = std::fs::canonicalize(Path::new("/sys/class/input").join(event.file_name()?).join("device")).ok()?;
    let parts: Vec<String> = real.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    let at = parts.iter().position(|p| p.starts_with("usb") && p[3..].parse::<u32>().is_ok())?;
    parts.get(at.checked_sub(1)?).cloned()
}

/// The USB device under an input device, when its port is a "hardwired" one.
fn built_in(event: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(Path::new("/sys/class/input").join(event.file_name()?).join("device")).ok()?;
    let usb = real.ancestors().find(|d| d.join("idVendor").exists())?;
    let port = std::fs::read_to_string(usb.join("port/connect_type")).ok()?;
    (port.trim() == "hardwired").then(|| usb.to_owned())
}

/// The pad went with its USB controller: after a while still gone and the
/// controller empty, the root helper starts it again. Once per loss.
/// The controller alive and only the built-in pad gone: the ROG Ally's after
/// a sleep of half a second (cut off before its power was down). Another,
/// longer sleep brings it back, nothing of ours does: said so.
fn revive_later(usb: Option<String>, built_in: Option<PathBuf>) {
    let Some(usb) = usb else { return };
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        let dead = crate::machine::usb_empty(Path::new("/"), &usb) == Some(true);
        if !dead {
            std::thread::sleep(Duration::from_secs(5));
            if built_in.is_some_and(|d| !d.exists()) {
                log::warn!("the built-in pad is gone from its USB port");
                let _ = std::process::Command::new("notify-send")
                    .args(["-a", "pad-shell", "-i", "input-gaming", "Геймпад не отвечает", "Усыпите устройство на 10–15 секунд и разбудите: обычно он возвращается. Если нет, поможет перезагрузка."])
                    .status();
            }
            return;
        }
        if !crate::tune::helper() {
            return;
        }
        log::warn!("the pad's USB controller {usb} died: starting it again");
        let c = crate::machine::Change { revive: Some(usb.clone()), ..Default::default() };
        if let Err(e) = crate::tune::ask(&c) {
            log::warn!("USB controller {usb}: {e:#}");
        }
    });
}

pub(crate) fn btn_of(k: KeyCode) -> Option<Btn> {
    Some(match k {
        KeyCode::BTN_SOUTH => Btn::A,
        KeyCode::BTN_EAST => Btn::B,
        // xpad's naming, which the Ally driver follows: BTN_X (= NORTH)
        // is the X button, BTN_Y (= WEST) the Y one.
        KeyCode::BTN_NORTH => Btn::X,
        KeyCode::BTN_WEST => Btn::Y,
        KeyCode::BTN_TL => Btn::L1,
        KeyCode::BTN_TR => Btn::R1,
        KeyCode::BTN_THUMBL => Btn::L3,
        KeyCode::BTN_THUMBR => Btn::R3,
        KeyCode::BTN_START => Btn::Start,
        KeyCode::BTN_SELECT => Btn::Select,
        KeyCode::BTN_MODE => Btn::Guide,
        // The Ally's own, right (Armoury Crate) and left (Command Center).
        KeyCode::KEY_PROG1 => Btn::Quick,
        KeyCode::KEY_F16 => Btn::Center,
        _ => return None,
    })
}

/// Buttons the virtual pad has: the same codes as the real one.
fn forwarded(k: KeyCode) -> bool {
    matches!(
        k,
        KeyCode::BTN_SOUTH
            | KeyCode::BTN_EAST
            | KeyCode::BTN_NORTH
            | KeyCode::BTN_WEST
            | KeyCode::BTN_TL
            | KeyCode::BTN_TR
            | KeyCode::BTN_SELECT
            | KeyCode::BTN_START
            | KeyCode::BTN_THUMBL
            | KeyCode::BTN_THUMBR
    )
}

/// The value range of a virtual axis.
/// When the pad was last used (ms of [`used_ago`]'s clock), for idling.
static USED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn now_ms() -> u64 {
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

fn used() {
    USED.store(now_ms(), Ordering::Relaxed);
}

/// How long since a button was pressed or a stick moved.
pub fn used_ago() -> std::time::Duration {
    // Not since the shell began.
    if USED.load(Ordering::Relaxed) == 0 {
        return std::time::Duration::MAX;
    }
    std::time::Duration::from_millis(now_ms().saturating_sub(USED.load(Ordering::Relaxed)))
}

/// Pushed for real, not a stick's drift.
pub fn tilted(code: u16, v: i32) -> bool {
    let (lo, hi) = virtual_range(code);
    v.abs() as f32 > (hi - lo) as f32 * 0.15
}

fn virtual_range(code: u16) -> (i32, i32) {
    match AbsoluteAxisCode(code) {
        AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_RZ => (0, 255),
        AbsoluteAxisCode::ABS_HAT0X | AbsoluteAxisCode::ABS_HAT0Y => (-1, 1),
        _ => (-32768, 32767),
    }
}

fn rescale(v: i32, from: (i32, i32), to: (i32, i32)) -> i32 {
    if from.1 <= from.0 {
        return v;
    }
    let t = (v - from.0) as f64 / (from.1 - from.0) as f64;
    (to.0 as f64 + t * (to.1 - to.0) as f64).round() as i32
}

const STICKS: [AbsoluteAxisCode; 4] = [AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y, AbsoluteAxisCode::ABS_RX, AbsoluteAxisCode::ABS_RY];

/// Everything programs see of the pad: buttons as they are mapped (see
/// `remap`), and the sticks.
struct Out {
    buttons: remap::Engine,
    /// The keyboard: the PC layout's and the mapped buttons'.
    keys: VirtualDevice,
    /// For the mouse, which is the fingers'.
    clicks: Vec<(KeyCode, bool)>,
    /// For the shell: paddles that are what they are anywhere.
    usual: Vec<(Btn, bool)>,
    /// The ring of hotkeys opened, or closed (and one was chosen).
    ring: Vec<(bool, bool)>,
}

impl Out {
    fn act(&mut self, virt: Option<&mut VirtualDevice>, acts: Vec<Act>) {
        let mut pad = Vec::new();
        for a in acts {
            match a {
                Act::Pad(k, down) => pad.push(InputEvent::new(EventType::KEY.0, k.0, down as i32)),
                Act::Trig(i, v) => pad.push(InputEvent::new(EventType::ABSOLUTE.0, [AbsoluteAxisCode::ABS_Z, AbsoluteAxisCode::ABS_RZ][i].0, v)),
                Act::Hat(i, v) => pad.push(InputEvent::new(EventType::ABSOLUTE.0, [AbsoluteAxisCode::ABS_HAT0X, AbsoluteAxisCode::ABS_HAT0Y][i].0, v)),
                Act::Stick(i, v) => pad.push(InputEvent::new(EventType::ABSOLUTE.0, STICKS[i].0, v)),
                // One at a time: the modifier is down before its key.
                Act::Key(k, down) => press(&mut self.keys, &[k], down),
                Act::Mouse(k, down) => self.clicks.push((k, down)),
                Act::Usual(b, down) => self.usual.push((b, down)),
                Act::Ring(open, chose) => self.ring.push((open, chose)),
            }
        }
        if let Some(virt) = virt.filter(|_| !pad.is_empty()) {
            let _ = virt.emit(&pad);
        }
    }

    /// Lets go of everything programs see as held (the shell took the pad).
    fn rest(&mut self, virt: Option<&mut VirtualDevice>) {
        let acts = self.buttons.rest();
        self.act(virt, acts);
    }
}

/// Scrolling is to begin: the pointer goes where the wheel is to turn.
/// The shell's own screen that is up goes by the wheel and the mouse too.
pub static POINTED: AtomicBool = AtomicBool::new(false);

fn aim(fingers: &mut Fingers, h: &Handle) {
    let Some((output, at)) = fingers.aim_wanted() else { return };
    let own = h.held.load(Ordering::SeqCst);
    if own && !POINTED.load(Ordering::SeqCst) {
        return fingers.aimed();
    }
    let tx = h.fingers.clone();
    tokio::spawn(async move {
        let mut hypr = crate::hypr::Hypr::new();
        let done = if own { crate::actions::pointer_to_screen(&mut hypr, &output, at).await } else { crate::actions::pointer_to_front(&mut hypr, &output, at).await };
        if let Err(e) = done {
            log::debug!("scrolling: {e:#}");
        }
        let _ = tx.send(FingerCmd::Aimed);
    });
}

/// The shell's UI moves with the left stick too: it reads as the d-pad.
#[derive(Default)]
struct StickDirs {
    x: f32,
    y: f32,
    dir: Option<Btn>,
}

impl StickDirs {
    fn update(&mut self) -> Option<(Option<Btn>, Option<Btn>)> {
        let mag = self.x.abs().max(self.y.abs());
        let on = if self.dir.is_some() { STICK_OFF } else { STICK_ON };
        // Held near a diagonal it keeps its way: a turn starts the repeat anew.
        let aside = match self.dir {
            Some(Btn::Left | Btn::Right) => 1.4,
            Some(_) => 1.0 / 1.4,
            None => 1.0,
        };
        let want = if mag < on {
            None
        } else if self.x.abs() * aside > self.y.abs() {
            Some(if self.x > 0.0 { Btn::Right } else { Btn::Left })
        } else {
            // evdev: down is positive.
            Some(if self.y > 0.0 { Btn::Down } else { Btn::Up })
        };
        if want == self.dir {
            return None;
        }
        let before = self.dir;
        self.dir = want;
        Some((before, want))
    }
}

async fn run(
    mut fingers: Fingers,
    mut finger_cmds: mpsc::UnboundedReceiver<FingerCmd>,
    tx: mpsc::Sender<Event>,
    h: Handle,
) -> Result<()> {
    let mut virt = Virt { stream: None, node: h.node.clone(), failed: false };
    let mut src: Option<Source> = None;
    let mut out = Out { buttons: Default::default(), keys: make_keys().context("virtual keyboard")?, clicks: Vec::new(), usual: Vec::new(), ring: Vec::new() };
    // What of the open ring is shown as pointed at; None: it is not up.
    let mut pointed: Option<Option<usize>> = None;
    let mut stick = StickDirs::default();
    let mut hat = (0, 0);
    // Lower triggers pressed, as the shell sees them.
    let mut trig = [false; 2];
    // Rumble effects games uploaded: their id here, the real effect there.
    let mut effects: HashMap<i16, (evdev::FFEffectData, Option<FFEffect>)> = HashMap::new();
    let mut was_held = false;
    // Lent to the code's service, and taken back but not in hand yet.
    let mut lent = false;
    let mut regrab = false;
    let mut rescan = tokio::time::interval(Duration::from_secs(2));
    // PC layout: its monitor (on), the fingers asked for
    // apart from it, and its keys held now.
    let mut desk: Option<finger::Setup> = None;
    let mut want: Option<finger::Setup> = None;
    let mut desk_held: Vec<&'static [KeyCode]> = Vec::new();
    let mut desk_clicks = [false; 2];
    let mut paddles = find_paddles();
    // A pad beside the built-in one; which of them was used last.
    let (ext_tx, mut ext_rx) = mpsc::unbounded_channel();
    crate::iio::spawn(ext_tx.clone());
    hide(None);
    let shakers = [steampad::spawn(ext_tx.clone()), crate::sonypad::spawn(ext_tx, h.held.clone())];
    // Each knows whether it is the one in hand.
    let tell = |r: steampad::Shake| shakers.iter().for_each(|s| {
        let _ = s.send(r);
    });
    let shake = |r: steampad::Rumble| tell(steampad::Shake::Rumble(r));
    let mut thumbs = [false; 2];
    let mut by_ext = false;
    // Where the axes of each are, and what is to be told of them after the
    // other was taken up.
    let mut axes: [HashMap<u16, i32>; 2] = Default::default();
    let mut told: VecDeque<InputEvent> = VecDeque::new();
    // Fingers move at the screen's pace while a stick is tilted.
    let mut frame = tokio::time::interval(Duration::from_millis(8));
    frame.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_frame = std::time::Instant::now();
    let mut settings = tokio::time::interval(Duration::from_secs(1));
    // The shell's screen is up; Guide is pressed now.
    let mut ui = false;
    let mut guide_down = false;
    // Put the circles back on top once the shell's screen is up.
    let mut raise_at: Option<tokio::time::Instant> = None;
    // Fingers work while programs have the pad, and over the shell's
    // screen except while Guide is held (chords).
    let fingers_ok = |held: bool, ui: bool, guide: bool| !held || (ui && !guide);
    let mut was_ok = true;
    // Presses made for programs, each at its time.
    let mut script: VecDeque<(tokio::time::Instant, KeyCode, bool)> = VecDeque::new();

    loop {
        for (b, down) in std::mem::take(&mut out.clicks) {
            fingers.click(b, down);
        }
        for (b, down) in std::mem::take(&mut out.usual) {
            let _ = tx.send(Event::Button(b, down)).await;
        }
        for (open, chose) in std::mem::take(&mut out.ring) {
            if !open {
                pointed = None;
                fingers.ring_close(chose);
            } else if let Some(ring) = out.buttons.ring().cloned() {
                let tx = h.fingers.clone();
                tokio::spawn(async move {
                    match crate::actions::finger_setup(&mut crate::hypr::Hypr::new()).await {
                        Ok(s) => drop(tx.send(FingerCmd::Ring(s, remap::ring_words(&ring)))),
                        Err(e) => log::warn!("hotkeys: {e:#}"),
                    }
                });
            }
        }
        if pointed.is_some() && pointed != out.buttons.pointed() {
            pointed = out.buttons.pointed();
            fingers.ring_point(pointed.flatten());
        }
        // A radial menu chose something: the shell does it.
        if let Some(c) = fingers.take_chosen() {
            let _ = tx.send(Event::Radial(c)).await;
        }
        // The shell took the pad (or gave it back): nothing stays held.
        let held = h.held.load(Ordering::SeqCst);
        let aims = !held && !lent && desk.is_none() && !(by_ext && out.buttons.steams()) && out.buttons.aims();
        gyro::OWN.store(!by_ext, Ordering::SeqCst);
        gyro::AIM.store(aims, Ordering::SeqCst);
        if held != was_held {
            if held {
                out.rest(virt.dev());
            }
            was_held = held;
        }
        let ok = fingers_ok(held, ui, guide_down);
        if ok != was_ok {
            if !ok {
                fingers.lift_all();
                fingers.thumbs_off();
            }
            was_ok = ok;
        }
        // An event of a pad, and whether of the one beside ours.
        let mut got: Option<(InputEvent, bool)> = None;
        let mut paddle: Option<(Btn, bool, bool)> = None;
        if let Some(ev) = told.pop_front() {
            got = Some((ev, by_ext));
        } else { tokio::select! {
            ev = async { src.as_mut().unwrap().stream.next_event().await }, if src.is_some() => {
                let ev = match ev {
                    Ok(ev) => ev,
                    Err(e) => {
                        let s = src.take().unwrap();
                        log::warn!("pad {} gone: {e}", s.path.display());
                        revive_later(s.usb.clone(), s.built_in.clone());
                        // The real effects went with it; the uploaded data stays.
                        for (_, (_, real)) in effects.iter_mut() {
                            *real = None;
                        }
                        out.rest(virt.dev());
                        axes[0].clear();
                        continue;
                    }
                };
                let ev = match ev.destructure() {
                    EventSummary::AbsoluteAxis(_, a, v) => {
                        let to = virtual_range(a.0);
                        let from = src.as_ref().and_then(|s| s.ranges.get(&a.0).copied()).unwrap_or(to);
                        InputEvent::new(EventType::ABSOLUTE.0, a.0, rescale(v, from, to))
                    }
                    EventSummary::Key(_, k, v) if src.as_ref().is_some_and(|s| s.plain) => InputEvent::new(EventType::KEY.0, plain_key(k).0, v),
                    _ => ev,
                };
                got = Some((ev, false));
            }
            ev = ext_rx.recv() => match ev {
                Some(steampad::Ev::Input(ev)) => {
                    virt.ensure();
                    got = Some((ev, true));
                }
                Some(steampad::Ev::Paddle(b, down)) => paddle = Some((b, down, true)),
                Some(steampad::Ev::Touch(i, at)) => {
                    // A program that gets Steam's copy has them from Steam.
                    let held = h.held.load(Ordering::SeqCst);
                    let ours = !lent && fingers_ok(held, ui, guide_down) && (held || !out.buttons.steams());
                    fingers.pressing(i, at.map(|t| t.2), ours);
                    // It is told of a lifted thumb as well.
                    let rings = out.buttons.touched(i, at.filter(|_| ours && !held).map(|t| (t.0, t.1)));
                    let at = at.filter(|_| !rings);
                    let firm = fingers.firm(i, at.is_some() && !thumbs[i]);
                    thumbs[i] = at.is_some();
                    out.buttons.notch = fingers.notch();
                    // Not while the pad is the PC layout's.
                    let games = !held && desk.is_none();
                    let (takes, acts) = out.buttons.surface(i, at.filter(|_| ours && games), firm);
                    if !acts.is_empty() {
                        used();
                        virt.ensure();
                        out.act(virt.dev(), acts);
                    }
                    let at = at.filter(|_| !takes);
                    // Over the shell's own screen it is the common choice,
                    // where that screen can take it, or a finger.
                    let pad = if held { out.buttons.over(i, POINTED.load(Ordering::SeqCst)) } else { finger::Pad { quiet: games && out.buttons.pad(i).quiet, ..out.buttons.pad(i) } };
                    if fingers.rubs(i, &pad) {
                        if fingers.rub(i, at.filter(|_| ours), pad) {
                            used();
                        }
                        aim(&mut fingers, &h);
                    } else if fingers.thumb(i, at.filter(|_| ours)) {
                        used();
                        if !fingers.active() {
                            // The monitor in front may be another by now.
                            let tx = h.fingers.clone();
                            tokio::spawn(async move {
                                match crate::actions::finger_setup(&mut crate::hypr::Hypr::new()).await {
                                    Ok(s) => drop(tx.send(FingerCmd::Pads(s))),
                                    Err(e) => log::warn!("trackpads: {e:#}"),
                                }
                            });
                        }
                    }
                    for (i, what, gain) in fingers.felt(out.buttons.felt()) {
                        tell(steampad::Shake::Feel(i, what, gain));
                    }
                }
                // Let go of meanwhile: late ones are for nobody.
                Some(steampad::Ev::Turn(x, y, dt)) => {
                    if aims {
                        used();
                        let (by, acts) = out.buttons.turned(x, y, dt);
                        fingers.shift(by);
                        out.act(virt.dev(), acts);
                    }
                }
                // Its thread is no more.
                None => std::future::pending().await,
            },
            ev = virt.next() => {
                let Ok(ev) = ev else { continue };
                match ev.destructure() {
                    EventSummary::UInput(ev, UInputCode::UI_FF_UPLOAD, _) => {
                        let Some(dev) = virt.dev() else { continue };
                        let mut up = dev.process_ff_upload(ev)?;
                        let mut id = up.effect_id();
                        if id < 0 {
                            id = (0..16).find(|i| !effects.contains_key(i)).unwrap_or(15);
                        }
                        up.set_effect_id(id);
                        let data = up.effect();
                        let real = match effects.remove(&id) {
                            Some((_, Some(mut r))) => r.update(data).ok().map(|_| r),
                            _ => None,
                        };
                        let real = real.or_else(|| {
                            src.as_mut().and_then(|s| s.stream.device_mut().upload_ff_effect(data).ok())
                        });
                        effects.insert(id, (data, real));
                        up.set_retval(0);
                    }
                    EventSummary::UInput(ev, UInputCode::UI_FF_ERASE, _) => {
                        let Some(dev) = virt.dev() else { continue };
                        let er = dev.process_ff_erase(ev)?;
                        effects.remove(&(er.effect_id() as i16));
                    }
                    EventSummary::ForceFeedback(_, code, v) => {
                        if code == FFEffectCode::FF_GAIN {
                            if let Some(s) = src.as_mut() {
                                let _ = s.stream.device_mut().set_ff_gain(v.clamp(0, 0xffff) as u16);
                            }
                        } else if let Some((data, real)) = effects.get_mut(&(code.0 as i16)) {
                            if v > 0 && by_ext {
                                // Steam shakes it by itself where it has a say.
                                if !out.buttons.steams() && let evdev::FFEffectKind::Rumble { strong_magnitude, weak_magnitude } = data.kind {
                                    // No length: till it is stopped.
                                    let long = if data.replay.length == 0 { 60_000 } else { data.replay.length as u64 * v as u64 };
                                    shake(steampad::Rumble { strong: strong_magnitude, weak: weak_magnitude, long: Duration::from_millis(long) });
                                }
                                continue;
                            }
                            if v == 0 && by_ext {
                                shake(steampad::Rumble { strong: 0, weak: 0, long: Duration::ZERO });
                            }
                            // Uploaded while the real pad was away: upload now.
                            if real.is_none() {
                                *real = src.as_mut().and_then(|s| s.stream.device_mut().upload_ff_effect(*data).ok());
                            }
                            if let Some(r) = real {
                                let _ = if v > 0 { r.play(v) } else { r.stop() };
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ = h.wake.notified() => {}
            cmd = finger_cmds.recv() => match cmd {
                None => continue,
                Some(FingerCmd::Desk(d)) => {
                    // Let go of what it holds, either way.
                    for ks in desk_held.drain(..) {
                        press(&mut out.keys, ks, false);
                    }
                    for (i, c) in desk_clicks.iter_mut().enumerate() {
                        if std::mem::take(c) {
                            fingers.click(if i == 1 { KeyCode::BTN_LEFT } else { KeyCode::BTN_RIGHT }, false);
                        }
                    }
                    for k in [KeyCode::KEY_LEFT, KeyCode::KEY_RIGHT, KeyCode::KEY_UP, KeyCode::KEY_DOWN] {
                        press(&mut out.keys, &[k], false);
                    }
                    desk = d;
                    fingers.set_desk(desk.is_some());
                    fingers.set(desk.clone().or(want.clone()));
                    if desk.is_some() {
                        out.rest(virt.dev());
                    }
                }
                Some(FingerCmd::Aimed) => fingers.aimed(),
                Some(FingerCmd::Pads(setup)) => fingers.set_pads(setup),
                Some(FingerCmd::Set(setup)) => {
                    want = setup.clone();
                    if desk.is_some() {
                        continue;
                    }
                    let on = setup.is_some();
                    fingers.set(setup);
                    if on {
                        // Its sticks and bumpers no longer reach games: let go of them there.
                        out.rest(virt.dev());
                    }
                }
                Some(FingerCmd::Click(b)) => fingers.click_now(b),
                // Steam saw it pressed there itself.
                Some(FingerCmd::Guide(_)) if by_ext && out.buttons.steams() => {}
                Some(FingerCmd::Guide(with_a)) if script.is_empty() => {
                    // As the Ally's driver does it for Steam.
                    let (g, a) = (KeyCode::BTN_MODE, KeyCode::BTN_SOUTH);
                    let steps: &[(KeyCode, bool)] = if with_a { &[(g, true), (a, true), (a, false), (g, false)] } else { &[(g, true), (g, false)] };
                    let now = tokio::time::Instant::now();
                    script.extend(steps.iter().enumerate().map(|(i, (k, d))| (now + Duration::from_millis(80 * i as u64), *k, *d)));
                }
                Some(FingerCmd::Guide(_)) => {}
                Some(FingerCmd::Lend(away)) => {
                    if away == lent {
                        continue;
                    }
                    lent = away;
                    crate::sonypad::LENT.store(away, Ordering::SeqCst);
                    regrab = false;
                    if away {
                        out.rest(virt.dev());
                        fingers.lift_all();
                        if let Some(s) = src.as_mut()
                            && let Err(e) = s.stream.device_mut().ungrab()
                        {
                            log::warn!("pad: lending it: {e}");
                        }
                    } else {
                        // Whatever was held when it went is long let go.
                        (stick, hat, trig, guide_down) = (StickDirs::default(), (0, 0), [false; 2], false);
                        regrab = src.as_mut().is_some_and(|s| s.stream.device_mut().grab().is_err());
                        if regrab {
                            log::warn!("pad: not given back yet");
                        }
                    }
                }
                Some(FingerCmd::Buttons(map)) => {
                    let acts = out.buttons.set(map);
                    gyro::WANTED.store(out.buttons.gyro(), Ordering::SeqCst);
                    if out.buttons.rings() {
                        fingers.ring_ready();
                    }
                    out.act(virt.dev(), acts);
                }
                Some(FingerCmd::Ring(setup, words)) => {
                    // Closed before it was there.
                    if let Some(at) = out.buttons.pointed() {
                        fingers.ring_open(&setup, words);
                        fingers.ring_point(at);
                        pointed = Some(at);
                    }
                }
                Some(FingerCmd::Raise) => {
                    if fingers.shown() {
                        raise_at = Some(tokio::time::Instant::now() + Duration::from_millis(120));
                    }
                }
                Some(FingerCmd::Ui(open)) => {
                    ui = open;
                    if open && fingers.shown() {
                        raise_at = Some(tokio::time::Instant::now() + Duration::from_millis(150));
                    }
                }
            },
            // A button held long enough, or not pressed again in time.
            _ = async { tokio::time::sleep_until(out.buttons.due().unwrap().into()).await }, if out.buttons.due().is_some() => {
                let acts = out.buttons.tick(std::time::Instant::now());
                out.act(virt.dev(), acts);
            }
            _ = async { tokio::time::sleep_until(script[0].0).await }, if !script.is_empty() => {
                if let Some((_, k, down)) = script.pop_front() {
                    let _ = virt.dev().map(|d| d.emit(&[InputEvent::new(EventType::KEY.0, k.0, down as i32)]));
                }
            }
            _ = async { tokio::time::sleep_until(raise_at.unwrap()).await }, if raise_at.is_some() => {
                raise_at = None;
                fingers.raise();
            }
            _ = frame.tick(), if out.buttons.moves() || fingers.moving() && fingers_ok(h.held.load(Ordering::SeqCst), ui, guide_down) => {
                let now = std::time::Instant::now();
                let dt = (now - last_frame).as_secs_f32().min(0.05);
                last_frame = now;
                if fingers.moving() && fingers_ok(h.held.load(Ordering::SeqCst), ui, guide_down) {
                    fingers.tick(dt);
                    aim(&mut fingers, &h);
                }
                // A game's pointer, by a stick.
                fingers.shift(out.buttons.moved(dt));
            }
            _ = async { tokio::time::sleep_until(fingers.idle_till().unwrap().into()).await }, if fingers.idle_till().is_some() => fingers.pads_idle(),
            _ = settings.tick(), if fingers.active() => fingers.reload(),
            ev = async { paddles.as_mut().unwrap().next_event().await }, if paddles.is_some() => {
                match ev {
                    Ok(ev) => {
                        if let EventSummary::Key(_, k, v) = ev.destructure()
                            && v != 2
                            && let Some(b) = match k {
                                KeyCode::KEY_F14 => Some(Btn::Paddle1),
                                KeyCode::KEY_F15 => Some(Btn::Paddle2),
                                _ => None,
                            }
                        {
                            paddle = Some((b, v == 1, false));
                        }
                    }
                    Err(e) => {
                        log::warn!("paddles gone: {e}");
                        paddles = None;
                    }
                }
            }
            _ = rescan.tick(), if src.is_none() || paddles.is_none() || regrab => {
                if regrab {
                    regrab = src.as_mut().is_some_and(|s| s.stream.device_mut().grab().is_err());
                }
                if src.is_none() && !lent {
                    src = find_source();
                    if src.is_some() {
                        virt.ensure();
                    }
                }
                if paddles.is_none() {
                    paddles = find_paddles();
                }
            }
        } }
        if let Some((b, down, ext)) = paddle {
            log::info!("paddle {b:?} {}", if down { "down" } else { "up" });
            let free = !h.held.load(Ordering::SeqCst) && desk.is_none();
            if down && ext && (lent || free && out.buttons.steams()) {
                // Steam does with it what it is told to.
                continue;
            }
            // Something else in this game: not the shell's then.
            let games = free && !lent;
            if out.buttons.holds(b) || (down && games && out.buttons.maps(b)) {
                used();
                let acts = out.buttons.press(b, down);
                out.act(virt.dev(), acts);
            } else {
                let _ = tx.send(Event::Button(b, down)).await;
            }
        }
        let Some((ev, ext)) = got else { continue };
        // Whichever was pressed or tilted last is the pad: the other one's
        // sticks, trembling about the middle, would pull at its.
        let takes = match ev.destructure() {
            EventSummary::Key(_, _, v) => v == 1,
            EventSummary::AbsoluteAxis(_, a, v) => {
                let was = axes[ext as usize].insert(a.0, v).unwrap_or(0);
                tilted(a.0, v) && !tilted(a.0, was)
            }
            _ => false,
        };
        if takes && ext != by_ext {
            by_ext = ext;
            log::info!("the pad now: {}", if ext { "the one beside" } else { "the built-in" });
            let (new, old) = (&axes[ext as usize], &axes[!ext as usize]);
            for a in (0..8).chain(16..18) {
                let v = new.get(&a).copied().unwrap_or(0);
                if v != old.get(&a).copied().unwrap_or(0) {
                    told.push_back(InputEvent::new(EventType::ABSOLUTE.0, a, v));
                }
            }
        }
        if ev.event_type() == EventType::ABSOLUTE && ext != by_ext {
            continue;
        }
        // Steam reads that one too, and gives the program a copy.
        let steams = ext && out.buttons.steams();
        // Not ours to hear now.
        if lent {
            continue;
        }
        let held = h.held.load(Ordering::SeqCst);
        // Steam goes by it in this window: neither keys nor the pointer.
        let ev = if ext && !held && out.buttons.steam_ui() {
            match ev.destructure() {
                EventSummary::Key(_, k, v) if v != 0 && !matches!(btn_of(k), Some(Btn::Guide | Btn::Quick | Btn::Center)) => continue,
                EventSummary::AbsoluteAxis(_, a, _) => InputEvent::new(EventType::ABSOLUTE.0, a.0, 0),
                _ => ev,
            }
        } else {
            ev
        };
        match ev.destructure() {
            EventSummary::Key(_, k, v) if v != 2 => {
                used();
                let down = v == 1;
                let b = btn_of(k);
                if b == Some(Btn::Guide) {
                    guide_down = down;
                }
                if b == Some(Btn::Guide) && down {
                    // Guide: the shell has the pad until it gives it back.
                    h.held.store(true, Ordering::SeqCst);
                    out.rest(virt.dev());
                    was_held = true;
                }
                let held = h.held.load(Ordering::SeqCst);
                // PC layout: keys instead (a finger's bumper still touches).
                if desk.is_some() && !held {
                    if fingers.button(k, down) {
                        continue;
                    }
                    if k == KeyCode::BTN_THUMBR {
                        fingers.click(KeyCode::BTN_MIDDLE, down);
                        continue;
                    }
                    if let Some(ks) = desk_keys(k) {
                        press(&mut out.keys, ks, down);
                        desk_held.retain(|x| *x != ks);
                        if down {
                            desk_held.push(ks);
                        }
                        continue;
                    }
                }
                // A finger's bumper touches instead.
                if fingers_ok(held, ui, guide_down) && fingers.button(k, down) {
                    continue;
                }
                if let Some(b) = b
                    && (held || matches!(b, Btn::Guide | Btn::Quick | Btn::Center))
                {
                    let _ = tx.send(Event::Button(b, down)).await;
                }
                if let Some(b) = b.filter(|_| forwarded(k)) {
                    // Presses only while programs have the pad; a
                    // release always, if they saw the press.
                    if (down && !held && desk.is_none() && !steams) || (!down && out.buttons.holds(b)) {
                        let acts = out.buttons.press(b, down);
                        out.act(virt.dev(), acts);
                    }
                } else if b.is_none() {
                    log::debug!("pad: key {k:?} {v}");
                }
            }
            EventSummary::AbsoluteAxis(_, a, v) => {
                let nv = v;
                // Moved for real, not a stick's drift.
                if tilted(a.0, nv) {
                    used();
                }
                // Over the shell's own screens the lower triggers stay its.
                let trigger = matches!(a, AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_RZ);
                if desk.is_some() && !held && match a {
                    // PC layout: d-pad arrows, RT left click, LT right click.
                    AbsoluteAxisCode::ABS_HAT0X | AbsoluteAxisCode::ABS_HAT0Y => {
                        let (old, neg, pos) = if a == AbsoluteAxisCode::ABS_HAT0X {
                            let o = hat.0; hat.0 = nv; (o, KeyCode::KEY_LEFT, KeyCode::KEY_RIGHT)
                        } else {
                            let o = hat.1; hat.1 = nv; (o, KeyCode::KEY_UP, KeyCode::KEY_DOWN)
                        };
                        let of = |x: i32| if x < 0 { Some(neg) } else if x > 0 { Some(pos) } else { None };
                        if of(old) != of(nv) {
                            if let Some(k) = of(old) { press(&mut out.keys, &[k], false); }
                            if let Some(k) = of(nv) { press(&mut out.keys, &[k], true); }
                        }
                        true
                    }
                    // A finger's own trigger (magnifier, menu) first.
                    AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_RZ if fingers.axis(a, nv) => true,
                    AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_RZ => {
                        let i = (a == AbsoluteAxisCode::ABS_RZ) as usize;
                        let on = if desk_clicks[i] { nv > 64 } else { nv > 160 };
                        if on != desk_clicks[i] {
                            desk_clicks[i] = on;
                            fingers.click(if i == 1 { KeyCode::BTN_LEFT } else { KeyCode::BTN_RIGHT }, on);
                        }
                        true
                    }
                    _ => false,
                } {
                } else if fingers_ok(held, ui, guide_down) && !(held && trigger) && {
                    // A finger's stick: not the games'. Movement time
                    // counts from when it starts, not from the last stop.
                    let was = fingers.moving();
                    let took = fingers.axis(a, nv);
                    if took && !was && fingers.moving() {
                        last_frame = std::time::Instant::now();
                    }
                    took
                } {
                } else if held {
                    // The shell's UI: left stick and d-pad as buttons.
                    match a {
                        AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y => {
                            let f = nv as f32 / 32767.0;
                            if a == AbsoluteAxisCode::ABS_X { stick.x = f } else { stick.y = f }
                            if let Some((before, now)) = stick.update() {
                                if let Some(b) = before { let _ = tx.send(Event::Button(b, false)).await; }
                                if let Some(b) = now { let _ = tx.send(Event::Button(b, true)).await; }
                            }
                        }
                        AbsoluteAxisCode::ABS_HAT0X | AbsoluteAxisCode::ABS_HAT0Y => {
                            let (old, new) = if a == AbsoluteAxisCode::ABS_HAT0X {
                                let o = hat.0; hat.0 = nv; ((o, Btn::Left, Btn::Right), nv)
                            } else {
                                let o = hat.1; hat.1 = nv; ((o, Btn::Up, Btn::Down), nv)
                            };
                            let (o, neg, pos) = old;
                            let of = |x: i32| if x < 0 { Some(neg) } else if x > 0 { Some(pos) } else { None };
                            if of(o) != of(new) {
                                if let Some(b) = of(o) { let _ = tx.send(Event::Button(b, false)).await; }
                                if let Some(b) = of(new) { let _ = tx.send(Event::Button(b, true)).await; }
                            }
                        }
                        // Lower triggers as buttons, with some give.
                        AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_RZ => {
                            let i = (a == AbsoluteAxisCode::ABS_RZ) as usize;
                            let on = if trig[i] { nv > 64 } else { nv > 160 };
                            if on != trig[i] {
                                trig[i] = on;
                                let b = if i == 0 { Btn::L2 } else { Btn::R2 };
                                let _ = tx.send(Event::Button(b, on)).await;
                            }
                        }
                        _ => {}
                    }
                } else {
                    // Keep the shell's view current for when it takes over.
                    match a {
                        AbsoluteAxisCode::ABS_X => stick.x = nv as f32 / 32767.0,
                        AbsoluteAxisCode::ABS_Y => stick.y = nv as f32 / 32767.0,
                        AbsoluteAxisCode::ABS_HAT0X => hat.0 = nv,
                        AbsoluteAxisCode::ABS_HAT0Y => hat.1 = nv,
                        AbsoluteAxisCode::ABS_Z => trig[0] = nv > 160,
                        AbsoluteAxisCode::ABS_RZ => trig[1] = nv > 160,
                        _ => {}
                    }
                    stick.dir = None;
                    if desk.is_some() {
                        // PC layout: nothing reaches games.
                        continue;
                    }
                    let nv = if steams { 0 } else { nv };
                    let acts = match a {
                        AbsoluteAxisCode::ABS_HAT0X => out.buttons.hat(0, nv),
                        AbsoluteAxisCode::ABS_HAT0Y => out.buttons.hat(1, nv),
                        AbsoluteAxisCode::ABS_Z => out.buttons.trigger(0, nv),
                        AbsoluteAxisCode::ABS_RZ => out.buttons.trigger(1, nv),
                        _ => match STICKS.iter().position(|s| *s == a) {
                            Some(i) => {
                                let was = out.buttons.moves();
                                let acts = out.buttons.stick(i, nv);
                                if !was && out.buttons.moves() && !fingers.moving() {
                                    last_frame = std::time::Instant::now();
                                }
                                acts
                            }
                            None => Vec::new(),
                        },
                    };
                    out.act(virt.dev(), acts);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_only_without_the_driver() {
        assert!(plain_id("ASUSTeK Computer Inc. N-KEY Device", PLAIN));
        assert!(!plain_id("ASUS ROG Ally X Gamepad", PLAIN));
        assert!(!plain_id("Microsoft X-Box 360 pad", (0x045e, 0x028e)));
    }

    #[test]
    fn numbered_buttons() {
        let b = |n: u16| btn_of(plain_key(KeyCode(0x130 + n)));
        let all: Vec<_> = (0..11).map(b).collect();
        let want = [Btn::A, Btn::B, Btn::X, Btn::Y, Btn::L1, Btn::R1, Btn::Select, Btn::Start, Btn::L3, Btn::R3, Btn::Guide];
        assert_eq!(all, want.map(Some));
        assert!((11..14).all(|n| b(n).is_none()));
        assert_eq!(plain_key(KeyCode::KEY_F16), KeyCode::KEY_F16);
    }

    #[test]
    fn pads_hidden_with_and_without_a_built_in_one() {
        let bare = with_pads(String::new(), &hidden_pads(None));
        assert!(bare.starts_with("0x28de/0x11ff,0x28de/0x1302,0x28de/0x1303,") && bare.contains("0x054c/0x0ce6"), "{bare}");
        // Found later: added; what the user has there stays, nothing twice.
        let more = with_pads(format!("0x1/0x2,{bare}"), &hidden_pads(Some((0x0b05, 0x1b4c))));
        assert_eq!(more, format!("0x1/0x2,{bare},0x0b05/0x1b4c"));
    }

    #[test]
    fn a_held_stick_keeps_its_way_near_a_diagonal() {
        let mut s = StickDirs { x: 0.8, y: 0.1, dir: None };
        assert_eq!(s.update(), Some((None, Some(Btn::Right))));
        // Wobbling about the diagonal: still right.
        for (x, y) in [(0.7, 0.75), (0.75, 0.7), (0.65, 0.8)] {
            (s.x, s.y) = (x, y);
            assert_eq!(s.update(), None);
        }
        (s.x, s.y) = (0.3, 0.9);
        assert_eq!(s.update(), Some((Some(Btn::Right), Some(Btn::Down))));
        (s.x, s.y) = (0.1, 0.1);
        assert_eq!(s.update(), Some((Some(Btn::Down), None)));
    }
}
