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
    /// The power limit and what the chip draws.
    Tdp,
    /// Bluetooth gear.
    Devices,
    Net,
    Layout,
    /// What the pad does now.
    Mode,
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
        // Pressed in places of their own, not all over.
        Card::Clock => crate::today::page()
            .into_iter()
            .map(|l| match l.kind {
                Kind::Link { .. } => line("wx:set", "", Kind::Button { text: "Погода: выбрать город".into(), danger: false }),
                _ => Line { off: true, ..l },
            })
            .collect(),
        Card::Battery => battery(),
        Card::Desk(ws) => desk(ws),
        Card::Tdp => tdp(),
        Card::Devices => devices(),
        Card::Net => net_lines(&crate::link::known()),
        Card::Layout => layouts(),
        Card::Mode => mode(),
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
    forget(Card::Clock);
}

/// Read it again when next shown: it changed.
pub fn forget(c: Card) {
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

pub fn icon(class: &str) -> Option<Pic> {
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

/// A workspace as it looks: its monitor, that one's width to its height, and
/// the windows, the topmost last.
#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    pub ws: i64,
    pub output: String,
    pub wide: f32,
    pub wins: Vec<Spot>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub address: String,
    /// Its stable id, for its picture.
    pub id: String,
    /// Left, top, width, height, of the monitor's.
    pub at: [f32; 4],
    pub pic: Option<Pic>,
}

/// On a canvas all of it, not only what the screen looks at.
fn gathered(mut wins: Vec<Spot>, canvas: bool) -> Vec<Spot> {
    if canvas && let Some((k, x, y)) = crate::desks::whole(wins.iter().map(|w| w.at)) {
        for w in &mut wins {
            w.at = [w.at[0] * k + x, w.at[1] * k + y, w.at[2] * k, w.at[3] * k];
        }
    }
    wins
}

/// `spaces`, `mons`, `clients`: as Hyprland tells of them.
pub fn map(spaces: &serde_json::Value, mons: &serde_json::Value, clients: &serde_json::Value, ws: i64) -> Option<Map> {
    let mons = mons.as_array()?;
    let on = spaces.as_array().into_iter().flatten().find(|s| s["id"].as_i64() == Some(ws)).and_then(|s| s["monitor"].as_str());
    let m = mons.iter().find(|m| on.is_some_and(|o| m["name"] == o)).or_else(|| mons.iter().find(|m| m["focused"] == true)).or(mons.first())?;
    let f = |k: &str| m[k].as_f64().unwrap_or(0.0) as f32;
    let scale = f("scale").max(0.1);
    let (w, h) = (f("width") / scale, f("height") / scale);
    let (w, h) = if m["transform"].as_i64().unwrap_or(0) % 2 == 1 { (h, w) } else { (w, h) };
    if w < 1.0 || h < 1.0 {
        return None;
    }
    let mut wins: Vec<&serde_json::Value> =
        clients.as_array().into_iter().flatten().filter(|c| c["workspace"]["id"].as_i64() == Some(ws) && c["mapped"].as_bool() != Some(false)).collect();
    // Full-screen over floating over tiled; of each, the last in focus.
    wins.sort_by_key(|c| (c["fullscreen"].as_i64().unwrap_or(0) > 0, c["floating"] == true, std::cmp::Reverse(c["focusHistoryID"].as_i64().unwrap_or(i64::MAX))));
    let wins = wins
        .into_iter()
        .map(|c| {
            let n = |k: &str, i: usize| c[k][i].as_f64().unwrap_or(0.0) as f32;
            Spot {
                address: c["address"].as_str().unwrap_or_default().to_owned(),
                id: stable(c),
                at: [(n("at", 0) - f("x")) / w, (n("at", 1) - f("y")) / h, n("size", 0) / w, n("size", 1) / h],
                pic: c["class"].as_str().and_then(icon),
            }
        })
        .collect();
    let wins = gathered(wins, crate::config::Config::load().pc_canvas);
    Some(Map { ws, output: m["name"].as_str().unwrap_or_default().to_owned(), wide: w / h, wins })
}

/// A window's stable id, as the captures know it.
pub fn stable(c: &serde_json::Value) -> String {
    c["stableId"].as_str().map(str::to_owned).unwrap_or_else(|| c["stableId"].to_string())
}

fn desk(ws: i64) -> Vec<Line> {
    let ask = |what: &str| crate::hypr::request_blocking(what).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).unwrap_or_default();
    let clients = ask("j/clients");
    let wins = wins_on(&clients, ws);
    let mut out = vec![line("head", &format!("Рабочий стол {ws}"), Kind::Header)];
    let thumbs = crate::thumbs::Mode::of(&crate::config::Config::load().desk_thumbs) != crate::thumbs::Mode::Off;
    if thumbs && let Some(m) = map(&ask("j/workspaces"), &ask("j/monitors"), &clients, ws) {
        out.push(line("map", "", Kind::Desk(m)));
    }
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

/// A line of a card was clicked: to a window ("w:"), to a layout ("k:"), to
/// a workspace ("d:").
/// None: not a card's; else whether the card is done with.
pub fn go(key: &str) -> Option<bool> {
    if let Some(i) = key.strip_prefix("k:").and_then(|i| i.parse().ok()) {
        crate::bar::set_layout(i);
        return Some(false);
    }
    if let Some(what) = key.strip_prefix("wx:") {
        if what == "set" {
            crate::actions::ask(crate::chord::Action::Panel(crate::weather::PAGE));
            return Some(true);
        }
        crate::weather::turn(what == "days");
        return Some(false);
    }
    if let Some(ws) = key.strip_prefix("d:").and_then(|i| i.parse().ok()) {
        crate::actions::ask(crate::chord::Action::WsGo(ws));
        return Some(true);
    }
    let address = key.strip_prefix("w:")?;
    let lua = format!("hl.dsp.focus({{ window = {} }})", crate::hypr::lua_str(&format!("address:{address}")));
    if let Err(e) = crate::hypr::request_blocking(&format!("dispatch {lua}")) {
        log::warn!("card: to {address}: {e:#}");
    }
    Some(true)
}

// ------------------------------------------------------------ power limit

fn tdp() -> Vec<Line> {
    let Some((d, _)) = crate::bar::now() else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(t) = d.tdp {
        out.push(line("limit", "Лимит мощности", Kind::Info(if d.saver { format!("{t} Вт, энергосбережение") } else { format!("{t} Вт") })));
    }
    // The graphs the control panel has (src/load.rs), those of the chip.
    let load = crate::load::page();
    let mut graphs: Vec<Line> = ["watts", "cpu", "gpu"].iter().filter_map(|k| load.iter().find(|l| l.key == *k).cloned()).collect();
    if graphs.is_empty() {
        graphs.extend(load.into_iter().filter(|l| l.key == "wait"));
    }
    out.extend(graphs);
    out
}

// ------------------------------------------------------------ gear

fn kind_word(kind: &str) -> &'static str {
    match kind {
        "headset" | "headphones" => "наушники",
        "gaming-input" => "геймпад",
        "mouse" => "мышь",
        "keyboard" => "клавиатура",
        "speakers" => "колонка",
        "phone" => "телефон",
        _ => "устройство",
    }
}

