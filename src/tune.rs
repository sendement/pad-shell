//! Power profiles: which one is wanted now (the usual one, or the one kept
//! for the app in front), and making the machine follow it.
//!
//! The choices live in ~/.config/pad-shell/power.toml. The page of settings
//! (`page`, `set`) only writes them; the daemon's thread (`spawn`) applies
//! them: again when the app in front changes, when the charger goes in or
//! out and after sleep, as the firmware then puts its own limits back.
//! Until something is chosen nothing is touched.
//!
//! The base profile is power-profiles-daemon's business and is asked of it;
//! the rest is done by the root helper (`helper/`).

use crate::hud::Limited;
use crate::lenta::Lang;
use crate::machine::{self, Change, CoreNow, CoreWant, State};
use crate::power::{Limits, Range};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant, SystemTime};

/// The saver's, not to be chosen: over any other while it is on.
const SAVER: &str = "saver";

/// The least power the machine can be held to whatever it does, W.
pub fn least() -> Option<u32> {
    crate::power::find_at(Path::new("/")).map(|t| t.held)
}

const SOCKET: &str = "/run/pad-shell-power.sock";

/// Id, English, Russian.
const PROFILES: [(&str, &str, &str); 4] =
    [("quiet", "Quiet", "Тихий"), ("balanced", "Balanced", "Баланс"), ("fast", "Fast", "Мощный"), ("own", "Own", "Свой")];

/// The user's own settings; unset: as the machine goes by itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Own {
    #[serde(skip_serializing_if = "Option::is_none")]
    tdp: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slow: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fast: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    boost: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gpu: Option<u32>,
    /// Second threads of the cores.
    #[serde(skip_serializing_if = "Option::is_none")]
    smt: Option<bool>,
    /// By the core's first thread; only those that are not as they come.
    /// Each has a slider of its own on the page.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    apart: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    cores: BTreeMap<String, OwnCore>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnCore {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    off: bool,
    /// No faster than this.
    #[serde(skip_serializing_if = "Option::is_none")]
    mhz: Option<u32>,
}

impl Own {
    /// What this core is to do. `cpu`: the common limit of before, %.
    fn core(&self, c: &CoreNow) -> CoreWant {
        let own = self.cores.get(&c.cpu().to_string());
        let max = c.core.max;
        let common = self.cpu.map_or(max, |p| max * p.clamp(machine::CPU.0, machine::CPU.1) / 100);
        let mhz = own.and_then(|o| o.mhz).unwrap_or(common).clamp(c.core.min, max);
        CoreWant { cpu: c.cpu(), on: c.cpu() == 0 || own.is_none_or(|o| !o.off), mhz }
    }
}

/// A profile, and what "own" means plugged in and not.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// Empty: not chosen.
    profile: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ac: Option<Own>,
    #[serde(skip_serializing_if = "Option::is_none")]
    battery: Option<Own>,
    /// No more frames a second than this, whatever the profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    fps: Option<u32>,
}

/// The fewest frames a second a game can be held to.
const FPS_LEAST: u32 = 15;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct App {
    name: String,
    choice: Choice,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    /// Charge the battery up to, %.
    #[serde(skip_serializing_if = "Option::is_none")]
    charge: Option<u32>,
    usual: Choice,
    /// By window class.
    apps: BTreeMap<String, App>,
}

impl Choice {
    /// "Own" for this source of power; the other one's if it has none.
    fn own(&self, ac: bool) -> Own {
        let (mine, other) = if ac { (&self.ac, &self.battery) } else { (&self.battery, &self.ac) };
        mine.clone().or_else(|| other.clone()).unwrap_or_default()
    }

    fn own_mut(&mut self, ac: bool) -> &mut Own {
        let now = self.own(ac);
        if ac { &mut self.ac } else { &mut self.battery }.get_or_insert(now)
    }
}

fn file() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("pad-shell/power.toml")
}

