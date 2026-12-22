//! What the control panel shows and does: sound, brightness, Wi-Fi,
//! Bluetooth. Two threads, so sliders never wait for the network; both
//! work only while the panel is open.

use crate::config::{self, Config};
use crate::lenta::Lang;
use crate::{lights, screen};
use crate::lenta_net as net;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Brightness,
    Speaker,
    Mic,
}

/// Which list is unfolded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Wifi,
    Bluetooth,
    Output,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    /// SSID, address or sink name.
    pub id: String,
    pub name: String,
    pub note: String,
    /// In use now.
    pub on: bool,
    /// Wi-Fi signal, percent.
    pub signal: Option<u8>,
    /// Can be joined right away (known, or open).
    pub ready: bool,
}

/// 0..1 each; `None` = there is none. Sound with "muted".
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Levels {
    pub brightness: Option<f32>,
    pub speaker: Option<(f32, bool)>,
    pub mic: Option<(f32, bool)>,
    pub outputs: Vec<Row>,
    pub flips: Flips,
}

/// The small switches; `None` = there is no such thing here.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Flips {
    /// The screen's refresh rate, and is it the highest.
    pub hz: Option<(u32, bool)>,
    pub vrr: Option<bool>,
    pub lights: Option<bool>,
    pub saver: bool,
    /// The keyboard comes up by itself.
    pub keyboard: bool,
    /// Swipes from the edges.
    pub gestures: bool,
    /// Frame generation in the running game: on, how many for one.
    pub frames: Option<(bool, u32)>,
    /// The numbers over the running game; None: no such game.
    pub hud: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flip {
    Hz,
    Vrr,
    Lights,
    Saver,
    Keyboard,
    Gestures,
    Frames,
    Hud,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Net {
    /// On or off; `None` = no such thing here (or not known yet).
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    /// What it is connected to, if anything.
    pub wifi_to: String,
    pub bluetooth_to: String,
    pub networks: Vec<Row>,
    pub devices: Vec<Row>,
}

#[derive(Debug, Clone)]
pub enum Do {
    /// The panel opened or closed.
    Open(bool),
    /// This list is on screen (or none).
    Look(Option<List>),
    Set(Level, f32),
    Mute(Level, bool),
    Flip(Flip, bool),
    Wifi(bool),
    Bluetooth(bool),
    /// A row chosen: join, connect or disconnect, play there.
    Row(List, String),
}

#[derive(Debug, Clone)]
pub enum News {
    Levels(Levels),
    Net(Net),
    /// Something to say; `true` = it went wrong.
    Say(String, bool),
    /// The row worked on is done with.
    Done,
}

#[derive(Clone)]
pub struct Quick {
    levels: Sender<Do>,
    net: Sender<Do>,
}

impl Quick {
    /// `tell` gets the news, on the threads' own time.
    pub fn new(tell: impl Fn(News) + Send + Clone + 'static) -> std::io::Result<Quick> {
        let (levels, rx) = channel();
        let t = tell.clone();
        std::thread::Builder::new().name("quick-levels".into()).spawn(move || levels_loop(rx, t))?;
        let (net, rx) = channel();
        std::thread::Builder::new().name("quick-net".into()).spawn(move || net_loop(rx, tell))?;
        Ok(Quick { levels, net })
    }

    pub fn send(&self, d: Do) {
        match d {
            Do::Open(_) => {
                let _ = self.levels.send(d.clone());
                let _ = self.net.send(d);
            }
            Do::Set(..) | Do::Mute(..) | Do::Flip(..) | Do::Row(List::Output, _) => {
                let _ = self.levels.send(d);
            }
            _ => {
                let _ = self.net.send(d);
            }
        }
    }
}

/// Wait for something to do: for ever when the panel is closed, else till
/// `until`; then take everything that has come. `None` = the end.
fn batch(rx: &Receiver<Do>, open: bool, wait: Duration) -> Option<Vec<Do>> {
    let first = if open {
        match rx.recv_timeout(wait) {
            Ok(d) => Some(d),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return None,
        }
    } else {
        Some(rx.recv().ok()?)
    };
    let mut all: Vec<Do> = first.into_iter().collect();
    all.extend(rx.try_iter());
    Some(all)
}

// ------------------------------------------------------ sound, brightness

const SPEAKER: &str = "@DEFAULT_AUDIO_SINK@";
const MIC: &str = "@DEFAULT_AUDIO_SOURCE@";

/// "Volume: 0.45 [MUTED]"
fn volume(text: &str) -> Option<(f32, bool)> {
    let v = text.trim().strip_prefix("Volume:")?;
    Some((v.split_whitespace().next()?.parse().ok()?, v.contains("[MUTED]")))
}

/// The backlight of a panel that is there: laptops with two graphics cards
/// also have one that does nothing.
fn backlight() -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir("/sys/class/backlight").ok()?.flatten().map(|e| e.path()).collect();
    all.sort();
    let live = all.iter().find(|p| std::fs::read_to_string(p.join("device/status")).is_ok_and(|s| s.trim() == "connected"));
    live.or(all.first()).cloned()
}