/// Bluetooth audio by its name: the codec it plays with.
fn codecs() -> HashMap<String, String> {
    let v = crate::outs::listed();
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let p = &s["properties"];
            Some((p["device.description"].as_str()?.to_owned(), p["api.bluez5.codec"].as_str()?.to_uppercase()))
        })
        .collect()
}

pub fn gear_lines(devs: &[crate::bar::Device], codecs: &HashMap<String, String>) -> Vec<Line> {
    let mut out = Vec::new();
    for (i, d) in devs.iter().enumerate() {
        let pct = match d.pair {
            Some((other, true)) => format!("Л {} %, П {other} %", d.pct),
            Some((other, false)) => format!("{} % и {other} %", d.pct),
            None => format!("{} %", d.pct),
        };
        out.push(line(&format!("d{i}"), &d.name, Kind::Info(format!("{} · {pct}", kind_word(&d.kind)))));
        if let Some(c) = codecs.get(&d.name) {
            out.push(line(&format!("c{i}"), "Кодек", Kind::Info(c.clone())));
        }
    }
    if out.is_empty() {
        out.push(line("none", "Устройств с батареей нет", Kind::Text));
    }
    out
}

fn devices() -> Vec<Line> {
    let devs = crate::bar::now().map(|n| n.0.devices).unwrap_or_default();
    gear_lines(&devs, &if devs.is_empty() { HashMap::new() } else { codecs() })
}