impl Store {
    fn load() -> Result<Store> {
        match std::fs::read_to_string(file()) {
            Ok(t) => toml::from_str(&t).context("power.toml"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self) -> Result<()> {
        let f = file();
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        // Whole or not at all: the daemon reads it any moment.
        let tmp = f.with_extension("toml.new");
        std::fs::write(&tmp, toml::to_string(self)?)?;
        std::fs::rename(&tmp, &f)?;
        Ok(())
    }

    /// What holds with this app in front.
    fn choice(&self, class: Option<&str>) -> &Choice {
        class.and_then(|c| self.apps.get(c)).map_or(&self.usual, |a| &a.choice)
    }

    fn choice_mut(&mut self, class: Option<&str>) -> &mut Choice {
        match class.filter(|c| self.apps.contains_key(*c)) {
            Some(c) => &mut self.apps.get_mut(c).expect("just seen").choice,
            None => &mut self.usual,
        }
    }
}

/// A ready profile's sustained limit: a part of the machine's range.
fn watts(profile: &str, r: &Range, ac: bool) -> u32 {
    let (lo, hi) = (r.min.sustained, r.max.sustained);
    let k = match (profile, ac) {
        ("quiet", _) => 0.21,
        ("balanced", false) => 0.36,
        ("balanced", true) => 0.64,
        // Small ranges (Steam Deck): all of it on battery too.
        (_, false) if hi > 20 => 0.64,
        _ => 1.0,
    };
    (lo as f32 + (hi - lo) as f32 * k).round() as u32
}

/// Everything as a choice wants it: power-profiles-daemon's profile, and
/// the rest, only of what this machine has.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    base: &'static str,
    all: Change,
}

fn plan(c: &Choice, s: &State) -> Option<Plan> {
    if c.profile == SAVER {
        return Some(Plan {
            base: "power-saver",
            all: Change {
                tdp: s.range.map(|r| peaks(&r, s.held.unwrap_or(r.min.sustained), s.held, None, None)),
                boost: None,
                cpu: s.cpu.filter(|_| s.cores.is_empty()).map(|_| 100),
                smt: s.smt.map(|_| true),
                cores: (!s.cores.is_empty()).then(|| s.cores.iter().map(|c| Own::default().core(c)).collect()),
                gpu: s.gpu.map(|(_, _, hi)| hi),
                charge: None,
                fans: None,
                revive: None,
                lights: None,
            },
        });
    }
    if !PROFILES.iter().any(|p| p.0 == c.profile) {
        return None;
    }
    let own = if c.profile == "own" { c.own(s.ac) } else { Own::default() };
    let tdp = s.range.map(|r| {
        let w = own.tdp.unwrap_or_else(|| watts(if c.profile == "own" { "balanced" } else { &c.profile }, &from(&r, s.held), s.ac));
        peaks(&r, w, s.held, own.slow, own.fast)
    });
    Some(Plan {
        base: match c.profile.as_str() {
            "quiet" => "power-saver",
            "fast" => "performance",
            _ => "balanced",
        },
        all: Change {
            tdp,
            // The quiet one's base has its own way with it: off.
            boost: s.boost.filter(|_| c.profile != "quiet").map(|_| own.boost.unwrap_or(true)),
            cpu: s.cpu.filter(|_| s.cores.is_empty()).map(|_| own.cpu.unwrap_or(100).clamp(machine::CPU.0, machine::CPU.1)),
            smt: s.smt.map(|_| own.smt.unwrap_or(true)),
            cores: (!s.cores.is_empty()).then(|| s.cores.iter().map(|c| own.core(c)).collect()),
            gpu: s.gpu.map(|(_, lo, hi)| own.gpu.unwrap_or(hi).clamp(lo, hi)),
            charge: None,
            fans: None,
            revive: None,
            lights: None,
        },
    })
}

/// As the machine goes by itself, for after an app with its own profile.
fn untouched(s: &State) -> Plan {
    let usual = Choice { profile: "balanced".into(), ..Choice::default() };
    let mut p = plan(&usual, s).expect("a profile of ours");
    p.all.tdp = s.usual.filter(|l| s.range.is_some_and(|r| r.allows(l))).or(p.all.tdp);
    p
}

/// The part of the range that holds with every core busy.
fn from(r: &Range, held: Option<u32>) -> Range {
    let least = |w: u32| held.map_or(w, |h| w.max(h));
    Range { min: Limits { sustained: least(r.min.sustained), slow: least(r.min.slow), fast: least(r.min.fast) }, max: r.max }
}

/// Limits the range allows, whatever was saved (it changes with the power
/// source).
fn peaks(r: &Range, w: u32, held: Option<u32>, slow: Option<u32>, fast: Option<u32>) -> Limits {
    let base = match held {
        // Lower than it holds anyway: no peaks either.
        Some(h) if w < h => {
            let w = w.max(r.min.sustained);
            Limits { sustained: w, slow: w, fast: w }
        }
        _ => from(r, held).with_peaks(w),
    };
    let w = base.sustained;
    let slow = slow.unwrap_or(base.slow).clamp(r.min.slow, r.max.slow).max(w);
    let fast = fast.unwrap_or(base.fast).clamp(r.min.fast, r.max.fast).max(slow);
    Limits { sustained: w, slow, fast }
}

/// Only what is not so already.
fn missing(want: &Change, s: &State) -> Change {
    Change {
        tdp: want.tdp.filter(|w| s.tdp != Some(*w)),
        boost: want.boost.filter(|w| s.boost != Some(*w)),
        cpu: want.cpu.filter(|w| s.cpu.is_none_or(|c| c.abs_diff(*w) > 1)),
        smt: want.smt.filter(|w| s.smt != Some(*w)),
        // All together: which of them stay on is looked at as a whole.
        cores: want.cores.clone().filter(|w| w.iter().any(|w| s.cores.iter().any(|c| c.cpu() == w.cpu && !c.is(w)))),
        gpu: want.gpu.filter(|w| s.gpu.map(|g| g.0) != Some(*w)),
        charge: want.charge.filter(|w| s.charge != Some(*w)),
        fans: None,
        revive: None,
        lights: None,
    }
}

// ------------------------------------------------------------ doing it

pub(crate) fn helper() -> bool {
    Path::new(SOCKET).exists()
}

/// Ask the root helper.
pub(crate) fn ask(c: &Change) -> Result<()> {
    let mut s = std::os::unix::net::UnixStream::connect(SOCKET).context(SOCKET)?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    writeln!(s, "{}", serde_json::to_string(c)?)?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    let v: Value = serde_json::from_str(&line).context("no answer from the power helper")?;
    match v["error"].as_str() {
        Some(e) => bail!("{e}"),
        None => Ok(()),
    }
}

const PPD: [&str; 3] =
    ["org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles", "org.freedesktop.UPower.PowerProfiles"];

/// The profile shown: the one chosen, or while none is, the system's own.
fn shown_profile(chosen: &str, system: Option<String>) -> String {
    if !chosen.is_empty() {
        return chosen.to_owned();
    }
    match system.as_deref() {
        Some("power-saver") => "quiet",
        Some("performance") => "fast",
        Some("balanced") => "balanced",
        _ => "",
    }
    .to_owned()
}

/// power-profiles-daemon's profile, if it is there.
fn base() -> Option<String> {
    let out = crate::lenta_net::run("busctl", &["--system", "get-property", PPD[0], PPD[1], PPD[2], "ActiveProfile"]);
    Some(out.trim().strip_prefix("s \"")?.strip_suffix('"')?.to_owned())
}

fn apply(p: &Plan, charge: Option<u32>) -> Result<()> {
    if base().is_some_and(|b| b != p.base) {
        // Someone switched boost off for all cores: the change would fail.
        if machine::boost_locked(Path::new("/")) && helper() {
            ask(&Change { boost: Some(true), ..Change::default() })?;
        }
        let (ok, e) =
            crate::lenta_net::act("busctl", &["--system", "set-property", PPD[0], PPD[1], PPD[2], "ActiveProfile", "s", p.base], 5);
        if !ok {
            log::warn!("power profile {}: {e}", p.base);
        }
        // The firmware sets its limits for it: ours come after.
        std::thread::sleep(Duration::from_millis(400));
    }
    let want = Change { charge, ..p.all.clone() };
    limits(&want)
}

fn limits(want: &Change) -> Result<()> {
    let c = missing(want, &machine::state(Path::new("/")));
    if c.empty() {
        return Ok(());
    }
    if !helper() {
        bail!("the power service is not installed (the pad-shell installer adds it)");
    }
    log::info!("power: {}", serde_json::to_string(&c)?);
    ask(&c)
}

/// Every core and thread is on for the way to sleep and back: an Ally does
/// not always wake well without its second threads.
pub fn before_sleep() {
    let s = machine::state(Path::new("/"));
    let some_off = s.smt == Some(false) || s.cores.iter().any(|c| !c.on);
    if !some_off || !helper() {
        return;
    }
    let cores = s.cores.iter().map(|c| CoreWant { cpu: c.cpu(), on: true, mhz: c.core.max }).collect();
    if let Err(e) = ask(&Change { smt: s.smt.map(|_| true), cores: Some(cores), ..Change::default() }) {
        log::warn!("power, before sleep: {e:#}");
    }
}

static WAKE: Mutex<Option<Sender<()>>> = Mutex::new(None);

/// The choices changed: look now.
pub fn poke() {
    if let Ok(w) = WAKE.lock()
        && let Some(w) = w.as_ref()
    {
        let _ = w.send(());
    }
}

/// The app in front: its window class and name; not the launcher.
fn front() -> Option<(String, String)> {
    let w: Value = serde_json::from_str(&crate::hypr::request_blocking("j/activewindow").ok()?).ok()?;
    let class = w["class"].as_str().filter(|c| !c.is_empty() && !crate::actions::is_launcher(c))?.to_owned();
    // Windows games have no .desktop file of that name: their own title.
    let title = || w["initialTitle"].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    let name = crate::icons::name_of(&class).or_else(title).unwrap_or_else(|| class.clone());
    Some((class, name))
}

pub fn spawn() {
    let (tx, rx) = channel();
    let events = tx.clone();
    if let Ok(mut w) = WAKE.lock() {
        *w = Some(tx);
    }
    let watch = move || {
        loop {
            if let Ok(path) = crate::hypr::event_socket()
                && let Ok(s) = std::os::unix::net::UnixStream::connect(path)
            {
                for line in BufReader::new(s).lines() {
                    let Ok(line) = line else { break };
                    if line.starts_with("activewindowv2>>") && events.send(()).is_err() {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    };
    let follow = move || {
        // What holds, what is to hold and from when, and when to look
        // whether it stayed.
        let mut held: Option<(Choice, bool, Option<u32>)> = None;
        let mut next: Option<((Choice, bool, Option<u32>), Instant)> = None;
        let mut look: Option<(Instant, u8)> = None;
        let mut plan_now: Option<Plan> = None;
        let mut touched = false;
        // Since when more is drawn than the limits explain, and from when to
        // look for it.
        let mut above: Option<Instant> = None;
        let mut watch_from = Instant::now();
        let mut clock = (Instant::now(), SystemTime::now());
        let mut class = front().map(|f| f.0);
        let mut frames = crate::hud::Limiter::default();
        loop {
            let wait = if next.is_some() || look.is_some() { Duration::from_millis(300) } else { Duration::from_secs(1) };
            let woken = rx.recv_timeout(wait).is_ok();
            while rx.try_recv().is_ok() {}
            // It goes to sleep: `before_sleep` had its say, all of it is set
            // again on waking.
            if crate::lock::asleep() {
                (held, next, look) = (None, None, None);
                continue;
            }
            let now = Instant::now();
            // Asleep: the wall clock went on, ours did not.
            let wall = clock.1.elapsed().unwrap_or_default();
            if wall > clock.0.elapsed() + Duration::from_secs(5) {
                held = None;
            }
            clock = (now, SystemTime::now());
            let store = match Store::load() {
                Ok(s) => s,
                Err(e) => {
                    log::debug!("{e:#}");
                    continue;
                }
            };
            frames.hold(&|class| store.choice(Some(class)).fps.map(|f| f.max(FPS_LEAST)));
            let before = class.clone();
            if woken && !store.apps.is_empty() {
                class = front().map(|f| f.0);
            }
            let ac = machine::plugged_in(Path::new("/"));
            let saver = crate::saver::on() && crate::config::Config::load().saver_tdp;
            let choice = if saver { Choice { profile: SAVER.into(), ..Choice::default() } } else { store.choice(class.as_deref()).clone() };
            let want = (choice, ac, store.charge);
            if held.as_ref() == Some(&want) {
                next = None;
            } else if next.as_ref().is_none_or(|n| n.0 != want) {
                // Not for a window passed on the way; after the firmware
                // has done its own when the charger goes in or out.
                let delay = match &held {
                    Some(h) if h.1 != ac => 2000,
                    None => 1500,
                    _ if before != class => 1200,
                    _ => 0,
                };
                next = Some((want, now + Duration::from_millis(delay)));
            }
            if next.as_ref().is_some_and(|n| now >= n.1)
                && let Some((want, _)) = next.take()
            {
                let s = machine::state(Path::new("/"));
                plan_now = plan(&want.0, &s).or_else(|| touched.then(|| untouched(&s)));
                touched = plan(&want.0, &s).is_some();
                let done = match &plan_now {
                    Some(p) => apply(p, want.2),
                    None if want.2.is_some() => limits(&Change { charge: want.2, ..Change::default() }),
                    None => Ok(()),
                };
                if let Err(e) = done {
                    log::warn!("power: {e:#}");
                }
                held = Some(want);
                look = plan_now.is_some().then(|| (now + Duration::from_secs(3), 0));
            }
            if let Some((at, tries)) = look
                && now >= at
            {
                look = None;
                let s = machine::state(Path::new("/"));
                if let Some(p) = &plan_now
                    && helper()
                    && tries < 2
                    && !missing(&p.all, &s).empty()
                {
                    log::info!("power: something put it back, again");
                    if let Err(e) = limits(&p.all) {
                        log::warn!("power: {e:#}");
                    }
                    look = Some((now + Duration::from_secs(3), tries + 1));
                }
            }
            // The files may tell of limits that something has undone (a
            // profile there and back, the firmware by itself).
            let limit = plan_now.as_ref().and_then(|p| p.all.tdp).filter(|_| look.is_none() && next.is_none() && now >= watch_from);
            let over = limit.filter(|l| crate::bar::drawn().is_some_and(|w| crate::power::beyond(l, w as f32)));
            match over {
                None => above = None,
                Some(l) if now - *above.get_or_insert(now) >= Duration::from_secs(8) => {
                    log::info!("power: more is drawn than {l:?} allows, set again");
                    if helper()
                        && let Err(e) = ask(&Change { tdp: Some(l), ..Change::default() })
                    {
                        log::warn!("power: {e:#}");
                    }
                    above = None;
                    // If it does not help, not over and over.
                    watch_from = now + Duration::from_secs(60);
                }
                Some(_) => {}
            }
        }
    };
    for (name, f) in [("power-events", Box::new(watch) as Box<dyn FnOnce() + Send>), ("power", Box::new(follow))] {
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
            log::warn!("{name}: {e}");
        }
    }
}

// ------------------------------------------------------------ the page

pub fn page(l: &Lang) -> Value {
    let store = match Store::load() {
        Ok(s) => s,
        Err(e) => return json!({ "title": l.t("Performance", "Производительность"), "items": [{ "type": "text", "text": format!("{e:#}") }] }),
    };
    let front = front();
    let class = front.as_ref().map(|f| f.0.clone());
    let mut page = page_of(l, &store, &machine::state(Path::new("/")), front, helper(), base());
    if let Some(items) = page["items"].as_array_mut() {
        let at = items.iter().position(|i| i["type"] == "header").unwrap_or(items.len());
        let hz = crate::screen::monitors().into_iter().find(|m| m.focused).map_or(60.0, |m| m.hz);
        let can = crate::hud::ready().then(|| class.as_deref().map_or(Limited::No, crate::hud::limited));
        items.splice(at..at, fps_items(l, store.choice(class.as_deref()).fps, hz, can));
    }
    // The watts and the frames are chosen together.
    if let (Some(link), Some(items)) = (crate::frames::link(l), page["items"].as_array_mut()) {
        let at = items.iter().position(|i| i["type"] == "header").unwrap_or(items.len());
        items.insert(at, link);
    }
    page
}

/// The limit of frames. `can`: None: the layer that does it isn't there.
fn fps_items(l: &Lang, fps: Option<u32>, hz: f64, can: Option<Limited>) -> Vec<Value> {
    let hint = match can {
        None => l.t("The Vulkan layer that does it is not installed here", "Здесь не установлен слой Vulkan, который это делает"),
        Some(Limited::Yes) => l.t("Works at once, in the running game too", "Действует сразу, прямо в запущенной игре"),
        Some(Limited::Older) => l.t("Works from this game's next start", "Для этой игры заработает со следующего запуска"),
        Some(Limited::Waits) => l.t(
            "On in Lenta, but the game was started without it: close the game, then restart Steam in its “Shell” tab in Lenta",
            "В Lenta включено, но игра запущена без этого: закрой её и перезапусти Steam на вкладке «Шелл» у игры в Lenta",
        ),
        Some(Limited::No) => l.t(
            "Works in games that have it turned on in Lenta: the game's “Shell” tab",
            "Действует в играх, где это включено в Lenta: вкладка «Шелл» у игры",
        ),
    };
    let mut items = vec![json!({ "type": "toggle", "id": "fps_on", "label": l.t("Limit the frames", "Ограничить кадры"),
        "value": fps.is_some(), "hint": hint, "disabled": can.is_none() && fps.is_none() })];
    if let Some(f) = fps {
        let hz = hz.round().max(FPS_LEAST as f64) as u32;
        let even: Vec<String> = (1..=hz).filter(|d| hz.is_multiple_of(*d)).map(|d| hz / d).take_while(|f| *f >= 20).map(|f| f.to_string()).collect();
        items.push(json!({ "type": "slider", "id": "fps", "label": l.t("Frames a second, up to", "Кадров в секунду, не больше"),
            "value": f.min(hz), "min": FPS_LEAST, "max": hz, "step": 1, "unit": "",
            "hint": format!("{} {hz} {}: {}", l.t("Smoothest on this screen of", "Ровнее всего на этом экране,"), l.t("Hz", "Гц"), even.join(", ")) }));
    }
    items
}

fn page_of(l: &Lang, store: &Store, s: &State, front: Option<(String, String)>, helper: bool, system: Option<String>) -> Value {
    let class = front.as_ref().map(|f| f.0.as_str());
    let choice = store.choice(class);
    let p = plan(choice, s);
    let want = p.as_ref().map(|p| p.all.clone()).unwrap_or_default();
    let w = l.t(" W", " Вт");
    let mut items = Vec::new();
    if !helper {
        items.push(json!({ "type": "text", "text": l.t(
            "The power service isn't installed yet: the ready profiles work through the system's own, the rest is only shown.",
            "Служба питания ещё не установлена: готовые профили работают через системные, остальное только показывается.") }));
    }
    if crate::saver::on() {
        items.push(json!({ "type": "text", "text": l.t(
            "The saver is on and holds the least power; what is chosen here waits till it is off.",
            "Включена экономия, она держит минимальный TDP. Выбранное здесь вернётся, когда её выключишь.") }));
    }
    let options: Vec<Value> = PROFILES
        .iter()
        .map(|(id, en, ru)| {
            let note = match (s.range, *id) {
                (None, _) => String::new(),
                (_, "own") => choice.own(s.ac).tdp.map(|t| format!("{t}{w}")).unwrap_or_default(),
                (Some(r), id) => format!("{}{w}", watts(id, &from(&r, s.held), s.ac)),
            };
            json!({ "value": id, "label": l.t(en, ru), "note": note })
        })
        .collect();
    items.push(json!({ "type": "choice", "look": "tiles", "id": "profile", "label": l.t("Profile", "Профиль"),
                       "value": shown_profile(&choice.profile, system), "options": options }));
    if let Some((class, name)) = &front {
        let on = store.apps.contains_key(class);
        items.push(json!({ "type": "toggle", "id": "pin", "label": format!("{} {name}", l.t("Remember for", "Запомнить для")), "value": on,
            "hint": if on { l.t("It has a profile of its own", "У него свой профиль") }
                    else { l.t("Now the common profile holds", "Сейчас действует общий профиль") } }));
    }
    let source = if s.ac { l.t("plugged in", "от сети") } else { l.t("on battery", "от батареи") };
    if let Some(r) = s.range {
        let t = want.tdp.or(s.tdp).unwrap_or(r.min);
        let now = s.tdp.map(|t| format!("{} {}{w}, ", l.t("Now", "Сейчас"), t.sustained)).unwrap_or_default();
        items.push(json!({ "type": "slider", "id": "tdp", "label": "TDP", "value": t.sustained,
            "min": r.min.sustained, "max": r.max.sustained, "step": 1, "unit": w, "disabled": !helper,
            "hint": format!("{now}{source}") }));
        let all_on = s.smt != Some(false) && s.cores.iter().all(|c| c.on);
        if let Some(h) = s.held.filter(|h| t.sustained < *h && all_on) {
            items.push(json!({ "type": "text", "text": match l.0 {
                false => format!("With every core busy it draws about {h} W all the same. To hold less, switch some of the cores off."),
                true => format!("Когда заняты все ядра, всё равно выйдет около {h} Вт. Чтобы удержать меньше, отключи часть ядер."),
            } }));
        }
        items.push(json!({ "type": "header", "text": l.t("In detail", "Подробнее") }));
        for (id, en, ru, v, lo, hi) in [
            ("slow", "Peak for minutes", "Пик на минуты", t.slow, r.min.slow, r.max.slow),
            ("fast", "Peak for moments", "Пик на мгновения", t.fast, r.min.fast, r.max.fast),
        ] {
            items.push(json!({ "type": "slider", "id": id, "label": l.t(en, ru), "value": v, "min": lo, "max": hi,
                               "step": 1, "unit": w, "disabled": !helper }));
        }
    } else {
        items.push(json!({ "type": "text", "text": l.t("No way to set the TDP was found on this device.",
                                                       "На этом устройстве не нашлось способа менять TDP.") }));
        items.push(json!({ "type": "header", "text": l.t("In detail", "Подробнее") }));
    }
    if let Some(b) = s.boost {
        items.push(json!({ "type": "toggle", "id": "boost", "label": l.t("Processor boost", "Ускорение процессора"),
            "value": want.boost.unwrap_or(b), "disabled": !helper,
            "hint": l.t("Off: cooler, and more watts for the graphics", "Без него прохладнее, и видеокарте достаётся больше ватт") }));
    }
    if let Some(link) = cores_link(l, s) {
        items.push(link);
    } else if let Some(c) = s.cpu {
        items.push(json!({ "type": "slider", "id": "cpu", "label": l.t("Processor, up to", "Процессор, не выше"),
            "value": want.cpu.unwrap_or(c), "min": machine::CPU.0, "max": machine::CPU.1, "step": 5, "unit": "%", "disabled": !helper }));
    }
    if let Some((now, lo, hi)) = s.gpu {
        items.push(json!({ "type": "slider", "id": "gpu", "label": l.t("Graphics, up to", "Видеокарта, не выше"),
            "value": want.gpu.unwrap_or(now), "min": lo, "max": hi, "step": 100, "unit": l.t(" MHz", " МГц"), "disabled": !helper }));
    }
    if let Some(c) = s.charge {
        items.push(json!({ "type": "header", "text": l.t("Battery", "Батарея") }));
        items.push(json!({ "type": "slider", "id": "charge", "label": l.t("Charge up to", "Заряжать до"),
            "value": store.charge.unwrap_or(c), "min": machine::CHARGE.0, "max": machine::CHARGE.1, "step": 5, "unit": "%", "disabled": !helper,
            "hint": l.t("80% makes the battery last more years", "80% продлевает жизнь батареи") }));
    }
    if !store.apps.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("With a profile of their own", "Свой профиль у приложений") }));
        for (class, a) in &store.apps {
            let name = PROFILES.iter().find(|p| p.0 == a.choice.profile).map_or("", |p| l.t(p.1, p.2));
            items.push(json!({ "type": "button", "id": format!("unpin:{class}"), "label": a.name, "hint": name,
                               "text": l.t("Forget", "Забыть") }));
        }
    }
    json!({ "title": l.t("Performance", "Производительность"), "items": items, "refresh": 2000 })
}

