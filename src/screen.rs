//! How big things are on each monitor: its scale in Hyprland, apart for the
//! game and PC profiles, by itself from the screen's real size or as chosen.
//! Wayland programs follow it at once; X11 ones do not know monitors have
//! scales: they are told one for all (Xft.dpi), which they read at start.

use crate::config::Config;
use crate::hypr::{lua_str, request_blocking};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// Hyprland keeps scales in parts of this.
const PART: u64 = 120;

/// The least that must be left of a screen, logical px: by itself, and
/// when chosen by hand.
const ROOM: (f64, f64) = (1280.0, 720.0);
const LEAST: (f64, f64) = (960.0, 540.0);

/// Logical px an inch should hold on a screen with this diagonal (inches):
/// by how far away such screens are looked at. As lenta has it, but for
/// laptops: beside a monitor all on them looked a fifth too big.
pub fn per_inch(diag: f64) -> f64 {
    const AT: [(f64, f64); 10] = [
        (7.0, 190.0),
        (10.0, 160.0),
        (14.0, 150.0),
        (16.0, 140.0),
        (24.0, 108.0),
        (36.0, 108.0),
        (43.0, 80.0),
        (50.0, 32.0),
        (65.0, 27.0),
        (100.0, 18.0),
    ];
    if diag <= AT[0].0 {
        return AT[0].1;
    }
    for w in AT.windows(2) {
        let ((d0, p0), (d1, p1)) = (w[0], w[1]);
        if diag <= d1 {
            return p0 + (p1 - p0) * (diag - d0) / (d1 - d0);
        }
    }
    AT[AT.len() - 1].1
}

/// How much bigger the shell is by itself on the device's own screen of this
/// diagonal (inches): of the usual size it was hard to read on the ROG Ally's
/// 7, and half as big again was what its owner chose. A laptop's is as it was.
fn held(diag: Option<f64>) -> f32 {
    let d = diag.unwrap_or(16.0);
    (1.5 - 0.5 * (d - 8.0) / 5.0).clamp(1.0, 1.5) as f32
}

/// How much bigger the shell is in the game profile, by itself: looked at
/// from further away than a desk.
const GAME: f32 = 1.25;

/// The screen's size in mm as its EDID has it by the mode; Hyprland's is in
/// whole centimetres, and some makers round them badly.
fn exact(name: &str, told: (f64, f64)) -> (f64, f64) {
    type Known = HashMap<(String, u64, u64), (f64, f64)>;
    static KNOWN: std::sync::Mutex<Option<Known>> = std::sync::Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let key = (name.to_owned(), told.0 as u64, told.1 as u64);
    *known.get_or_insert_default().entry(key).or_insert_with(|| {
        let edid = std::fs::read_dir("/sys/class/drm").ok().and_then(|d| {
            let of = d.flatten().find(|e| e.file_name().to_string_lossy().split_once('-').is_some_and(|(_, port)| port == name))?;
            std::fs::read(of.path().join("edid")).ok()
        });
        edid.and_then(|e| edid_mm(&e, told)).unwrap_or(told)
    })
}

/// The first mode's picture size, if it is about what the monitor says of
/// itself (some put the shape there, or nothing).
fn edid_mm(edid: &[u8], told: (f64, f64)) -> Option<(f64, f64)> {
    let d = edid.get(54..72)?;
    let of = |low: u8, high: u8| (low as u32 | (high as u32) << 8) as f64;
    let mm = (of(d[12], d[14] >> 4), of(d[13], d[14] & 15));
    let near = |a: f64, b: f64| (a - b).abs() <= b * 0.06;
    (d[0] | d[1] != 0 && near(mm.0, told.0) && near(mm.1, told.1)).then_some(mm)
}

/// A monitor as Hyprland tells of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Mon {
    pub name: String,
    /// The same on whatever port it is.
    pub id: String,
    /// What people call it: the maker and the model.
    pub title: String,
    pub px: (u64, u64),
    mm: (f64, f64),
    pub hz: f64,
    /// The refresh rates it has at this size, the highest first.
    pub rates: Vec<f64>,
    pub scale: f64,
    at: (f64, f64),
    transform: i64,
    pub focused: bool,
    /// In the game profile.
    pub game: bool,
}

/// The maker's first word and the model, as far as it tells; else the port.
pub fn title(m: &Value) -> String {
    let word = |k: &str| m[k].as_str().unwrap_or_default().trim().to_owned();
    let (make, model) = (word("make"), word("model"));
    let make = make.split(' ').next().unwrap_or_default();
    let both = if model.starts_with(make) { model } else { format!("{make} {model}") };
    if both.trim().is_empty() { word("name") } else { both.trim().to_owned() }
}