// ------------------------------------------------------------ the network

pub fn net_lines(k: &crate::link::Known) -> Vec<Line> {
    use crate::link::Way;
    let (label, words) = match k.link.way {
        Way::None => ("Сеть", "адаптера нет".to_owned()),
        Way::Off => ("Wi-Fi", "выключен".to_owned()),
        Way::Down => ("Сеть", "не подключена".to_owned()),
        Way::Joining => ("Подключается", k.name.clone()),
        Way::Wire => ("Кабель", k.name.clone()),
        Way::Wifi(_) => ("Wi-Fi", k.name.clone()),
    };
    let mut out = vec![line("way", label, Kind::Info(words))];
    if !matches!(k.link.way, Way::Wire | Way::Wifi(_)) {
        return out;
    }
    if k.link.stuck {
        out.push(line("out", "Интернет", Kind::Info(if k.portal { "нужно войти в сеть через браузер" } else { "нет доступа" }.into())));
    }
    if let Some(s) = k.signal {
        let band = match k.freq {
            Some(..3000) => " · 2.4 ГГц",
            Some(..5925) => " · 5 ГГц",
            Some(_) => " · 6 ГГц",
            None => "",
        };
        out.push(line("signal", "Сигнал", Kind::Info(format!("{s} %{band}"))));
    }
    if let Some(s) = k.speed {
        out.push(line("speed", "Скорость связи", Kind::Info(format!("{s} Мбит/с"))));
    }
    if let Some(a) = &k.address {
        out.push(line("address", "Адрес", Kind::Info(a.clone())));
    }
    out
}

// ------------------------------------------------------------ layouts

pub fn layout_name(xkb: &str) -> String {
    match xkb {
        "us" => "English (US)",
        "gb" => "English (UK)",
        "ru" => "Русская",
        "ua" => "Українська",
        "by" => "Беларуская",
        "kz" => "Қазақша",
        "de" => "Deutsch",
        "fr" => "Français",
        "es" => "Español",
        "it" => "Italiano",
        "pl" => "Polski",
        "jp" => "日本語",
        other => return other.to_uppercase(),
    }
    .to_owned()
}

fn layouts() -> Vec<Line> {
    let Some(k) = crate::bar::keyboards() else { return vec![line("none", "Раскладка одна", Kind::Text)] };
    let mut out: Vec<Line> = k
        .xkb
        .iter()
        .enumerate()
        .map(|(i, x)| Line {
            key: format!("k:{i}"),
            label: layout_name(x),
            hint: String::new(),
            off: false,
            kind: Kind::Act { depth: 0, mark: Some(i == k.on), more: None },
        })
        .collect();
    out.push(line("keys", "Следующая", Kind::Info(crate::hotkeys::words("layout").unwrap_or_else(|| "—".into()))));
    out
}

// ------------------------------------------------------------ the pad

/// What a stick does in its mode, and the buttons of its side.
fn stick_word(mode: &str, right: bool) -> String {
    let (b, t) = if right { ("RB", "RT") } else { ("LB", "LT") };
    match mode {
        "finger" => format!("палец · {b} касание, {t} долгое"),
        "mouse" => format!("мышь · {b} клик, {t} правый"),
        "scroll" => format!("прокрутка · {b} средний, {t} быстрее"),
        _ => "не занят".into(),
    }
}

pub fn mode_lines(mode: crate::bar::PadMode, cfg: &crate::config::Config) -> Vec<Line> {
    use crate::bar::PadMode;
    let mut out = Vec::new();
    let sticks = |out: &mut Vec<Line>, (r, l): (String, String)| {
        out.push(line("left", "Левый стик", Kind::Info(stick_word(&l, false))));
        out.push(line("right", "Правый стик", Kind::Info(stick_word(&r, true))));
    };
    match mode {
        PadMode::Games => {
            out.push(line("head", "Игра", Kind::Header));
            out.push(line("what", "Кнопки и стики получает игра или программа; шелл слушает только аккорды с Guide.", Kind::Text));
            out.push(line("on", "Режим стиков", Kind::Info("Guide + R3".into())));
        }
        PadMode::Sticks => {
            out.push(line("head", "Режим стиков", Kind::Header));
            sticks(&mut out, cfg.stick_modes());
            out.push(line("off", "Выйти", Kind::Info("B или Guide + R3".into())));
        }
        PadMode::Desk => {
            out.push(line("head", "Режим ПК", Kind::Header));
            sticks(&mut out, (cfg.desk_right.clone(), cfg.desk_left.clone()));
        }
    }
    out
}