/// The page of the cores.
pub const CORES: &str = "cores";
/// A core this near to the fastest one is a fast one.
const FAST: f32 = 0.9;

fn is_fast(c: &CoreNow, all: &[CoreNow]) -> bool {
    let top = all.iter().map(|c| c.core.max).max().unwrap_or(0);
    c.core.max as f32 >= top as f32 * FAST
}

/// Its fast cores and the rest: numbers in `all`. One kind only: no rest.
fn kinds(all: &[CoreNow]) -> [Vec<usize>; 2] {
    let (a, b) = (0..all.len()).partition(|i| is_fast(&all[*i], all));
    [a, b]
}

fn cores_link(l: &Lang, s: &State) -> Option<Value> {
    if s.cores.is_empty() {
        return None;
    }
    let on = s.cores.iter().filter(|c| c.on).count();
    let of = l.t("of", "из");
    let mut value = format!("{on} {of} {}", s.cores.len());
    if s.smt == Some(false) {
        value += l.t(", one thread each", ", по одному потоку");
    }
    Some(json!({ "type": "link", "page": CORES, "label": l.t("Processor cores", "Ядра процессора"), "value": value }))
}

pub fn cores_page(l: &Lang) -> Value {
    let store = Store::load().unwrap_or_default();
    cores_page_of(l, &store, &machine::state(Path::new("/")), front(), helper())
}

