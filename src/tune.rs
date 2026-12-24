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

use crate::lenta::Lang;
use crate::machine::{self, Change, State};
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
}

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
                cpu: s.cpu.map(|_| 100),
                gpu: s.gpu.map(|(_, _, hi)| hi),
                charge: None,
                fans: None,
                revive: None,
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
            cpu: s.cpu.map(|_| own.cpu.unwrap_or(100).clamp(machine::CPU.0, machine::CPU.1)),
            gpu: s.gpu.map(|(_, lo, hi)| own.gpu.unwrap_or(hi).clamp(lo, hi)),
            charge: None,
            fans: None,
            revive: None,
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
        gpu: want.gpu.filter(|w| s.gpu.map(|g| g.0) != Some(*w)),
        charge: want.charge.filter(|w| s.charge != Some(*w)),
        fans: None,
        revive: None,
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
        loop {
            let wait = if next.is_some() || look.is_some() { Duration::from_millis(300) } else { Duration::from_secs(1) };
            let woken = rx.recv_timeout(wait).is_ok();
            while rx.try_recv().is_ok() {}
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
    let mut page = page_of(l, &store, &machine::state(Path::new("/")), front(), helper(), base());
    // The watts and the frames are chosen together.
    if let (Some(link), Some(items)) = (crate::frames::link(l), page["items"].as_array_mut()) {
        let at = items.iter().position(|i| i["type"] == "header").unwrap_or(items.len());
        items.insert(at, link);
    }
    page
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
        if let Some(h) = s.held.filter(|h| t.sustained < *h) {
            items.push(json!({ "type": "text", "text": match l.0 {
                false => format!("With every core busy it draws about {h} W all the same: the processor cannot go any slower."),
                true => format!("Когда заняты все ядра, всё равно выйдет около {h} Вт: медленнее процессор не умеет."),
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
    if let Some(c) = s.cpu {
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
        "tdp" | "slow" | "fast" | "boost" | "cpu" | "gpu" => {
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
                _ => o.gpu = Some(number()?).filter(|m| s.gpu.is_none_or(|g| *m < g.2)),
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
        }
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
