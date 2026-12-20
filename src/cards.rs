//! Cards the dock's items show when pointed at (src/popup.rs draws them as
//! its lists): the clock's month, the battery's state, what is open on a
//! workspace. Read again now and then, not every frame.

use crate::icons::Pic;
use crate::settings::{Kind, Line};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Which card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Card {
    Clock,
    Battery,
    Desk(i64),
}

static KEPT: Mutex<Option<HashMap<Card, (Instant, Vec<Line>)>>> = Mutex::new(None);

/// Its lines, read at most once a second.
pub fn lines(c: Card) -> Vec<Line> {
    let mut g = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let all = g.get_or_insert_with(HashMap::new);
    if let Some((t, l)) = all.get(&c)
        && t.elapsed() < Duration::from_secs(1)
    {
        return l.clone();
    }
    let l = match c {
        Card::Clock => crate::today::page().into_iter().map(|l| Line { off: true, ..l }).collect(),
        Card::Battery => battery(),
        Card::Desk(ws) => desk(ws),
    };
    all.insert(c, (Instant::now(), l.clone()));
    l
}

/// Opened anew: read now, the month this one.
pub fn fresh(c: Card) {
    if c == Card::Clock {
        crate::today::turn(0);
    }
    if let Some(all) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        all.remove(&c);
    }
}

/// The month turned on the card.
pub fn turn(by: i32) {
    crate::today::turn(by);
    fresh_only(Card::Clock);
}

fn fresh_only(c: Card) {
    if let Some(all) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        all.remove(&c);
    }
}

fn line(key: &str, label: &str, kind: Kind) -> Line {
    Line { key: key.into(), label: label.into(), hint: String::new(), off: false, kind }
}

// ------------------------------------------------------------ battery

/// The battery's numbers, as sysfs has them (µWh and µW; µAh and µA times
/// the voltage on those that count charge).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Power {
    pub pct: u8,
    pub status: String,
    pub now: Option<f64>,
    pub full: Option<f64>,
    pub design: Option<f64>,
    pub rate: Option<f64>,
    pub cycles: Option<u32>,
}

fn power() -> Option<Power> {
    let read = |p: &str| std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned());
    for e in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let p = e.path().to_string_lossy().into_owned();
        if read(&format!("{p}/type")).as_deref() != Some("Battery") || read(&format!("{p}/scope")).as_deref() == Some("Device") {
            continue;
        }
        let num = |f: &str| read(&format!("{p}/{f}")).and_then(|v| v.parse::<f64>().ok());
        let volts = num("voltage_now").map(|v| v / 1e6);
        // Wh, W.
        let energy = |e: &str, c: &str| num(e).map(|v| v / 1e6).or_else(|| Some(num(c)? / 1e6 * volts?));
        return Some(Power {
            pct: num("capacity")? as u8,
            status: read(&format!("{p}/status")).unwrap_or_default(),
            now: energy("energy_now", "charge_now"),
            full: energy("energy_full", "charge_full"),
            design: energy("energy_full_design", "charge_full_design"),
            rate: energy("power_now", "current_now").map(f64::abs).filter(|w| *w > 0.05),
            cycles: num("cycle_count").map(|c| c as u32).filter(|c| *c > 0),
        });
    }
    None
}

/// "1 ч 05 мин", "25 мин".
fn span(hours: f64) -> String {
    let m = (hours * 60.0).round() as u64;
    if m >= 60 { format!("{} ч {:02} мин", m / 60, m % 60) } else { format!("{m} мин") }
}

pub fn power_lines(p: &Power) -> Vec<Line> {
    let charging = p.status == "Charging";
    let state = match p.status.as_str() {
        "Charging" => "заряжается",
        "Discharging" => "от батареи",
        "Full" => "заряжена",
        "Not charging" => "на зарядке, не заряжается",
        _ => "",
    };
    let mut out = vec![line("pct", "Батарея", Kind::Info(if state.is_empty() { format!("{} %", p.pct) } else { format!("{} %, {state}", p.pct) }))];
    if let (Some(rate), Some(now)) = (p.rate, p.now) {
        let left = if charging { p.full.map(|f| (f - now).max(0.0) / rate) } else { (p.status == "Discharging").then_some(now / rate) };
        if let Some(h) = left.filter(|h| *h < 48.0) {
            out.push(line("left", if charging { "До полной" } else { "Осталось" }, Kind::Info(format!("≈ {}", span(h)))));
        }
        if charging || p.status == "Discharging" {
            out.push(line("rate", if charging { "Заряд идёт" } else { "Расход" }, Kind::Info(format!("{rate:.1} Вт"))));
        }
    }
    if let (Some(full), Some(design)) = (p.full, p.design.filter(|d| *d > 0.0)) {
        out.push(line("wear", "Ёмкость", Kind::Info(format!("{full:.1} из {design:.1} Вт·ч, {:.0} %", full / design * 100.0))));
    }
    if let Some(c) = p.cycles {
        out.push(line("cycles", "Циклов заряда", Kind::Info(c.to_string())));
    }
    out
}