fn cores_page_of(l: &Lang, store: &Store, s: &State, front: Option<(String, String)>, helper: bool) -> Value {
    let title = l.t("Processor cores", "Ядра процессора");
    let choice = store.choice(front.as_ref().map(|f| f.0.as_str()));
    let own = if choice.profile == "own" { choice.own(s.ac) } else { Own::default() };
    let mut items = Vec::new();
    if s.cores.is_empty() {
        return json!({ "title": title, "items": [{ "type": "text", "text": l.t("Nothing is known of the cores here.", "О ядрах этого процессора ничего не узнать.") }] });
    }
    items.push(json!({ "type": "text", "text": if helper { l.t(
        "Fewer cores hold a low TDP better, and leave more watts to the graphics. A heavy game may need them all.",
        "С меньшим числом ядер проще удержать низкий TDP, и видеокарте достаётся больше ватт. Тяжёлой игре могут понадобиться все.") }
        else { l.t("The power service isn't installed: the cores are only shown.", "Служба питания не установлена: ядра только показываются.") } }));
    if s.smt.is_some() {
        items.push(json!({ "type": "toggle", "id": "smt", "label": l.t("Virtual threads", "Виртуальные потоки"), "value": own.smt.unwrap_or(true), "disabled": !helper,
            "hint": l.t("Two threads on each core instead of one (SMT)", "По два потока на ядро вместо одного (SMT)") }));
    }
    items.push(json!({ "type": "toggle", "id": "apart", "label": l.t("Each core its own speed", "У каждого ядра своя частота"), "value": own.apart, "disabled": !helper }));
    let want: Vec<CoreWant> = s.cores.iter().map(|c| own.core(c)).collect();
    let on = want.iter().filter(|w| w.on).count();
    let ghz = |m: u32| format!("{:.1}", m as f32 / 1000.0).replace('.', l.t(".", ","));
    let unit = l.t(" MHz", " МГц");
    let kinds = kinds(&s.cores);
    let one_kind = kinds[1].is_empty();
    for (k, these) in kinds.iter().enumerate().filter(|k| !k.1.is_empty()) {
        let max = these.iter().map(|i| s.cores[*i].core.max).max().unwrap_or(0);
        let name = match (one_kind, k) {
            (true, _) => l.t("Cores", "Ядра"),
            (_, 0) => l.t("Fast cores", "Быстрые ядра"),
            _ => l.t("Efficient cores", "Экономные ядра"),
        };
        items.push(json!({ "type": "header", "text": format!("{name}, {} {} {}", l.t("up to", "до"), ghz(max), l.t("GHz", "ГГц")) }));
        let min = these.iter().map(|i| s.cores[*i].core.min).max().unwrap_or(0);
        let now = these.iter().map(|i| want[*i].mhz).max().unwrap_or(max);
        items.push(json!({ "type": "slider", "id": format!("mhz:{k}"), "label": l.t("All of them, up to", "Все вместе, не выше"),
            "value": now, "min": step(min), "max": max, "step": STEP, "unit": unit, "disabled": !helper }));
        for i in these {
            let (c, w) = (&s.cores[*i], &want[*i]);
            let label = format!("{} {}", l.t("Core", "Ядро"), i + 1);
            let last = w.on && on <= machine::CORES_LEAST;
            let hint = if c.cpu() == 0 {
                l.t("The system stands on it: always on", "На нём держится система, поэтому всегда включено")
            } else if last {
                l.t("At least two stay on", "Хотя бы два должны работать")
            } else {
                ""
            };
            items.push(json!({ "type": "toggle", "id": format!("core:{}", c.cpu()), "label": label, "value": w.on, "hint": hint,
                "disabled": !helper || c.cpu() == 0 || last }));
            if w.on && own.apart {
                items.push(json!({ "type": "slider", "id": format!("mhz:{k}:{}", c.cpu()), "label": format!("{label}, {}", l.t("up to", "не выше")),
                    "value": w.mhz, "min": step(c.core.min), "max": c.core.max, "step": STEP, "unit": unit, "disabled": !helper }));
            }
        }
    }
    if own.smt.is_some() || own.apart || !own.cores.is_empty() || own.cpu.is_some() {
        items.push(json!({ "type": "button", "id": "cores_back", "label": l.t("As they come", "Вернуть все ядра"), "text": l.t("Reset", "Сбросить"), "disabled": !helper }));
    }
    json!({ "title": title, "items": items, "refresh": 2000 })
}