impl Mon {
    fn read(m: &Value) -> Option<Mon> {
        if m["mirrorOf"].as_str().is_some_and(|s| s != "none") {
            return None;
        }
        let name = m["name"].as_str()?.to_owned();
        let id = m["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(&name).to_owned();
        let px = (m["width"].as_u64()?, m["height"].as_u64()?);
        let at = format!("{}x{}@", px.0, px.1);
        let modes = m["availableModes"].as_array().into_iter().flatten().filter_map(|m| m.as_str());
        Some(Mon {
            rates: rates(modes.filter_map(|m| m.strip_prefix(&at)?.trim_end_matches("Hz").parse().ok())),
            title: title(m),
            px: (px.0 > 0 && px.1 > 0).then_some(px)?,
            mm: exact(&name, (m["physicalWidth"].as_f64().unwrap_or(0.0), m["physicalHeight"].as_f64().unwrap_or(0.0))),
            hz: m["refreshRate"].as_f64().unwrap_or(60.0),
            scale: m["scale"].as_f64().unwrap_or(1.0),
            at: (m["x"].as_f64().unwrap_or(0.0), m["y"].as_f64().unwrap_or(0.0)),
            transform: m["transform"].as_i64().unwrap_or(0),
            game: crate::profile::of(&id) != "pc",
            name,
            focused: m["focused"].as_bool() == Some(true),
            id,
        })
    }

    /// Part of the device, not plugged in.
    pub fn built_in(&self) -> bool {
        ["eDP", "LVDS", "DSI"].iter().any(|p| self.name.starts_with(p))
    }

    /// The size of the shell's menus on it, before what suits it.
    pub fn menu_zoom(&self, cfg: &Config) -> f32 {
        self.menu_zoom_in(cfg, self.game)
    }

    /// The same in the game or the PC profile.
    pub fn menu_zoom_in(&self, cfg: &Config, game: bool) -> f32 {
        let own = if self.built_in() { cfg.ui_zoom.unwrap_or_else(|| held(self.diag())) } else { 1.0 };
        let pc = cfg.menu_zoom.get(&self.id).map_or(own, |z| *z as f32);
        if !game {
            return pc;
        }
        cfg.menu_zoom_game.get(&self.id).map_or((pc * self.grown(true)).min(2.0).max(pc), |z| *z as f32)
    }

    /// How much bigger all of the shell is for the game profile. A handheld
    /// is held as close in both, and has its own (`held`).
    fn grown(&self, game: bool) -> f32 {
        if game && !(self.built_in() && held(self.diag()) > 1.0) { GAME } else { 1.0 }
    }

    /// The shell's zoom for its panel, apps menu and windows here.
    pub fn menu(&self, cfg: &Config) -> f32 {
        let zoom = self.menu_zoom(cfg);
        // Never too small by itself; the user may want it.
        let least = (zoom as f64 * crate::config::LEAST).clamp(0.4, crate::config::LEAST);
        cfg.scale_by(zoom, least, (self.px.0 as f64, self.px.1 as f64), self.scale, self.mm)
    }

    /// The zoom here of a part of the shell (config::SIZED), before its own
    /// size; "": of one that has none.
    pub fn ui(&self, cfg: &Config, part: &str) -> f32 {
        if cfg.as_screen(part) { self.menu(cfg) } else {
            let zoom = cfg.ui_zoom.unwrap_or_else(|| if self.built_in() { held(self.diag()) } else { 1.0 });
            cfg.scale_by(zoom * self.grown(self.game), crate::config::LEAST, (self.px.0 as f64, self.px.1 as f64), self.scale, self.mm)
        }
    }

    /// The keyboard here: its width, middle and gap below, of the screen.
    pub fn osk(&self, cfg: &Config) -> [f32; 3] {
        let [w, x, y] = match cfg.osk_on.get(&self.id) {
            Some(v) => v.map(|x| x as f32),
            None if self.built_in() => [cfg.osk_width, cfg.osk_x, cfg.osk_y],
            None => return self.osk_default(),
        };
        [self.osk_grown(w), x, y]
    }

    /// Kept as wide as in the PC profile.
    fn osk_grown(&self, w: f32) -> f32 {
        (w * self.grown(self.game)).min(1.0).max(w)
    }

    /// As wide as a handheld's whole screen: on a big one a part of it.
    pub fn osk_default(&self) -> [f32; 3] {
        let d = Config::default();
        let ui = d.scale_by(1.0, crate::config::LEAST, (self.px.0 as f64, self.px.1 as f64), self.scale, self.mm);
        let w = 1100.0 * ui / self.logical().0.max(1.0) as f32;
        [self.osk_grown(if self.built_in() { d.osk_width } else { w.clamp(0.3, d.osk_width) }), d.osk_x, d.osk_y]
    }

    pub fn set_osk(&self, [w, x, y]: [f32; 3]) -> anyhow::Result<()> {
        // As it was in the PC profile, if it only moved (at the screen's
        // width it cannot be told back from what is seen).
        let cfg = Config::load();
        let kept = cfg.osk_on.get(&self.id).map_or(cfg.osk_width, |v| v[0] as f32);
        let w = if (self.osk_grown(kept) - w).abs() < 0.002 { kept } else { w / self.grown(self.game) };
        let at = [w, x, y];
        if !self.built_in() || Config::load().osk_on.contains_key(&self.id) {
            return crate::config::set_osk_on(&self.id, at.map(|x| x as f64));
        }
        for (k, v) in ["osk_width", "osk_x", "osk_y"].into_iter().zip(at) {
            crate::config::set(k, toml_edit::value(((v * 1000.0).round() / 1000.0) as f64))?;
        }
        Ok(())
    }

    /// How wide and tall it stands: in logical px, and in mm (as well as it
    /// tells, else as an ordinary screen of so many px).
    fn logical(&self) -> (f64, f64) {
        self.turned((self.px.0 as f64 / self.scale, self.px.1 as f64 / self.scale))
    }

    pub fn glass(&self) -> (f64, f64) {
        self.turned(if self.diag().is_some() { self.mm } else { (self.px.0 as f64 * 0.265, self.px.1 as f64 * 0.265) })
    }

    fn turned(&self, s: (f64, f64)) -> (f64, f64) {
        if self.transform % 2 == 1 { (s.1, s.0) } else { s }
    }

    /// On which side of `base` it is.
    pub fn side(&self, base: &Mon) -> &'static str {
        let ((w, h), (bw, bh)) = (self.logical(), base.logical());
        let near = 1.0;
        if self.at.0 + near >= base.at.0 + bw {
            "right"
        } else if self.at.0 + w <= base.at.0 + near {
            "left"
        } else if self.at.1 + h <= base.at.1 + near {
            "above"
        } else if self.at.1 + near >= base.at.1 + bh {
            "below"
        } else {
            // One over another.
            ""
        }
    }