fn number(p: PathBuf) -> Option<f32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

fn outputs() -> Vec<Row> {
    crate::outs::rows()
}

/// Of the device's own screen.
pub fn brightness() -> Option<f32> {
    let b = backlight()?;
    Some(number(b.join("brightness"))? / number(b.join("max_brightness"))?.max(1.0))
}

/// The screen the panel is on: the device's own, or a monitor asked by its
/// cable. That is slow, and is done once each time the panel opens.
#[derive(Default)]
pub enum Light {
    #[default]
    Unknown,
    Own,
    Cable(crate::ddc::Monitor),
    /// It cannot be told.
    None(String),
}

/// Shared by the panel and the dock: they are to see each other's.
pub static LIGHT: std::sync::Mutex<Light> = std::sync::Mutex::new(Light::Unknown);

impl Light {
    /// It may have been changed by the monitor's own buttons.
    pub fn forget(&mut self) {
        *self = Light::Unknown;
    }

    /// `own`: does that name go for a panel built in?
    fn own(name: &str) -> bool {
        ["eDP", "LVDS", "DSI"].iter().any(|p| name.starts_with(p))
    }

    /// The monitor in focus.
    fn look(&mut self) {
        let mons = screen::monitors();
        match mons.iter().find(|m| m.focused).or(mons.first()) {
            Some(m) => self.look_at(&m.name),
            None => *self = Light::Own,
        }
    }

    pub fn look_at(&mut self, name: &str) {
        let same = match self {
            Light::Unknown => false,
            Light::Own => Self::own(name),
            Light::Cable(c) => c.name == name,
            Light::None(n) => n == name,
        };
        if same {
            return;
        }
        *self = if Self::own(name) {
            Light::Own
        } else {
            match crate::ddc::Monitor::open(name) {
                Ok(c) => Light::Cable(c),
                Err(e) => {
                    log::info!("brightness of {name}: {e:#}");
                    Light::None(name.to_owned())
                }
            }
        };
    }

    pub fn level(&self) -> Option<f32> {
        match self {
            Light::Own => brightness(),
            Light::Cable(c) => Some(c.level()),
            _ => None,
        }
    }

    pub fn set(&mut self, v: f32) -> (bool, String) {
        match self {
            Light::Cable(c) => match c.set(v.clamp(0.0, 1.0)) {
                Ok(()) => (true, String::new()),
                Err(e) => {
                    log::warn!("brightness of {}: {e:#}", c.name);
                    (false, "Монитор не принял яркость".into())
                }
            },
            _ => set_level(Level::Brightness, v),
        }
    }
}