const STEP: u32 = 100;

fn step(mhz: u32) -> u32 {
    mhz.div_ceil(STEP) * STEP
}

/// A change on the page of the cores.
fn change_cores(o: &mut Own, s: &State, id: &str, v: &Value) -> Result<()> {
    if id == "cores_back" {
        (o.smt, o.cpu) = (None, None);
        o.cores.clear();
        o.apart = false;
        return Ok(());
    }
    if id == "apart" {
        o.apart = v.as_bool().context("on or off")?;
        if !o.apart {
            // One for all of a kind again: what the slider of them shows.
            for (k, these) in kinds(&s.cores).iter().enumerate() {
                if let Some(m) = these.iter().map(|i| o.core(&s.cores[*i]).mhz).max() {
                    change_cores(o, s, &format!("mhz:{k}"), &json!(m))?;
                }
            }
        }
        return Ok(());
    }
    if id == "smt" {
        o.smt = Some(v.as_bool().context("on or off")?).filter(|on| !on);
        return Ok(());
    }
    // The limit common to all of before becomes each one's.
    if let Some(p) = o.cpu.take() {
        for c in &s.cores {
            o.cores.entry(c.cpu().to_string()).or_default().mhz.get_or_insert(c.core.max * p / 100);
        }
    }
    let of = |cpu: &str| s.cores.iter().find(|c| c.cpu().to_string() == cpu).context("no such core");
    if let Some(cpu) = id.strip_prefix("core:") {
        if of(cpu)?.cpu() == 0 {
            bail!("core 0 is always on");
        }
        o.cores.entry(cpu.to_owned()).or_default().off = !v.as_bool().context("on or off")?;
        if s.cores.iter().filter(|c| o.core(c).on).count() < machine::CORES_LEAST.min(s.cores.len()) {
            bail!("at least {} cores stay on", machine::CORES_LEAST);
        }
    } else if let Some(which) = id.strip_prefix("mhz:") {
        let mhz = v.as_f64().map(|f| f.round().max(0.0) as u32).context("a number")?;
        let (kind, one) = which.split_once(':').map_or((which, None), |(k, c)| (k, Some(c)));
        let these: Vec<&CoreNow> = match one {
            Some(cpu) => vec![of(cpu)?],
            None => kinds(&s.cores).get(kind.parse::<usize>()?).context("no such cores")?.iter().map(|i| &s.cores[*i]).collect(),
        };
        for c in these {
            // At the top there is no limit.
            o.cores.entry(c.cpu().to_string()).or_default().mhz = Some(mhz.max(c.core.min)).filter(|m| *m < c.core.max);
        }
    } else {
        bail!("{id}?");
    }
    o.cores.retain(|_, c| *c != OwnCore::default());
    Ok(())
}