    /// Inches across, if it tells the truth.
    pub fn diag(&self) -> Option<f64> {
        let d = self.mm.0.hypot(self.mm.1) / 25.4;
        // TVs often put their shape there (160 × 90 mm).
        (d > if self.built_in() { 3.0 } else { 10.0 }).then_some(d)
    }

    /// The scales it can have: a whole number of logical px both ways.
    fn fit(&self, least: (f64, f64)) -> Vec<f64> {
        let (w, h) = (self.px.0 * PART, self.px.1 * PART);
        let long = (self.px.0.max(self.px.1) as f64, self.px.0.min(self.px.1) as f64);
        let most = (long.0 / least.0).min(long.1 / least.1).max(1.0);
        (PART..=PART * 4)
            .filter(|n| w % n == 0 && h % n == 0)
            .map(|n| n as f64 / PART as f64)
            .filter(|s| *s <= most + 0.001)
            .collect()
    }

    pub fn choices(&self) -> Vec<f64> {
        self.fit(LEAST)
    }

    /// What suits it.
    pub fn auto(&self) -> f64 {
        let want = match self.diag() {
            Some(d) => (self.px.0 as f64).hypot(self.px.1 as f64) / d / per_inch(d),
            None => (self.px.0.max(self.px.1) as f64 / 1920.0).floor(),
        };
        nearest(&self.fit(ROOM), want)
    }

    /// As set for this profile, or by itself.
    pub fn wanted(&self, cfg: &Config, pc: bool) -> f64 {
        match self.chosen(cfg, pc) {
            Some(s) => nearest(&self.choices(), s),
            None => self.auto(),
        }
    }

    pub fn chosen(&self, cfg: &Config, pc: bool) -> Option<f64> {
        let map = if pc { &cfg.scale_pc } else { &cfg.scale_game };
        map.get(&self.id).copied().filter(|s| s.is_finite() && *s > 0.0)
    }

    /// The lowest rate that is still smooth.
    pub fn low(&self) -> Option<f64> {
        self.rates.iter().copied().rfind(|r| *r > 59.0)
    }

    /// The refresh rate to have; `None`: whatever it is. `ours`: it was
    /// changed here, so it is here that it goes back.
    fn rate(&self, cfg: &Config, saver: bool, ours: bool) -> Option<f64> {
        if saver && cfg.saver_hz && self.built_in() {
            return self.low();
        }
        let near = |want: f64| self.rates.iter().copied().find(|r| (r - want).abs() < 0.6);
        match cfg.hz.get(&self.id) {
            Some(h) => near(*h),
            None => self.rates.first().copied().filter(|_| ours),
        }
    }