fn battery() -> Vec<Line> {
    match power() {
        Some(p) => power_lines(&p),
        None => vec![line("none", "Батареи нет", Kind::Text)],
    }
}

// ------------------------------------------------------------ workspace

static ICONS: Mutex<Option<HashMap<String, Option<Pic>>>> = Mutex::new(None);

fn icon(class: &str) -> Option<Pic> {
    let mut g = ICONS.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(HashMap::new)
        .entry(class.to_owned())
        .or_insert_with(|| crate::icons::of(class, 48).map(Pic::new))
        .clone()
}

/// A window on it: address, class, title, focused last (lower first).
#[derive(Debug, Clone, PartialEq)]
pub struct Win {
    pub address: String,
    pub class: String,
    pub title: String,
    pub order: i64,
}

pub fn wins_on(clients: &serde_json::Value, ws: i64) -> Vec<Win> {
    let mut out: Vec<Win> = clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["workspace"]["id"].as_i64() == Some(ws) && c["mapped"].as_bool() != Some(false))
        .map(|c| Win {
            address: c["address"].as_str().unwrap_or_default().to_owned(),
            class: c["class"].as_str().unwrap_or_default().to_owned(),
            title: c["title"].as_str().unwrap_or_default().to_owned(),
            order: c["focusHistoryID"].as_i64().unwrap_or(i64::MAX),
        })
        .collect();
    out.sort_by_key(|w| w.order);
    out
}

fn desk(ws: i64) -> Vec<Line> {
    let clients = crate::hypr::request_blocking("j/clients").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let wins = wins_on(&clients, ws);
    let mut out = vec![line("head", &format!("Рабочий стол {ws}"), Kind::Header)];
    if wins.is_empty() {
        out.push(line("empty", "Пусто", Kind::Text));
    }
    for w in wins {
        let name = crate::icons::name_of(&w.class).unwrap_or_else(|| w.class.clone());
        let (label, hint) = if w.title.is_empty() || w.title == name { (name, String::new()) } else { (w.title, name) };
        out.push(Line {
            key: format!("w:{}", w.address),
            label,
            hint,
            off: false,
            kind: Kind::Item { pic: icon(&w.class), alert: false, menu: false, open: false },
        });
    }
    out
}

/// A window's line was clicked: to it.
pub fn go(key: &str) -> bool {
    let Some(address) = key.strip_prefix("w:") else { return false };
    let lua = format!("hl.dsp.focus({{ window = {} }})", crate::hypr::lua_str(&format!("address:{address}")));
    if let Err(e) = crate::hypr::request_blocking(&format!("dispatch {lua}")) {
        log::warn!("card: to {address}: {e:#}");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_battery_told() {
        let p = Power { pct: 14, status: "Discharging".into(), now: Some(10.153), full: Some(73.513), design: Some(80.003), rate: Some(9.815), cycles: None };
        let l = power_lines(&p);
        let info = |k: &str| l.iter().find(|l| l.key == k).map(|l| match &l.kind {
            Kind::Info(v) => v.clone(),
            _ => String::new(),
        });
        assert_eq!(info("pct").as_deref(), Some("14 %, от батареи"));
        assert_eq!(info("left").as_deref(), Some("≈ 1 ч 02 мин"));
        assert_eq!(info("rate").as_deref(), Some("9.8 Вт"));
        assert_eq!(info("wear").as_deref(), Some("73.5 из 80.0 Вт·ч, 92 %"));
        assert_eq!(info("cycles"), None);
        // Charging: till full.
        let c = Power { status: "Charging".into(), rate: Some(30.0), ..p.clone() };
        let l = power_lines(&c);
        assert!(l.iter().any(|l| l.key == "left" && l.label == "До полной" && l.kind == Kind::Info("≈ 2 ч 07 мин".into())));
        // Full on the charger: no rate, no time.
        let f = Power { status: "Full".into(), rate: None, ..p };
        assert_eq!(power_lines(&f).iter().map(|l| l.key.as_str()).collect::<Vec<_>>(), ["pct", "wear"]);
    }

    #[test]
    fn windows_of_a_workspace() {
        let c = serde_json::json!([
            {"address": "0x1", "class": "a", "title": "A", "workspace": {"id": 2}, "focusHistoryID": 3},
            {"address": "0x2", "class": "b", "title": "B", "workspace": {"id": 2}, "focusHistoryID": 0},
            {"address": "0x3", "class": "c", "title": "C", "workspace": {"id": 4}, "focusHistoryID": 1},
        ]);
        let w = wins_on(&c, 2);
        assert_eq!(w.iter().map(|w| w.address.as_str()).collect::<Vec<_>>(), ["0x2", "0x1"]);
        assert!(wins_on(&c, 7).is_empty());
    }
}