/// For the list of sections.
pub fn nav_value(l: &Lang) -> String {
    let store = Store::load().unwrap_or_default();
    PROFILES.iter().find(|p| p.0 == store.usual.profile).map_or(String::new(), |p| l.t(p.1, p.2).to_owned())
}

pub fn set(l: &Lang, id: &str, v: &Value) -> Value {
    let done = Store::load().and_then(|mut store| {
        change(&mut store, &machine::state(Path::new("/")), front(), id, v)?;
        store.save()
    });
    match done {
        Ok(()) => json!({}),
        Err(e) => json!({ "error": format!("{}: {e:#}", l.t("Not saved", "Не сохранено")) }),
    }
}

pub fn press(l: &Lang, id: &str) -> Value {
    match id.strip_prefix("unpin:") {
        Some(class) => set(l, "unpin", &json!(class)),
        None if id == "cores_back" => set(l, id, &Value::Null),
        None => json!({}),
    }
}

fn change(store: &mut Store, s: &State, front: Option<(String, String)>, id: &str, v: &Value) -> Result<()> {
    let number = || v.as_f64().map(|f| f.round().max(0.0) as u32).context("a number");
    let class = front.as_ref().map(|f| f.0.as_str());
    match id {
        "pin" => {
            let (class, name) = front.context("no app in front")?;
            if v.as_bool() == Some(true) {
                // It starts as what holds now.
                let mut choice = store.usual.clone();
                if choice.profile.is_empty() {
                    choice.profile = "balanced".into();
                }
                store.apps.insert(class, App { name, choice });
            } else {
                store.apps.remove(&class);
            }
        }
        "unpin" => {
            store.apps.remove(v.as_str().unwrap_or_default());
        }
        "fps_on" => {
            let hz = crate::screen::monitors().into_iter().find(|m| m.focused).map_or(60.0, |m| m.hz);
            let half = (hz / 2.0).round().max(30.0) as u32;
            store.choice_mut(class).fps = v.as_bool().context("on or off")?.then_some(half);
        }
        "fps" => store.choice_mut(class).fps = Some(number()?.max(FPS_LEAST)),
        "charge" => store.charge = Some(number()?.clamp(machine::CHARGE.0, machine::CHARGE.1)),
        "profile" => {
            let p = v.as_str().filter(|v| PROFILES.iter().any(|p| p.0 == *v)).context("no such profile")?;
            let c = store.choice_mut(class);
            if p == "own" && c.own(s.ac) == Own::default() {
                let now = as_own(c, s);
                *c.own_mut(s.ac) = now;
            }
            c.profile = p.to_owned();
        }
        _ if matches!(id, "tdp" | "slow" | "fast" | "boost" | "cpu" | "gpu" | "smt" | "apart" | "cores_back") || id.starts_with("core:") || id.starts_with("mhz:") => {
            let c = store.choice_mut(class);
            // Touching anything makes it one's own, from what holds now.
            if c.profile != "own" {
                let now = as_own(c, s);
                *c.own_mut(s.ac) = now;
                c.profile = "own".into();
            }
            let o = c.own_mut(s.ac);
            match id {
                "tdp" => {
                    o.tdp = Some(number()?);
                    // The peaks go along with it.
                    (o.slow, o.fast) = (None, None);
                }
                "slow" => o.slow = Some(number()?),
                "fast" => o.fast = Some(number()?),
                "boost" => o.boost = Some(v.as_bool().context("on or off")?),
                // At the top there is no limit.
                "cpu" => o.cpu = Some(number()?).filter(|p| *p < 100),
                "gpu" => o.gpu = Some(number()?).filter(|m| s.gpu.is_none_or(|g| *m < g.2)),
                _ => change_cores(o, s, id, v)?,
            }
        }
        _ => bail!("{id}?"),
    }
    Ok(())
}