    /// Where Hyprland is to put it. The first screen is at the corner, the
    /// others beside it, also while it is off: they make room for it again.
    fn position(&self, cfg: &Config, first: bool, alone: bool) -> &'static str {
        if first {
            return if !alone || self.at == (0.0, 0.0) { "0x0" } else { "auto" };
        }
        match cfg.place.get(&self.id).map(String::as_str) {
            Some("left") => "auto-left",
            Some("right") => "auto-right",
            Some("above") => "auto-up",
            Some("below") => "auto-down",
            _ => "auto",
        }
    }

    /// As Hyprland's config has it: by what it is, not by its port.
    fn known(&self) -> String {
        lua_str(&if self.id == self.name { self.name.clone() } else { format!("desc:{}", self.id) })
    }

    fn saved(&self, scale: f64, hz: Option<f64>, position: &str) -> String {
        let mode = hz.map_or("preferred".into(), |hz| format!("{}x{}@{hz:.3}", self.px.0, self.px.1));
        format!(
            "hl.monitor({{ output = {}, mode = \"{mode}\", position = \"{position}\", scale = {scale:.6}, transform = {} }})",
            self.known(),
            self.transform
        )
    }

    /// The rest stays as it is now.
    fn rule(&self, scale: f64, hz: f64, position: &str) -> String {
        format!(
            "hl.monitor({{ output = {}, mode = \"{}x{}@{:.3}\", position = \"{}\", scale = {:.6}, transform = {} }})",
            lua_str(&self.name),
            self.px.0,
            self.px.1,
            hz,
            position,
            scale,
            self.transform,
        )
    }
}

/// Highest first, each once (60.00 and 59.94 are one).
fn rates(all: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = all.collect();
    v.sort_by(|a, b| b.total_cmp(a));
    v.dedup_by(|a, b| (*a - *b).abs() < 0.6);
    v
}

/// Hyprland's changing refresh rate: 0 off, 1 always, 2 full screen, 3 games
/// and videos there.
pub fn vrr() -> i64 {
    option("misc:vrr").unwrap_or(0)
}

/// Whether Hyprland takes a monitor to HDR for a full-screen program that
/// asks for it: 0 no, 1 yes, 2 by the monitor's own colours.
pub fn auto_hdr() -> i64 {
    option("render:cm_auto_hdr").unwrap_or(0)
}

fn option(name: &str) -> Option<i64> {
    let v: Value = serde_json::from_str(&request_blocking(&format!("j/getoption {name}")).ok()?).ok()?;
    v["int"].as_i64()
}

/// What to tell Hyprland, if it is not so already; which way of the two is
/// its config's to say.
fn hdr_to(want: Option<bool>, now: i64) -> Option<i64> {
    match (want?, now) {
        (false, 1..) => Some(0),
        (true, 0) => Some(1),
        _ => None,
    }
}

fn nearest(of: &[f64], want: f64) -> f64 {
    of.iter().copied().min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs())).unwrap_or(1.0)
}

/// The one the others are placed by: the device's own, else the one at the
/// corner. None while the device's own is off.
pub fn first_of(mons: &[Mon]) -> Option<&Mon> {
    if own_off().is_some() {
        return None;
    }
    mons.iter().find(|m| m.built_in()).or_else(|| mons.iter().find(|m| m.at == (0.0, 0.0))).or(mons.first())
}