fn flips() -> Flips {
    let (cfg, saver) = (Config::load(), crate::saver::on());
    let mons = screen::monitors();
    let m = mons.iter().find(|m| m.focused).or(mons.first());
    Flips {
        hz: m.filter(|m| m.rates.len() > 1).map(|m| (m.hz.round() as u32, (m.hz - m.rates[0]).abs() < 0.5)),
        vrr: m.map(|_| screen::vrr() > 0),
        lights: lights::find().map(|_| lights::wanted(&cfg, saver) != lights::Want::Dark),
        saver,
        keyboard: cfg.osk_auto,
        gestures: cfg.gestures,
        frames: crate::frames::now(),
        hud: crate::hud::here().map(|h| crate::hud::on(&cfg, Some(&h))),
    }
}

/// One of the small switches; what went wrong, if it did.
fn flip(f: Flip, on: bool) -> Result<(), String> {
    let (cfg, saver) = (Config::load(), crate::saver::on());
    let done = match f {
        Flip::Saver => crate::saver::set(on).map_err(Into::into),
        Flip::Keyboard => config::set("osk_auto", toml_edit::value(on)),
        Flip::Gestures => config::set("gestures", toml_edit::value(on)),
        Flip::Frames => return crate::frames::run(on),
        Flip::Hud => crate::hud::flip(Some(on)),
        Flip::Vrr => config::set("vrr", toml_edit::value(if on { "full" } else { "off" })),
        Flip::Hz if saver && cfg.saver_hz => return Err("Частоту сейчас держит экономия".into()),
        Flip::Hz => {
            let mons = screen::monitors();
            let Some(m) = mons.iter().find(|m| m.focused).or(mons.first()) else { return Ok(()) };
            match if on { m.rates.first().copied() } else { m.low() } {
                Some(hz) => config::set_hz(&m.id, Some(hz)),
                None => Ok(()),
            }
        }
        Flip::Lights if saver && cfg.saver_lights => return Err("Подсветку погасила экономия".into()),
        // On again: the colour chosen last, or the device's own.
        Flip::Lights => {
            let back = if cfg.lights_was.is_empty() { "" } else { "color" };
            let was = config::set("lights_was", toml_edit::value(if on { "" } else { cfg.lights.trim_start_matches("off") }));
            was.and_then(|()| config::set("lights", toml_edit::value(if on { back } else { "off" })))
        }
    };
    done.map_err(|e| format!("{e:#}"))
}

/// How loud, and whether muted.
pub fn sound(l: Level) -> Option<(f32, bool)> {
    volume(&net::run("wpctl", &["get-volume", if l == Level::Mic { MIC } else { SPEAKER }]))
}

pub fn mute(l: Level, on: bool) -> (bool, String) {
    net::act("wpctl", &["set-mute", if l == Level::Mic { MIC } else { SPEAKER }, if on { "1" } else { "0" }], 3)
}

/// When the panel last changed the sound: what is heard of it is its own.
static SET: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub fn just_set() -> bool {
    SET.lock().is_ok_and(|s| s.is_some_and(|t| t.elapsed() < Duration::from_millis(600)))
}

fn mark_set() {
    if let Ok(mut s) = SET.lock() {
        *s = Some(Instant::now());
    }
}

fn levels(old: &Levels, light: Option<f32>, with_outputs: bool) -> Levels {
    Levels {
        brightness: light,
        speaker: sound(Level::Speaker),
        mic: sound(Level::Mic),
        outputs: if with_outputs { outputs() } else { old.outputs.clone() },
        flips: flips(),
    }
}

pub fn set_level(l: Level, v: f32) -> (bool, String) {
    let v = v.max(0.0);
    let sound = |what| net::act("wpctl", &["set-volume", what, &format!("{v:.2}")], 3);
    match l {
        Level::Speaker => sound(SPEAKER),
        Level::Mic => sound(MIC),
        Level::Brightness => {
            let Some(b) = backlight() else { return (false, "нет подсветки".into()) };
            let max = number(b.join("max_brightness")).unwrap_or(0.0);
            // Never quite black: there would be nothing to see it back by.
            let raw = (max * v.clamp(0.01, 1.0)).round().max(1.0) as u32;
            let name = b.file_name().unwrap_or_default().to_string_lossy().into_owned();
            net::act(
                "busctl",
                &[
                    "call",
                    "org.freedesktop.login1",
                    "/org/freedesktop/login1/session/auto",
                    "org.freedesktop.login1.Session",
                    "SetBrightness",
                    "ssu",
                    "backlight",
                    &name,
                    &raw.to_string(),
                ],
                3,
            )
        }
    }
}