/// What holds now, as settings of one's own.
fn as_own(c: &Choice, s: &State) -> Own {
    let all = plan(c, s).map(|p| p.all).unwrap_or(Change { tdp: s.tdp, boost: s.boost, ..Change::default() });
    Own { tdp: all.tdp.map(|t| t.sustained), boost: all.boost.filter(|b| !b), ..Own::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lim(sustained: u32, slow: u32, fast: u32) -> Limits {
        Limits { sustained, slow, fast }
    }

    fn ally(ac: bool) -> State {
        State {
            ac,
            way: Some("firmware attributes"),
            range: Some(Range { min: lim(7, 13, 19), max: lim(35, 45, 55) }),
            held: Some(7),
            tdp: Some(lim(17, 21, 26)),
            usual: Some(lim(17, 21, 26)),
            boost: Some(true),
            cpu: Some(100),
            gpu: Some((2900, 600, 2900)),
            charge: Some(100),
            ..State::default()
        }
    }

    /// Three fast cores and five efficient ones.
    fn with_cores() -> State {
        let core = |i: u32| {
            let max = if i < 3 { 5090 } else { 3324 };
            CoreNow { core: machine::Core { threads: vec![i, i + 8], min: 623, max }, on: true, mhz: max, top: max }
        };
        State { smt: Some(true), cores: (0..8).map(core).collect(), ..ally(false) }
    }

    #[test]
    fn frames_no_more_than() {
        let (mut st, s) = (Store::default(), ally(false));
        change(&mut st, &s, None, "profile", &json!("quiet")).unwrap();
        let watts = plan(&st.usual, &s);
        change(&mut st, &s, None, "fps", &json!(40)).unwrap();
        // The profile stays; a game remembered begins with the common limit.
        assert_eq!((plan(&st.usual, &s), st.usual.fps, st.usual.profile.as_str()), (watts, Some(40), "quiet"));
        change(&mut st, &s, game(), "pin", &json!(true)).unwrap();
        change(&mut st, &s, game(), "fps", &json!(3)).unwrap();
        let class = game().unwrap().0;
        assert_eq!((st.choice(Some(&class)).fps, st.choice(Some("other")).fps), (Some(FPS_LEAST), Some(40)));
        assert_eq!(toml::from_str::<Store>(&toml::to_string(&st).unwrap()).unwrap(), st);
        change(&mut st, &s, game(), "fps_on", &json!(false)).unwrap();
        assert_eq!(st.choice(Some(&class)).fps, None);
        let items = fps_items(&Lang(true), Some(40), 59.999, Some(Limited::Yes));
        assert_eq!((items[1]["max"].as_u64(), items[1]["hint"].as_str()), (Some(60), Some("Ровнее всего на этом экране, 60 Гц: 60, 30, 20")));
        assert_eq!(fps_items(&Lang(true), None, 60.0, None).len(), 1);
    }

    #[test]
    fn cores_of_ones_own() {
        let (mut st, s) = (Store::default(), with_cores());
        change(&mut st, &s, None, "profile", &json!("balanced")).unwrap();
        // As they come: nothing to do.
        let m = missing(&plan(&st.usual, &s).unwrap().all, &s);
        assert_eq!((m.cores, m.smt, m.cpu), (None, None, None));
        for (id, v) in [("smt", json!(false)), ("core:1", json!(false)), ("mhz:1", json!(2000)), ("mhz:0:2", json!(4000))] {
            change(&mut st, &s, None, id, &v).unwrap();
        }
        let back: Store = toml::from_str(&toml::to_string(&st).unwrap()).unwrap();
        assert_eq!(back, st);
        let all = plan(&st.usual, &s).unwrap().all;
        assert_eq!((all.smt, all.cpu), (Some(false), None));
        let w = all.cores.unwrap();
        assert_eq!(w.iter().map(|w| (w.on, w.mhz)).collect::<Vec<_>>()[..4], [(true, 5090), (false, 5090), (true, 4000), (true, 2000)]);
        // Never the first, nor all but one; an app without them has all.
        assert!(change(&mut st, &s, None, "core:9", &json!(false)).is_err());
        assert!(change(&mut st, &s, None, "core:0", &json!(false)).is_err());
        for i in 2..7 {
            change(&mut st, &s, None, &format!("core:{i}"), &json!(false)).unwrap();
        }
        assert!(change(&mut st, &s, None, "core:7", &json!(false)).is_err());
        let quiet = Choice { profile: "quiet".into(), ..Choice::default() };
        assert!(plan(&quiet, &s).unwrap().all.cores.unwrap().iter().all(|w| w.on));
        assert!(untouched(&s).all.cores.unwrap().iter().all(|w| w.on));
        change(&mut st, &s, None, "cores_back", &Value::Null).unwrap();
        assert!(st.usual.own(false).cores.is_empty() && st.usual.own(false).smt.is_none());
    }

    #[test]
    fn the_cores_page() {
        let (mut st, s) = (Store::default(), with_cores());
        change(&mut st, &s, None, "core:3", &json!(false)).unwrap();
        let v = cores_page_of(&Lang(true), &st, &s, None, true);
        let items = v["items"].as_array().unwrap();
        let get = |id: &str| items.iter().find(|i| i["id"] == id);
        let heads: Vec<&str> = items.iter().filter(|i| i["type"] == "header").filter_map(|i| i["text"].as_str()).collect();
        assert_eq!(heads, ["Быстрые ядра, до 5,1 ГГц", "Экономные ядра, до 3,3 ГГц"]);
        assert_eq!((&get("core:0").unwrap()["disabled"], &get("core:3").unwrap()["value"]), (&json!(true), &json!(false)));
        assert!(get("mhz:1:4").is_none() && get("mhz:1").is_some() && get("cores_back").is_some());
        for (id, v) in [("apart", json!(true)), ("mhz:1:4", json!(1500)), ("mhz:0:1", json!(4000))] {
            change(&mut st, &s, None, id, &v).unwrap();
        }
        let v = cores_page_of(&Lang(true), &st, &s, None, true);
        let has = |id: &str| v["items"].as_array().unwrap().iter().any(|i| i["id"] == id);
        assert!(has("mhz:1:4") && !has("mhz:1:3"));
        // Together again: as the common slider shows, the one off stays off.
        change(&mut st, &s, None, "apart", &json!(false)).unwrap();
        let own = st.usual.own(false);
        assert_eq!((own.core(&s.cores[4]).mhz, own.core(&s.cores[1]).mhz, own.core(&s.cores[3]).on), (3324, 5090, false));
        // The common limit of before is each one's.
        let mut old = Own { cpu: Some(50), ..Own::default() };
        assert_eq!(old.core(&s.cores[0]).mhz, 2545);
        change_cores(&mut old, &s, "mhz:1", &json!(3324)).unwrap();
        assert_eq!((old.core(&s.cores[0]).mhz, old.core(&s.cores[4]).mhz, old.cpu), (2545, 3324, None));
    }

    fn game() -> Option<(String, String)> {
        Some(("steam_app_1".into(), "A Game".into()))
    }

    #[test]
    fn saver_holds_the_least() {
        let p = plan(&Choice { profile: SAVER.into(), ..Choice::default() }, &ally(false)).unwrap();
        assert_eq!((p.base, p.all.tdp.unwrap().sustained), ("power-saver", 7));
        // It is not on the page, nor to be chosen.
        assert!(change(&mut Store::default(), &ally(false), None, "profile", &json!(SAVER)).is_err());
    }

    #[test]
    fn ready_profiles() {
        let r = ally(false).range.unwrap();
        let w = |p, ac| watts(p, &r, ac);
        assert_eq!((w("quiet", false), w("balanced", false), w("fast", false)), (13, 17, 25));
        assert_eq!((w("quiet", true), w("balanced", true), w("fast", true)), (13, 25, 35));
        let deck = Range { min: lim(3, 3, 3), max: lim(15, 15, 15) };
        assert_eq!((watts("quiet", &deck, false), watts("fast", &deck, false)), (6, 15));
    }

    #[test]
    fn nothing_chosen_nothing_wanted() {
        assert_eq!(plan(&Choice::default(), &ally(false)), None);
        assert_eq!(untouched(&ally(false)).all.tdp, Some(lim(17, 21, 26)));
        assert!(missing(&untouched(&ally(false)).all, &ally(false)).empty());
    }

    #[test]
    fn touching_a_slider_makes_it_own() {
        let (mut st, s) = (Store::default(), ally(false));
        change(&mut st, &s, None, "profile", &json!("quiet")).unwrap();
        change(&mut st, &s, None, "boost", &json!(false)).unwrap();
        // From the quiet one's watts.
        assert_eq!(st.usual.profile, "own");
        let p = plan(&st.usual, &s).unwrap();
        assert_eq!((p.all.tdp.unwrap().sustained, p.all.boost), (13, Some(false)));
        let quiet = Choice { profile: "quiet".into(), ..Choice::default() };
        assert_eq!(plan(&quiet, &s).unwrap().all.boost, None);
        change(&mut st, &s, None, "fast", &json!(50)).unwrap();
        assert_eq!(plan(&st.usual, &s).unwrap().all.tdp.unwrap().fast, 50);
        // Its own again once the sustained one is moved.
        change(&mut st, &s, None, "tdp", &json!(20)).unwrap();
        let t = plan(&st.usual, &s).unwrap().all.tdp.unwrap();
        assert_eq!(t, s.range.unwrap().with_peaks(20));
        // Plugged in: the same till set apart.
        let ac = ally(true);
        assert_eq!(plan(&st.usual, &ac).unwrap().all.tdp.unwrap().sustained, 20);
        change(&mut st, &ac, None, "tdp", &json!(30)).unwrap();
        assert_eq!(plan(&st.usual, &ac).unwrap().all.tdp.unwrap().sustained, 30);
        assert_eq!(plan(&st.usual, &s).unwrap().all.tdp.unwrap().sustained, 20);
    }

    #[test]
    fn an_app_keeps_its_own() {
        let (mut st, s) = (Store::default(), ally(false));
        change(&mut st, &s, game(), "profile", &json!("balanced")).unwrap();
        change(&mut st, &s, game(), "pin", &json!(true)).unwrap();
        change(&mut st, &s, game(), "profile", &json!("fast")).unwrap();
        assert_eq!(st.choice(Some("steam_app_1")).profile, "fast");
        assert_eq!(st.choice(Some("firefox")).profile, "balanced");
        assert_eq!(st.choice(None).profile, "balanced");
        // Through the file and back.
        let back: Store = toml::from_str(&toml::to_string(&st).unwrap()).unwrap();
        assert_eq!(back, st);
        change(&mut st, &s, None, "unpin", &json!("steam_app_1")).unwrap();
        assert_eq!(st.choice(Some("steam_app_1")).profile, "balanced");
    }

    #[test]
    fn saved_limits_fit_another_range() {
        let r = Range { min: lim(7, 13, 19), max: lim(20, 25, 30) };
        for (w, slow, fast) in [(35, Some(45), Some(55)), (3, Some(1), Some(1)), (20, Some(13), Some(19))] {
            assert!(r.allows(&peaks(&r, w, Some(7), slow, fast)), "{w} {slow:?} {fast:?}");
        }
    }

    #[test]
    fn lower_than_holds_is_ones_own_wish() {
        let low = Range { min: lim(5, 5, 5), max: lim(35, 45, 55) };
        let s = State { range: Some(low), ..ally(false) };
        let was = State { range: Some(Range { min: lim(7, 7, 7), max: low.max }), ..ally(false) };
        // The ready ones and the saver are as they were.
        for p in ["quiet", "balanced", "fast", SAVER] {
            let c = Choice { profile: p.into(), ..Choice::default() };
            assert_eq!(plan(&c, &s), plan(&c, &was), "{p}");
        }
        let mut st = Store::default();
        change(&mut st, &s, None, "tdp", &json!(5)).unwrap();
        assert_eq!(plan(&st.usual, &s).unwrap().all.tdp, Some(lim(5, 5, 5)));
        change(&mut st, &s, None, "tdp", &json!(7)).unwrap();
        assert_eq!(plan(&st.usual, &s).unwrap().all.tdp, Some(lim(7, 7, 7)));
    }

    #[test]
    fn only_what_differs_is_sent() {
        let s = ally(false);
        let c = Choice { profile: "fast".into(), ..Choice::default() };
        let m = missing(&plan(&c, &s).unwrap().all, &s);
        assert_eq!(m, Change { tdp: Some(s.range.unwrap().with_peaks(25)), ..Change::default() });
    }

    #[test]
    fn the_systems_profile_until_one_is_chosen() {
        assert_eq!(shown_profile("", Some("performance".into())), "fast");
        assert_eq!(shown_profile("", Some("power-saver".into())), "quiet");
        assert_eq!(shown_profile("", None), "");
        assert_eq!(shown_profile("own", Some("balanced".into())), "own");
    }

    #[test]
    fn the_page_without_the_helper() {
        let v = page_of(&Lang(true), &Store::default(), &ally(false), game(), false, None);
        let items = v["items"].as_array().unwrap();
        let get = |id: &str| items.iter().find(|i| i["id"] == id).unwrap();
        assert_eq!(get("tdp")["disabled"], true);
        assert_eq!(get("profile")["options"][0]["note"], "13 Вт");
        assert_eq!(get("pin")["label"], "Запомнить для A Game");
    }
}