/// The device's own screen while it is off: its id and size in mm.
pub fn own_off() -> Option<(String, (f64, f64))> {
    let v: Value = serde_json::from_str(&request_blocking("j/monitors all").ok()?).ok()?;
    v.as_array()?.iter().find_map(|m| {
        let name = m["name"].as_str()?;
        let own = ["eDP", "LVDS", "DSI"].iter().any(|p| name.starts_with(p));
        (own && m["disabled"] == true).then(|| {
            let id = m["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(name);
            (id.to_owned(), (m["physicalWidth"].as_f64().unwrap_or(0.0), m["physicalHeight"].as_f64().unwrap_or(0.0)))
        })
    })
}

/// This one, or the one looked at.
pub fn named(output: &str) -> Option<Mon> {
    let mut all = monitors();
    let i = all.iter().position(|m| m.name == output).or_else(|| all.iter().position(|m| m.focused))?;
    Some(all.swap_remove(i))
}

/// As Hyprland reports it.
pub fn read(m: &Value) -> Option<Mon> {
    Mon::read(m)
}

/// `Mon::ui` of a monitor as Hyprland reports it.
pub fn ui(m: &Value, cfg: &Config, part: &str) -> f32 {
    Mon::read(m).map_or(1.0, |m| m.ui(cfg, part))
}

pub fn monitors() -> Vec<Mon> {
    let read = || -> Option<Vec<Mon>> {
        let v: Value = serde_json::from_str(&request_blocking("j/monitors").ok()?).ok()?;
        Some(v.as_array()?.iter().filter_map(Mon::read).collect())
    };
    read().unwrap_or_default()
}

fn eval(lua: &str) {
    match request_blocking(&format!("eval {lua}")) {
        Ok(a) if a.trim() == "ok" => {}
        Ok(a) => log::warn!("screen: {}", a.trim()),
        Err(e) => log::warn!("screen: {e:#}"),
    }
}

/// The monitors as set, into Hyprland's config: right from the login on, not
/// only once the shell is up. Those not here now stay in it.
fn keep(cfg: &Config, mons: &[Mon], base: Option<&Mon>, pc: impl Fn(&Mon) -> bool) {
    let whole = crate::parts::desktop();
    let old = std::fs::read_to_string(crate::parts::dir().join("shell/screens.lua")).unwrap_or_default();
    let now: Vec<(String, Option<String>)> = mons
        .iter()
        .map(|m| {
            let to = m.position(cfg, base.is_some_and(|b| b.name == m.name), mons.len() == 1);
            let rate = cfg.hz.contains_key(&m.id).then(|| m.rate(cfg, false, false)).flatten();
            // In a config of the user's own the rest is theirs to say.
            (m.known(), (rate.is_some() || whole).then(|| m.saved(m.wanted(cfg, pc(m)), rate, to)))
        })
        .collect();
    crate::parts::save("screens", &merged(&old, &now));
}

/// Lines of the file: those of the monitors here anew, the others' as they were.
fn merged(old: &str, now: &[(String, Option<String>)]) -> String {
    let named = |l: &str, of: &str| l.starts_with(&format!("hl.monitor({{ output = {of},"));
    let mut all: Vec<&str> = old.lines().filter(|l| l.starts_with("hl.monitor(") && !now.iter().any(|n| named(l, &n.0))).collect();
    all.extend(now.iter().filter_map(|n| n.1.as_deref()));
    all.sort_unstable();
    all.join("\n")
}

enum Why {
    /// Our settings or the profile.
    Ours,
    /// Hyprland read its config again or has another monitor: what we set
    /// may be gone.
    Anew,
    /// Another monitor is looked at.
    Focus,
}

/// Keep the monitors at their scales from now on.
pub fn spawn(resized: tokio::sync::mpsc::UnboundedSender<()>) {
    let (tx, rx) = channel();
    let files = tx.clone();
    let run = |name: &str, f: Box<dyn FnOnce() + Send>| {
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
            log::warn!("screen: {e}");
        }
    };
    run(
        "screen-files",
        Box::new(move || {
            let dirs = [crate::config::path().parent().map(std::path::Path::to_owned), Some(crate::profile::state_dir())];
            if let Err(e) = crate::bar::watch(dirs.into_iter().flatten(), || files.send(Why::Ours).is_ok()) {
                log::warn!("screen: watching the settings: {e}");
            }
        }),
    );
    run("screen-events", Box::new(move || events(&tx)));
    run("screen", Box::new(move || follow(&rx, &resized)));
}