/// Only the last value of each slider matters.
fn latest(all: Vec<Do>) -> Vec<Do> {
    let mut out: Vec<Do> = Vec::new();
    for d in all {
        if let Do::Set(l, _) = d {
            out.retain(|o| !matches!(o, Do::Set(m, _) if *m == l));
        }
        out.push(d);
    }
    out
}

fn levels_loop(rx: Receiver<Do>, tell: impl Fn(News)) {
    let mut open = false;
    let mut now = Levels::default();
    let mut outputs_at: Option<Instant> = None;
    let mut was = None;
    while let Some(all) = batch(&rx, open, Duration::from_millis(1000)) {
        for d in latest(all) {
            let (ok, msg) = match d {
                Do::Open(o) => {
                    open = o;
                    outputs_at = None;
                    LIGHT.lock().unwrap_or_else(|e| e.into_inner()).forget();
                    continue;
                }
                Do::Set(Level::Brightness, v) => {
                    let mut light = LIGHT.lock().unwrap_or_else(|e| e.into_inner());
                    light.look();
                    light.set(v)
                }
                Do::Set(l, v) => {
                    mark_set();
                    let done = set_level(l, v.min(1.0));
                    mark_set();
                    done
                }
                Do::Mute(l, m) => {
                    mark_set();
                    mute(l, m)
                }
                Do::Flip(f, on) => match flip(f, on) {
                    Ok(()) => continue,
                    Err(e) => (false, e),
                },
                Do::Row(List::Output, id) => {
                    outputs_at = None;
                    let r = net::act("pactl", &["set-default-sink", &id], 5);
                    tell(News::Done);
                    r
                }
                _ => continue,
            };
            if !ok {
                tell(News::Say(if msg.is_empty() { "Не получилось".into() } else { msg }, true));
            }
        }
        if open {
            let with = outputs_at.is_none_or(|t| t.elapsed() > Duration::from_secs(4));
            if with {
                outputs_at = Some(Instant::now());
            }
            // The rest does not wait for the monitor to answer.
            let mut light = LIGHT.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*light, Light::Unknown) {
                now = levels(&now, None, with);
                now.brightness = now.brightness.or(was);
                tell(News::Levels(now.clone()));
            }
            light.look();
            let own = light.level();
            drop(light);
            now = levels(&now, own, with);
            was = now.brightness;
            tell(News::Levels(now.clone()));
        }
    }
}

// ------------------------------------------------------ the network

fn network_rows() -> Vec<Row> {
    let saved = net::saved_wifi();
    net::networks()
        .into_iter()
        .map(|n| {
            let known = saved.contains(&n.ssid);
            let note = match (n.active, known, n.security.is_empty()) {
                (true, ..) => "Подключено",
                (_, true, _) => "Сохранена",
                (_, _, true) => "Открытая",
                _ => "Новая, с паролем",
            };
            Row {
                id: n.ssid.clone(),
                name: n.ssid,
                note: note.into(),
                on: n.active,
                signal: Some(n.signal.clamp(0, 100) as u8),
                ready: known || n.security.is_empty(),
            }
        })
        .collect()
}

fn device_rows() -> Vec<Row> {
    let mut rows: Vec<Row> = net::bt_list(Some("Paired"))
        .into_iter()
        .map(|(mac, name)| {
            let info = net::bt_info(&mac);
            let on = net::get(&info, "Connected") == Some("yes");
            let mut note = if on { "Подключено" } else { "Не подключено" }.to_owned();
            if let Some(b) = net::battery(&info) {
                note += &format!(" · {b}");
            }
            Row { name: net::get(&info, "Alias").unwrap_or(&name).to_owned(), id: mac, note, on, signal: None, ready: true }
        })
        .collect();
    rows.sort_by_key(|r| (!r.on, r.name.to_lowercase()));
    rows
}