fn mode() -> Vec<Line> {
    let m = crate::bar::now().map_or(crate::bar::PadMode::Games, |n| n.1);
    mode_lines(m, &crate::config::Config::load())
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
    fn gear_and_the_pad() {
        let d = |kind: &str, name: &str, pct, pair| crate::bar::Device { kind: kind.into(), name: name.into(), pct, pair };
        let codecs = HashMap::from([("Buds".to_owned(), "AAC".to_owned())]);
        let l = gear_lines(&[d("headphones", "Buds", 90, Some((80, true))), d("gaming-input", "Pad", 40, None)], &codecs);
        let words: Vec<(&str, String)> = l.iter().map(|l| (l.label.as_str(), match &l.kind { Kind::Info(v) => v.clone(), _ => String::new() })).collect();
        assert_eq!(words, [("Buds", "наушники · Л 90 %, П 80 %".into()), ("Кодек", "AAC".into()), ("Pad", "геймпад · 40 %".into())]);
        assert_eq!(gear_lines(&[], &codecs)[0].kind, Kind::Text);

        let mut cfg = crate::config::Config::default();
        (cfg.stick_right, cfg.stick_left) = (Some("mouse".into()), Some("scroll".into()));
        let l = mode_lines(crate::bar::PadMode::Sticks, &cfg);
        assert!(l.iter().any(|l| l.label == "Правый стик" && l.kind == Kind::Info("мышь · RB клик, RT правый".into())));
        assert!(l.iter().any(|l| l.label == "Левый стик" && l.kind == Kind::Info("прокрутка · LB средний, LT быстрее".into())));
        assert_eq!(layout_name("ru"), "Русская");
        assert_eq!(layout_name("de(neo)"), "DE(NEO)");
    }

    #[test]
    fn the_network_told() {
        use crate::link::{Known, Link, Way};
        let k = Known {
            link: Link { way: Way::Wifi(3), stuck: true },
            name: "Home".into(),
            signal: Some(78),
            freq: Some(5180),
            speed: Some(866),
            address: Some("10.0.0.2".into()),
            portal: false,
        };
        let l = net_lines(&k);
        assert_eq!(l.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(), ["way", "out", "signal", "speed", "address"]);
        assert_eq!(l[2].kind, Kind::Info("78 % · 5 ГГц".into()));
        assert_eq!(net_lines(&Known::default()).len(), 1);
    }

    #[test]
    fn a_workspace_drawn() {
        let mons = serde_json::json!([
            {"name": "A", "x": 0, "y": 0, "width": 1000, "height": 500, "scale": 1.0, "transform": 0, "focused": true},
            {"name": "B", "x": 1000, "y": 0, "width": 2000, "height": 1000, "scale": 2.0, "transform": 0, "focused": false},
        ]);
        let spaces = serde_json::json!([{"id": 2, "monitor": "B"}]);
        let c = serde_json::json!([
            {"address": "0x1", "stableId": "s1", "workspace": {"id": 2}, "floating": true, "focusHistoryID": 5, "at": [1250, 125], "size": [500, 250]},
            {"address": "0x2", "stableId": "s2", "workspace": {"id": 2}, "floating": false, "focusHistoryID": 0, "at": [1000, 0], "size": [1000, 500]},
        ]);
        let m = map(&spaces, &mons, &c, 2).unwrap();
        assert_eq!((m.output.as_str(), m.wide), ("B", 2.0));
        assert_eq!(m.wins.iter().map(|w| (w.id.as_str(), w.at)).collect::<Vec<_>>(), [("s2", [0.0, 0.0, 1.0, 1.0]), ("s1", [0.25, 0.25, 0.5, 0.5])]);
        // Empty and not there yet: the monitor in focus.
        assert_eq!(map(&spaces, &mons, &c, 7).map(|m| (m.output, m.wins.len())), Some(("A".into(), 0)));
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