fn events(tx: &Sender<Why>) {
    use std::io::BufRead;
    loop {
        if let Ok(path) = crate::hypr::event_socket()
            && let Ok(s) = std::os::unix::net::UnixStream::connect(path)
        {
            if tx.send(Why::Anew).is_err() {
                return;
            }
            for line in std::io::BufReader::new(s).lines() {
                let Ok(line) = line else { break };
                // Its own chords may be others now, ours make way or not.
                if line.starts_with("configreloaded")
                    && let Err(e) = crate::hotkeys::apply()
                {
                    log::warn!("hotkeys: {e:#}");
                }
                if line.starts_with("configreloaded") {
                    crate::theme::again();
                    crate::parts::tell_errors();
                }
                let why = match line.split(">>").next().unwrap_or_default() {
                    "configreloaded" | "monitoraddedv2" | "monitorremovedv2" => Why::Anew,
                    "focusedmonv2" => Why::Focus,
                    _ => continue,
                };
                if tx.send(why).is_err() {
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn follow(rx: &Receiver<Why>, resized: &tokio::sync::mpsc::UnboundedSender<()>) {
    // What was asked for: not again if Hyprland would not have it so.
    let mut asked: HashMap<String, (f64, f64, &str)> = HashMap::new();
    let mut own_off = None;
    // Whose refresh rate we changed (by the saver, before we started).
    let mut ours = std::collections::HashSet::new();
    let mut first = true;
    let mut dpi = None;
    let mut sizes = Vec::new();
    while let Ok(why) = rx.recv() {
        let mut anew = matches!(why, Why::Anew);
        // Several at once count as one.
        while let Ok(w) = rx.recv_timeout(Duration::from_millis(60)) {
            anew |= matches!(w, Why::Anew);
        }
        if anew {
            asked.clear();
            own_off = None;
        }
        let cfg = Config::load();
        let pc = |m: &Mon| crate::profile::of(&m.id) == "pc";
        if own_off != Some(cfg.own_screen_off) {
            own_off = Some(cfg.own_screen_off);
            eval(&format!("if padshell and padshell.own_screen then padshell.own_screen({}) end", cfg.own_screen_off));
        }
        let mons = monitors();
        let base = first_of(&mons).cloned();
        let mut moved = false;
        let saver = crate::saver::on();
        let vrr_to = match cfg.vrr.as_str() {
            "off" => Some(0),
            "on" => Some(1),
            "full" => Some(2),
            _ => None,
        };
        if let Some(v) = vrr_to.filter(|v| *v != vrr()) {
            log::info!("changing refresh rate: {v}");
            eval(&format!("hl.config({{ misc = {{ vrr = {v} }} }})"));
        }
        if let Some(v) = cfg.hdr.and_then(|_| hdr_to(cfg.hdr, auto_hdr())) {
            log::info!("HDR for programs: {v}");
            eval(&format!("hl.config({{ render = {{ cm_auto_hdr = {v} }} }})"));
        }
        if std::mem::take(&mut first) && saver && cfg.saver_hz {
            ours.extend(mons.iter().filter(|m| m.built_in()).map(|m| m.name.clone()));
        }
        for m in &mons {
            let want = m.wanted(&cfg, pc(m));
            let hz = m.rate(&cfg, saver, ours.contains(&m.name)).unwrap_or(m.hz);
            let other = (hz - m.hz).abs() > 0.5;
            let first = base.as_ref().is_some_and(|b| b.name == m.name);
            let to = m.position(&cfg, first, mons.len() == 1);
            // Not on the side it is to be.
            let aside = !first && base.as_ref().is_some_and(|b| cfg.place.get(&m.id).is_some_and(|p| p != m.side(b)));
            if ((want - m.scale).abs() < 0.005 && !other && !aside) || asked.get(&m.name) == Some(&(want, hz, to)) {
                continue;
            }
            if aside && let Some(b) = &base {
                // It goes beside one that stands still.
                eval(&b.rule(b.wanted(&cfg, pc(b)), b.hz, "0x0"));
                moved = true;
            }
            log::info!("{}: scale {:.2} -> {want:.2}, {:.0} -> {hz:.0} Hz", m.name, m.scale, m.hz);
            if other {
                ours.insert(m.name.clone());
            }
            asked.insert(m.name.clone(), (want, hz, to));
            eval(&format!("{}; if padshell and padshell.again then padshell.again(\"monitor\") end", m.rule(want, hz, to)));
        }
        keep(&cfg, &mons, base.as_ref(), pc);
        // The mouse stayed where the monitor was, and took the focus to
        // another: back, once they have moved.
        if moved && let Some(m) = mons.iter().find(|m| m.focused) {
            eval(&format!("if padshell and padshell.look_at then padshell.look_at({}) end", crate::hypr::lua_str(&m.name)));
        }
        // As they are now, whoever changed them, and which is looked at:
        // the fingers go there too.
        let now: Vec<_> = monitors().into_iter().map(|m| (m.menu(&cfg), m.name, m.px, m.scale, m.focused)).collect();
        if now != sizes {
            sizes = now;
            let _ = resized.send(());
            crate::bar::nudge();
        }
        let Some(at) = mons.iter().find(|m| m.focused).or(mons.first()) else { continue };
        let now = (96.0 * at.wanted(&cfg, pc(at))).round() as u32;
        if dpi != Some(now) {
            dpi = Some(now);
            // From Hyprland: it knows its own X server.
            eval(&format!("hl.exec_cmd(\"echo 'Xft.dpi: {now}' | xrdb -merge -nocpp\")"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, px: (u64, u64), mm: (f64, f64)) -> Mon {
        Mon {
            name: name.into(),
            id: "a".into(),
            title: "A".into(),
            px,
            mm,
            hz: 60.0,
            rates: vec![120.0, 60.0],
            scale: 1.0,
            at: (0.0, 0.0),
            transform: 0,
            focused: true,
            game: false,
        }
    }

    #[test]
    fn hdr() {
        assert_eq!((hdr_to(None, 1), hdr_to(None, 0)), (None, None));
        assert_eq!((hdr_to(Some(false), 1), hdr_to(Some(false), 2), hdr_to(Some(false), 0)), (Some(0), Some(0), None));
        assert_eq!((hdr_to(Some(true), 0), hdr_to(Some(true), 2)), (Some(1), None));
    }

    #[test]
    fn refresh_rates() {
        assert_eq!(rates([59.94, 120.0, 60.0, 40.0].into_iter()), [120.0, 60.0, 40.0]);
        let (m, tv) = (mon("eDP-1", (1920, 1080), (0.0, 0.0)), mon("HDMI-A-1", (1920, 1080), (0.0, 0.0)));
        let mut c = Config::default();
        assert_eq!((m.rate(&c, false, false), m.rate(&c, false, true)), (None, Some(120.0)));
        assert_eq!((m.rate(&c, true, false), tv.rate(&c, true, false)), (Some(60.0), None));
        c.hz.insert("a".into(), 120.0);
        assert_eq!((m.rate(&c, false, false), m.rate(&c, true, false)), (Some(120.0), Some(60.0)));
        c.saver_hz = false;
        assert_eq!(m.rate(&c, true, false), Some(120.0));
        // A rate the screen no longer has.
        c.hz.insert("a".into(), 144.0);
        assert_eq!(m.rate(&c, false, false), None);
    }

    #[test]
    fn kept_in_the_config() {
        let m = mon("DP-1", (2560, 1440), (0.0, 0.0));
        let l = m.saved(1.25, Some(144.0), "0x0");
        assert_eq!(l, "hl.monitor({ output = \"desc:a\", mode = \"2560x1440@144.000\", position = \"0x0\", scale = 1.250000, transform = 0 })");
        let old = "-- x\nhl.monitor({ output = \"desc:a\", mode = \"old\" })\nhl.monitor({ output = \"desc:b\", mode = \"b\" })";
        assert_eq!(merged(old, &[(m.known(), Some(l.clone()))]), format!("{l}\nhl.monitor({{ output = \"desc:b\", mode = \"b\" }})"));
        assert_eq!(merged(old, &[(m.known(), None)]), "hl.monitor({ output = \"desc:b\", mode = \"b\" })");
    }

    #[test]
    fn suits_the_screen() {
        // The Ally, a desk monitor, 27" 4K, a 55" 4K TV and one that tells
        // only its shape.
        assert_eq!(mon("eDP-1", (1920, 1080), (150.0, 90.0)).auto(), 1.5);
        assert_eq!(mon("DP-1", (1920, 1080), (531.0, 299.0)).auto(), 1.0);
        assert_eq!(mon("DP-1", (3840, 2160), (597.0, 336.0)).auto(), 1.5);
        assert!(mon("HDMI-A-1", (3840, 2160), (1210.0, 680.0)).auto() >= 2.4);
        assert_eq!(mon("HDMI-A-1", (3840, 2160), (160.0, 90.0)).auto(), 2.0);
        assert_eq!(mon("HDMI-A-1", (1920, 1080), (160.0, 90.0)).auto(), 1.0);
    }

    #[test]
    fn only_whole_sizes() {
        for px in [(1920, 1080), (1920, 1200), (2560, 1440), (3840, 2160), (1080, 1920), (1366, 768)] {
            let m = mon("eDP-1", px, (0.0, 0.0));
            assert!(m.choices().contains(&1.0), "{px:?}");
            for s in m.choices() {
                let (w, h) = (px.0 as f64 / s, px.1 as f64 / s);
                assert!((w - w.round()).abs() < 1e-6 && (h - h.round()).abs() < 1e-6, "{px:?} {s}");
            }
        }
    }

    #[test]
    fn chosen_for_the_profile() {
        let m = mon("eDP-1", (1920, 1080), (150.0, 90.0));
        let mut c = Config::default();
        c.scale_pc.insert("a".into(), 1.26);
        assert_eq!((m.wanted(&c, true), m.wanted(&c, false)), (1.25, 1.5));
        assert!(m.rule(1.25, 60.0, "0x0").contains("mode = \"1920x1080@60.000\", position = \"0x0\", scale = 1.25"));
    }

    #[test]
    fn sides() {
        let mut own = mon("eDP-1", (1920, 1080), (150.0, 90.0));
        own.scale = 1.5;
        let mut m = mon("DP-2", (3440, 1440), (810.0, 350.0));
        for (at, side) in [((1280.0, 0.0), "right"), ((-3440.0, 0.0), "left"), ((0.0, -1440.0), "above"), ((0.0, 720.0), "below"), ((0.0, 0.0), "")] {
            m.at = at;
            assert_eq!(m.side(&own), side);
        }
        let mut cfg = Config::default();
        assert_eq!(m.position(&cfg, false, false), "auto");
        cfg.place.insert("a".into(), "left".into());
        assert_eq!(m.position(&cfg, false, false), "auto-left");
        assert_eq!(own.position(&cfg, true, false), "0x0");
    }

    #[test]
    fn size_by_edid() {
        let mut e = [0u8; 128];
        // The Xiaomi 34": 81 × 35 cm by its first lines, 797 × 334 mm by the mode.
        e[54..72].copy_from_slice(&[0x20, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x1d, 0x4e, 0x31, 0, 0, 0]);
        assert_eq!(edid_mm(&e, (810.0, 350.0)), Some((797.0, 334.0)));
        // Not of this screen; a line of text in place of the mode.
        assert_eq!(edid_mm(&e, (600.0, 340.0)), None);
        e[54] = 0;
        e[55] = 0;
        assert_eq!(edid_mm(&e, (810.0, 350.0)), None);
        assert_eq!(edid_mm(&[], (810.0, 350.0)), None);
    }

    #[test]
    fn bigger_on_a_handheld() {
        let c = Config::default();
        let mut ally = mon("eDP-1", (1920, 1080), (150.0, 90.0));
        ally.scale = 1.5;
        assert_eq!((ally.menu_zoom(&c), ally.menu(&c)), (1.5, 1.52));
        let own = Config { own_size: vec!["dash_size".into()], ..Config::default() };
        assert_eq!(ally.ui(&own, "dash_size"), 1.52);
        // A laptop, a small monitor on a cable, an unknown size: as they were.
        for (name, mm) in [("eDP-1", (340.0, 220.0)), ("DP-1", (150.0, 90.0)), ("eDP-1", (0.0, 0.0))] {
            assert_eq!(mon(name, (1920, 1080), mm).menu_zoom(&c), 1.0, "{name} {mm:?}");
        }
        // As chosen by hand.
        assert_eq!(ally.menu_zoom(&Config { ui_zoom: Some(1.0), ..Config::default() }), 1.0);
    }

    #[test]
    fn bigger_in_the_game_profile() {
        let mut m = mon("DP-2", (3440, 1440), (810.0, 350.0));
        let mut cfg = Config { own_size: vec!["dash_size".into()], ..Config::default() };
        let all = |m: &Mon, c: &Config| [m.menu(c), m.ui(c, "panel_size"), m.ui(c, "dash_size"), m.osk(c)[0]];
        let pc = all(&m, &cfg);
        m.game = true;
        for (g, p) in all(&m, &cfg).into_iter().zip(pc) {
            assert!((g / p - 1.25).abs() < 0.01, "{g} {p}");
        }
        assert_eq!((m.menu_zoom_in(&cfg, true), m.menu_zoom_in(&cfg, false)), (1.25, 1.0));
        // By the PC's until it is chosen, then each its own.
        cfg.menu_zoom.insert("a".into(), 0.8);
        assert_eq!(m.menu_zoom(&cfg), 1.0);
        cfg.menu_zoom_game.insert("a".into(), 1.5);
        assert_eq!((m.menu_zoom_in(&cfg, true), m.menu_zoom_in(&cfg, false)), (1.5, 0.8));
        // Not past what can be set, nor a keyboard wider than the screen.
        cfg.menu_zoom_game.clear();
        cfg.menu_zoom.insert("a".into(), 1.9);
        cfg.osk_on.insert("a".into(), [0.9, 0.5, 0.0]);
        assert_eq!((m.menu_zoom(&cfg), m.osk(&cfg)[0]), (2.0, 1.0));
        // A laptop's own screen too; a handheld's is as big as it was.
        let c = Config::default();
        for (mm, zoom) in [((340.0, 220.0), 1.25), ((150.0, 90.0), 1.5)] {
            let mut own = mon("eDP-1", (1920, 1080), mm);
            own.game = true;
            assert_eq!(own.menu_zoom(&c), zoom);
        }
    }

    #[test]
    fn menus_and_keyboard_by_monitor() {
        let mut own = mon("eDP-1", (1920, 1080), (150.0, 90.0));
        own.scale = 1.5;
        let big = mon("DP-2", (3440, 1440), (810.0, 350.0));
        // Made bigger for the handheld: the big one stays as suits it.
        let mut cfg = Config { ui_zoom: Some(1.5), osk_width: 0.87, ..Config::default() };
        assert_eq!((own.menu(&cfg), big.menu(&cfg)), (1.52, 1.12));
        assert_eq!(own.osk(&cfg)[0], 0.87);
        assert!((0.3..0.4).contains(&big.osk(&cfg)[0]));
        cfg.menu_zoom.insert("a".into(), 0.8);
        assert_eq!(big.menu(&cfg), 0.89);
        // One with its own size does not follow the screen's setting.
        cfg.own_size = vec!["dash_size".into()];
        assert_eq!((big.ui(&cfg, "bar_size"), big.ui(&cfg, "dash_size"), big.ui(&cfg, "")), (0.89, 1.68, 0.89));
    }
}