fn gather(old: &Net, look: Option<List>) -> Net {
    let wifi = net::have("nmcli").then(net::wifi_on);
    let bluetooth = net::have("bluetoothctl").then(net::bt_powered);
    let wifi_to = match wifi {
        Some(true) => net::wifi_dev().filter(|d| d.state == "connected").map(|d| d.conn).unwrap_or_default(),
        _ => String::new(),
    };
    let bluetooth_to = match bluetooth {
        Some(true) => {
            let on = net::bt_list(Some("Connected"));
            match on.len() {
                0 => String::new(),
                1 => on[0].1.clone(),
                n => format!("Устройств: {n}"),
            }
        }
        _ => String::new(),
    };
    Net {
        networks: match (wifi, look) {
            (Some(true), Some(List::Wifi)) => network_rows(),
            (Some(true), _) => old.networks.clone(),
            _ => Vec::new(),
        },
        devices: match (bluetooth, look) {
            (Some(true), Some(List::Bluetooth)) => device_rows(),
            (Some(true), _) => old.devices.clone(),
            _ => Vec::new(),
        },
        wifi,
        bluetooth,
        wifi_to,
        bluetooth_to,
    }
}

/// What an answer of the lenta pages says.
fn said(v: Option<Value>) -> Option<News> {
    let v = v?;
    if let Some(e) = v["error"].as_str() {
        return Some(News::Say(if e.is_empty() { "Не получилось".into() } else { e.to_owned() }, true));
    }
    v["toast"].as_str().map(|t| News::Say(t.to_owned(), false))
}

fn net_loop(rx: Receiver<Do>, tell: impl Fn(News) + Send + Clone + 'static) {
    let l = || Lang(true);
    let mut open = false;
    let mut look = None;
    let mut now = Net::default();
    while let Some(all) = batch(&rx, open, Duration::from_millis(2500)) {
        for d in all {
            let news = match d {
                Do::Open(o) => {
                    open = o;
                    look = None;
                    None
                }
                Do::Look(x) => {
                    look = x;
                    if x == Some(List::Wifi) {
                        // Takes seconds: the list fills in as they come.
                        std::thread::spawn(|| net::act("nmcli", &["dev", "wifi", "rescan"], 15));
                    }
                    None
                }
                Do::Wifi(on) => said(net::set(&l(), "", "wifi", &json!(on))),
                Do::Bluetooth(on) => said(net::set(&l(), "", "bt", &json!(on))),
                Do::Row(list, id) => {
                    // Joining can take a quarter of a minute: aside.
                    let connected = now.devices.iter().any(|r| r.id == id && r.on);
                    let tell = tell.clone();
                    std::thread::spawn(move || {
                        let v = match list {
                            List::Wifi => net::press(&l(), &format!("net:{id}"), "connect"),
                            _ => net::press(&l(), &format!("bt:{id}"), if connected { "bt_disconnect" } else { "bt_connect" }),
                        };
                        if let Some(n) = said(v) {
                            tell(n);
                        }
                        tell(News::Done);
                    });
                    None
                }
                _ => None,
            };
            if let Some(n) = news {
                tell(n);
            }
        }
        if open {
            now = gather(&now, look);
            tell(News::Net(now.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpctl_volume() {
        assert_eq!(volume("Volume: 0.45\n"), Some((0.45, false)));
        assert_eq!(volume("Volume: 1.00 [MUTED]\n"), Some((1.0, true)));
        assert_eq!(volume(""), None);
    }

    #[test]
    fn only_the_last_slider_value_is_set() {
        let got = latest(vec![
            Do::Set(Level::Speaker, 0.1),
            Do::Set(Level::Brightness, 0.5),
            Do::Set(Level::Speaker, 0.2),
            Do::Mute(Level::Speaker, true),
        ]);
        assert_eq!(got.len(), 3);
        assert!(matches!(got[1], Do::Set(Level::Speaker, v) if v == 0.2));
    }
}
