//! The weather beside the calendar: now, by the hour, for the week. From
//! open-meteo.com, for the city chosen in the settings and no other place:
//! where one is, is never guessed. Asked for only while it is looked at, at
//! most twice an hour; the last answer is kept on disk and shown meanwhile.

use crate::config::{self, Config};
use crate::lenta::Lang;
use crate::settings::{Kind, Line};
use anyhow::Context;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, pos2, vec2};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Its settings.
pub const PAGE: &str = "weather";

const FRESH: i64 = 30 * 60;
/// Older than this it is no longer the weather.
const STALE: i64 = 12 * 3600;
const AGAIN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
struct Hour {
    at: i64,
    temp: f32,
    code: u8,
    light: bool,
    /// Chance of rain or snow, %.
    wet: u8,
}

#[derive(Debug, Clone, PartialEq)]
struct Day {
    at: i64,
    code: u8,
    low: f32,
    high: f32,
    wet: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Forecast {
    /// When it was asked for, and how far the city's clock is from UTC.
    got: i64,
    shift: i64,
    temp: f32,
    feels: f32,
    code: u8,
    light: bool,
    wind: f32,
    hours: Vec<Hour>,
    days: Vec<Day>,
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    Waiting,
    Failed,
    Here(Arc<Forecast>),
}

/// What is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    city: String,
    state: State,
    pub week: bool,
    /// The hour it is.
    now: i64,
}

#[derive(Default)]
struct Store {
    place: Option<[f64; 2]>,
    got: Option<Arc<Forecast>>,
    busy: bool,
    tried: Option<Instant>,
}

static STORE: Mutex<Store> = Mutex::new(Store { place: None, got: None, busy: false, tried: None });

fn store() -> std::sync::MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn kept() -> PathBuf {
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache");
    std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()).map_or_else(home, PathBuf::from).join("pad-shell/weather.json")
}

/// The answer to `url`: only https, not long, not for ever.
fn fetch(url: &str) -> anyhow::Result<Value> {
    let out = std::process::Command::new("curl").args(["-sSf", "--proto", "=https", "--max-time", "10", "--max-filesize", "1000000", "--url", url]).output().context("curl")?;
    anyhow::ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn url(at: [f64; 2]) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.2}&longitude={:.2}&timezone=auto&timeformat=unixtime&wind_speed_unit=ms&forecast_days=7\
         &current=temperature_2m,apparent_temperature,weather_code,is_day,wind_speed_10m\
         &hourly=temperature_2m,weather_code,is_day,precipitation_probability\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max",
        at[0], at[1]
    )
}

fn read(v: &Value, got: i64) -> Option<Forecast> {
    let c = &v["current"];
    let list = |of: &Value, k: &str| of[k].as_array().cloned().unwrap_or_default();
    let (h, d) = (&v["hourly"], &v["daily"]);
    let [temp, code, light, wet] = ["temperature_2m", "weather_code", "is_day", "precipitation_probability"].map(|k| list(h, k));
    let [dcode, high, low, dwet] = ["weather_code", "temperature_2m_max", "temperature_2m_min", "precipitation_probability_max"].map(|k| list(d, k));
    let f = |a: &[Value], i: usize| a.get(i).and_then(Value::as_f64).map(|v| v as f32);
    let n = |a: &[Value], i: usize| f(a, i).unwrap_or(0.0) as u8;
    let hours: Vec<Hour> = list(h, "time")
        .iter()
        .enumerate()
        .filter_map(|(i, t)| Some(Hour { at: t.as_i64()?, temp: f(&temp, i)?, code: n(&code, i), light: n(&light, i) == 1, wet: n(&wet, i) }))
        .collect();
    let days: Vec<Day> =
        list(d, "time").iter().enumerate().filter_map(|(i, t)| Some(Day { at: t.as_i64()?, code: n(&dcode, i), low: f(&low, i)?, high: f(&high, i)?, wet: n(&dwet, i) })).collect();
    let num = |k: &str| c[k].as_f64().map(|v| v as f32);
    let temp = num("temperature_2m")?;
    (!hours.is_empty() && !days.is_empty()).then(|| Forecast {
        got,
        shift: v["utc_offset_seconds"].as_i64().unwrap_or(0),
        temp,
        feels: num("apparent_temperature").unwrap_or(temp),
        code: num("weather_code").unwrap_or(0.0) as u8,
        light: num("is_day") != Some(0.0),
        wind: num("wind_speed_10m").unwrap_or(0.0),
        hours,
        days,
    })
}

/// As it is known now; asks for more if that is old.
fn look(at: [f64; 2]) -> State {
    let mut s = store();
    if s.place != Some(at) {
        let old = std::fs::read(kept()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(|v| v["place"] == json!(at));
        *s = Store { place: Some(at), got: old.and_then(|v| read(&v["said"], v["got"].as_i64()?)).map(Arc::new), busy: false, tried: None };
    }
    let age = s.got.as_ref().map(|g| (now() - g.got).abs());
    if !s.busy && age.is_none_or(|a| a > FRESH) && s.tried.is_none_or(|t| t.elapsed() > AGAIN) {
        (s.busy, s.tried) = (true, Some(Instant::now()));
        let _ = std::thread::Builder::new().name("weather".into()).spawn(move || ask(at));
    }
    match &s.got {
        Some(g) if age.is_some_and(|a| a < STALE) => State::Here(g.clone()),
        _ if s.busy => State::Waiting,
        _ => State::Failed,
    }
}

fn ask(at: [f64; 2]) {
    let t = now();
    let said = fetch(&url(at)).and_then(|v| read(&v, t).map(|f| (v, f)).context("an answer without a forecast"));
    {
        let mut s = store();
        // Another city was chosen meanwhile.
        if s.place != Some(at) {
            return;
        }
        s.busy = false;
        match said {
            Ok((v, f)) => {
                s.got = Some(Arc::new(f));
                let p = kept();
                let _ = p.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(p, json!({ "place": at, "got": t, "said": v }).to_string());
            }
            Err(e) => log::warn!("weather: {e:#}"),
        }
    }
    crate::cards::forget(crate::cards::Card::Clock);
    crate::media::tell();
}

/// Its line for the calendar's page; None: no city chosen.
pub fn line() -> Option<Line> {
    let cfg = Config::load();
    let at = cfg.weather_at?;
    let v = View { city: cfg.weather_city.clone(), state: look(at), week: cfg.weather_week, now: now() / 3600 * 3600 };
    Some(Line { key: "weather".into(), label: String::new(), hint: String::new(), off: false, kind: Kind::Weather(Box::new(v)) })
}

/// The hours or the week.
pub fn turn(week: bool) {
    if let Err(e) = config::set("weather_week", toml_edit::value(week)) {
        log::warn!("weather: {e:#}");
    }
    crate::cards::forget(crate::cards::Card::Clock);
}

// ------------------------------------------------------------ settings

pub fn nav_value(l: &Lang) -> String {
    let cfg = Config::load();
    if cfg.weather_at.is_some() { cfg.weather_city } else { l.t("off", "выкл").into() }
}

pub fn page(l: &Lang) -> Value {
    page_with(l, "", Vec::new())
}

fn page_with(l: &Lang, asked: &str, found: Vec<Value>) -> Value {
    let cfg = Config::load();
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "Shown beside the calendar: point at the clock on the dock, or open \"Today\" in the control panel. The forecast is open-meteo.com's: it is told only the chosen city.",
        "Показывается рядом с календарём: наведите на часы в доке или откройте «Сегодня» в панели управления. Прогноз берётся с open-meteo.com, туда уходит только выбранный город.") })];
    items.push(json!({ "type": "input", "id": "weather_find", "label": l.t("Find a city", "Найти город"), "value": asked }));
    if !found.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("Found", "Нашлось") }));
        items.extend(found);
    }
    if cfg.weather_at.is_some() {
        items.push(json!({ "type": "header", "text": l.t("Now", "Сейчас") }));
        items.push(json!({ "type": "button", "id": "weather_off", "label": cfg.weather_city, "text": l.t("Remove", "Убрать") }));
        items.push(json!({ "type": "choice", "id": "weather_week", "label": l.t("Show", "Показывать"), "value": if cfg.weather_week { "week" } else { "hours" }, "options": [
            { "value": "hours", "label": l.t("By the hour", "По часам") },
            { "value": "week", "label": l.t("For the week", "На неделю") },
        ] }));
    }
    json!({ "title": l.t("Weather", "Погода"), "items": items })
}

/// For a web address.
fn quoted(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Buttons for the cities of an answer. All of one is in its id: what was
/// found is kept nowhere.
fn cities(l: &Lang, v: &Value) -> Vec<Value> {
    v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c["name"].as_str()?;
            let (lat, lon) = (c["latitude"].as_f64()?, c["longitude"].as_f64()?);
            let of: Vec<&str> = [&c["admin1"], &c["country"]].iter().filter_map(|x| x.as_str()).filter(|x| *x != name).collect();
            Some(json!({ "type": "button", "id": format!("weather_at:{lat:.2}:{lon:.2}:{name}"), "label": name, "hint": of.join(", "), "text": l.t("Choose", "Выбрать") }))
        })
        .collect()
}

pub fn set(l: &Lang, id: &str, v: &Value) -> Value {
    match id {
        "weather_find" => {
            let q = v.as_str().unwrap_or_default().trim();
            if q.is_empty() {
                return page(l);
            }
            let lang = l.t("en", "ru");
            match fetch(&format!("https://geocoding-api.open-meteo.com/v1/search?count=8&language={lang}&name={}", quoted(q))) {
                Ok(v) => match cities(l, &v) {
                    all if all.is_empty() => page_with(l, q, vec![json!({ "type": "text", "text": l.t("No such city. Try another spelling.", "Такого города не нашлось. Попробуйте написать иначе.") })]),
                    all => page_with(l, q, all),
                },
                Err(e) => json!({ "error": format!("{}: {e:#}", l.t("Could not ask", "Не удалось спросить")) }),
            }
        }
        "weather_week" => {
            turn(v.as_str() == Some("week"));
            page(l)
        }
        _ => page(l),
    }
}

fn chosen(id: &str) -> Option<([f64; 2], &str)> {
    let mut p = id.strip_prefix("weather_at:")?.splitn(3, ':');
    let (lat, lon) = (p.next()?.parse::<f64>().ok()?, p.next()?.parse::<f64>().ok()?);
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some(([lat, lon], p.next()?))
}

pub fn press(l: &Lang, id: &str) -> Value {
    let r = match chosen(id) {
        Some((at, name)) => config::set_all([
            ("weather_city".to_owned(), toml_edit::value(name)),
            ("weather_at".to_owned(), toml_edit::value(at.iter().copied().collect::<toml_edit::Array>())),
        ]),
        None if id == "weather_off" => config::set_all(["weather_city", "weather_at"].map(|k| (k.to_owned(), toml_edit::Item::None))),
        None => Ok(()),
    };
    match r {
        Ok(()) => page(l),
        Err(e) => json!({ "error": format!("{}: {e:#}", l.t("Not saved", "Не сохранено")) }),
    }
}

// ------------------------------------------------------------ drawing

/// WMO's codes in words.
fn words(code: u8) -> &'static str {
    match code {
        0 => "Ясно",
        1 => "Малооблачно",
        2 => "Переменная облачность",
        3 => "Пасмурно",
        45 | 48 => "Туман",
        51..=55 => "Морось",
        56 | 57 => "Ледяная морось",
        61 | 80 => "Небольшой дождь",
        63 | 81 => "Дождь",
        65 | 82 => "Сильный дождь",
        66 | 67 => "Ледяной дождь",
        71 | 85 => "Небольшой снег",
        73 => "Снег",
        75 | 86 => "Сильный снег",
        77 => "Снежная крупа",
        95 => "Гроза",
        96 | 99 => "Гроза с градом",
        _ => "Облачно",
    }
}

/// "+3°", "0°", "−12°".
fn degrees(t: f32) -> String {
    match t.round() as i32 {
        0 => "0°".into(),
        t if t > 0 => format!("+{t}°"),
        t => format!("−{}°", -t),
    }
}

/// The hour of the day and the weekday (Monday 0) by the city's clock.
fn local(at: i64, shift: i64) -> (i64, usize) {
    let t = at + shift;
    (t.rem_euclid(86400) / 3600, (t.div_euclid(86400) + 3).rem_euclid(7) as usize)
}

const FG: Color32 = Color32::from_rgb(236, 240, 248);
const DIM: Color32 = Color32::from_rgb(160, 168, 184);
const SUN: Color32 = Color32::from_rgb(255, 200, 84);
const MOON: Color32 = Color32::from_rgb(250, 226, 160);
const CLOUD: Color32 = Color32::from_rgb(196, 204, 220);
const GREY: Color32 = Color32::from_rgb(150, 160, 180);
const RAIN: Color32 = Color32::from_rgb(116, 178, 255);
const SNOW: Color32 = Color32::from_rgb(232, 242, 255);

/// The sky, `s` across.
fn sky(p: &Painter, c: Pos2, s: f32, code: u8, light: bool) {
    let sun = |c: Pos2, s: f32| {
        if light {
            p.circle_filled(c, s * 0.22, SUN);
            for i in 0..8 {
                let v = egui::Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                p.line_segment([c + v * s * 0.32, c + v * s * 0.44], Stroke::new(s * 0.075, SUN));
            }
            return;
        }
        // Between two arcs; the line about it smooths its edge.
        let (r, n) = (s * 0.34, 16);
        let turn = |a: f32| egui::Vec2::angled(a - 0.6);
        let at = |i: usize| -1.9 + 3.8 * i as f32 / n as f32;
        let out: Vec<Pos2> = (0..=n).map(|i| c - turn(at(i)) * r).collect();
        let (a, b) = (out[0], out[n]);
        let far = turn(0.0) * r * 0.42;
        let inner: Vec<Pos2> = (0..=n).map(|i| { let k = i as f32 / n as f32; a + (b - a) * k - far * 4.0 * k * (1.0 - k) * 0.55 }).collect();
        let mut m = egui::Mesh::default();
        for (o, i) in out.iter().zip(&inner) {
            m.colored_vertex(*o, MOON);
            m.colored_vertex(*i, MOON);
        }
        for i in 0..n as u32 {
            m.add_triangle(i * 2, i * 2 + 1, i * 2 + 2);
            m.add_triangle(i * 2 + 1, i * 2 + 3, i * 2 + 2);
        }
        p.add(m);
        p.add(egui::Shape::closed_line(out.into_iter().chain(inner.into_iter().rev()).collect(), Stroke::new(1.0, MOON)));
    };
    let cloud = |c: Pos2, s: f32, col: Color32| {
        p.circle_filled(c + vec2(-0.2, 0.06) * s, s * 0.16, col);
        p.circle_filled(c + vec2(0.0, -0.06) * s, s * 0.22, col);
        p.circle_filled(c + vec2(0.22, 0.05) * s, s * 0.17, col);
        p.rect_filled(Rect::from_min_max(c + vec2(-0.2, 0.02) * s, c + vec2(0.22, 0.22) * s), 0.0, col);
    };
    let drops = |n: i32, col: Color32, snow: bool| {
        for i in 0..n {
            let x = (i as f32 - (n - 1) as f32 / 2.0) * 0.2;
            let at = c + vec2(x, 0.34 + if i % 2 == 1 { 0.06 } else { 0.0 }) * s;
            if snow {
                p.circle_filled(at, s * 0.055, col);
            } else {
                p.line_segment([at + vec2(0.035, -0.09) * s, at + vec2(-0.035, 0.09) * s], Stroke::new(s * 0.07, col));
            }
        }
    };
    let up = c - vec2(0.0, 0.1) * s;
    match code {
        0 => sun(c, s),
        1 | 2 => {
            sun(c + vec2(0.14, -0.14) * s, s * 0.8);
            cloud(c + vec2(-0.06, 0.12) * s, s * if code == 1 { 0.75 } else { 0.95 }, CLOUD);
        }
        45 | 48 => {
            for (i, w) in [0.3, 0.42, 0.36].iter().enumerate() {
                let y = c.y + (i as f32 - 1.0) * s * 0.2;
                p.line_segment([pos2(c.x - w * s, y), pos2(c.x + w * s, y)], Stroke::new(s * 0.09, GREY));
            }
        }
        51..=67 | 80..=82 => {
            cloud(up, s, GREY);
            drops(if matches!(code, 65 | 67 | 82) { 4 } else if matches!(code, 63 | 66 | 81) { 3 } else { 2 }, RAIN, false);
        }
        71..=77 | 85 | 86 => {
            cloud(up, s, CLOUD);
            drops(if matches!(code, 75 | 86) { 4 } else if code == 73 { 3 } else { 2 }, SNOW, true);
        }
        95..=99 => {
            cloud(up, s, GREY);
            let bolt = [(0.06, 0.06), (-0.08, 0.28), (0.04, 0.28), (-0.04, 0.48)].map(|(x, y)| c + vec2(x, y) * s);
            p.add(egui::Shape::line(bolt.to_vec(), Stroke::new(s * 0.08, SUN)));
        }
        _ => cloud(c, s, CLOUD),
    }
}

/// How high it is, `z` to its scale.
pub fn high(z: f32) -> f32 {
    290.0 * z
}

/// What can be pressed on it: "hours", "days", "set".
pub fn draw(p: &Painter, r: Rect, v: &View, z: f32, accent: Color32, hover: Option<Pos2>) -> Vec<(Rect, &'static str)> {
    let at = |x: f32, y: f32| r.min + vec2(x, y) * z;
    let font = |s: f32| FontId::proportional(s * z);
    let w = r.width() / z;
    let lit = |b: Rect| hover.is_some_and(|h| b.contains(h));
    let mut hits = Vec::new();
    // The city, to its settings: cut, not over the temperature.
    let mut job = egui::text::LayoutJob::simple_singleline(v.city.clone(), font(12.5), DIM);
    job.wrap = egui::text::TextWrapping::truncate_at_width((w * 0.5 - 12.0) * z);
    let city = p.layout_job(job);
    let place = Rect::from_min_size(at(w - 12.0, 10.0) - vec2(city.size().x, 0.0), city.size());
    p.galley_with_override_text_color(place.min, city, if lit(place.expand(6.0 * z)) { FG } else { DIM });
    hits.push((place.expand(6.0 * z), "set"));
    let f = match &v.state {
        State::Here(f) => f,
        s => {
            let t = if *s == State::Waiting { "Узнаю погоду…" } else { "Не удалось узнать погоду" };
            p.text(r.center(), Align2::CENTER_CENTER, t, font(13.0), DIM);
            return hits;
        }
    };
    let big = p.text(at(12.0, 8.0), Align2::LEFT_TOP, degrees(f.temp), font(30.0), FG);
    sky(p, pos2(big.right() + 26.0 * z, big.center().y), 34.0 * z, f.code, f.light);
    p.text(at(13.0, 46.0), Align2::LEFT_TOP, words(f.code), font(12.5), DIM);
    p.text(at(w - 12.0, 28.0), Align2::RIGHT_TOP, format!("ощущается {}", degrees(f.feels)), font(11.5), DIM);
    p.text(at(w - 12.0, 46.0), Align2::RIGHT_TOP, format!("ветер {} м/с", f.wind.round()), font(11.5), DIM);
    // The two views.
    let track = Rect::from_min_max(at(8.0, 71.0), at(w - 8.0, 97.0));
    p.rect_filled(track, 13.0 * z, Color32::from_white_alpha(14));
    let (a, b) = track.split_left_right_at_fraction(0.5);
    for (b, week, t, id) in [(a, false, "По часам", "hours"), (b, true, "На неделю", "days")] {
        if v.week == week {
            p.rect_filled(b.shrink(2.0 * z), 11.0 * z, accent.gamma_multiply(0.55));
        } else if lit(b) {
            p.rect_filled(b.shrink(2.0 * z), 11.0 * z, Color32::from_white_alpha(14));
        }
        p.text(b.center(), Align2::CENTER_CENTER, t, font(12.0), if v.week == week { Color32::WHITE } else { DIM });
        hits.push((b, id));
    }
    let wet = |at: Pos2, n: u8, size: f32, to: Align2| {
        if n >= 20 {
            p.text(at, to, format!("{n}%"), font(size), RAIN);
        }
    };
    if v.week {
        let days: Vec<&Day> = f.days.iter().filter(|d| d.at + 86400 > v.now).take(7).collect();
        let (lo, hi) = days.iter().fold((f32::MAX, f32::MIN), |m, d| (m.0.min(d.low), m.1.max(d.high)));
        let step = 180.0 / days.len().max(1) as f32;
        for (i, d) in days.iter().enumerate() {
            let y = 106.0 + (i as f32 + 0.5) * step;
            let day = local(d.at, f.shift).1;
            let name = if i == 0 { "Сегодня" } else { ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"][day] };
            p.text(at(12.0, y), Align2::LEFT_CENTER, name, font(12.5), if day > 4 { Color32::from_rgb(240, 160, 150) } else { FG });
            sky(p, at(82.0, y), 20.0 * z, d.code, true);
            wet(at(128.0, y), d.wet, 10.5, Align2::RIGHT_CENTER);
            p.text(at(162.0, y), Align2::RIGHT_CENTER, degrees(d.low), font(12.5), DIM);
            p.text(at(w - 12.0, y), Align2::RIGHT_CENTER, degrees(d.high), font(12.5), FG);
            // From its coldest to its warmest, on the week's span.
            let (x0, x1) = (170.0, w - 50.0);
            let x = |t: f32| x0 + (x1 - x0) * (t - lo) / (hi - lo).max(1.0);
            let bar = |a: f32, b: f32| Rect::from_min_max(at(a, y - 2.0), at(b.max(a + 4.0), y + 2.0));
            p.rect_filled(bar(x0, x1), 2.0 * z, Color32::from_white_alpha(18));
            p.rect_filled(bar(x(d.low), x(d.high)), 2.0 * z, accent);
        }
    } else {
        // A day ahead, every other hour, in two rows.
        let hours: Vec<&Hour> = f.hours.iter().filter(|h| h.at >= v.now).step_by(2).take(12).collect();
        let one = (w - 8.0) / 6.0;
        for (i, h) in hours.iter().enumerate() {
            let (x, y) = (4.0 + ((i % 6) as f32 + 0.5) * one, 106.0 + (i / 6) as f32 * 91.0);
            let t = if i == 0 { "Сейчас".into() } else { format!("{:02}:00", local(h.at, f.shift).0) };
            p.text(at(x, y + 10.0), Align2::CENTER_CENTER, t, font(11.0), DIM);
            sky(p, at(x, y + 31.0), 24.0 * z, h.code, h.light);
            p.text(at(x, y + 54.0), Align2::CENTER_CENTER, degrees(h.temp), font(13.0), FG);
            wet(at(x, y + 70.0), h.wet, 10.5, Align2::CENTER_CENTER);
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer() {
        let v = json!({ "utc_offset_seconds": 10800,
            "current": { "temperature_2m": -2.6, "apparent_temperature": -7.1, "weather_code": 73, "is_day": 0, "wind_speed_10m": 3.4 },
            "hourly": { "time": [0, 3600], "temperature_2m": [-2.0, null], "weather_code": [3, 3], "is_day": [0, 1], "precipitation_probability": [40, null] },
            "daily": { "time": [0], "weather_code": [71], "temperature_2m_max": [1.2], "temperature_2m_min": [-5.0], "precipitation_probability_max": [80] } });
        let f = read(&v, 5).unwrap();
        assert_eq!((f.code, f.light, f.shift, f.got, degrees(f.temp)), (73, false, 10800, 5, "−3°".into()));
        // An hour not known is left out.
        assert_eq!(f.hours, [Hour { at: 0, temp: -2.0, code: 3, light: false, wet: 40 }]);
        assert_eq!((f.days.len(), f.days[0].wet), (1, 80));
        assert_eq!(read(&json!({ "error": true }), 0), None);
    }

    #[test]
    fn its_words() {
        assert_eq!([0.4, -0.4, 3.5, -12.2].map(degrees), ["0°", "0°", "+4°", "−12°"]);
        // 1 January 1970 was a Thursday; in the city it is three hours on.
        assert_eq!((local(0, 0), local(22 * 3600, 3 * 3600)), ((0, 3), (1, 4)));
        assert_eq!(quoted("Нью Йорк&a"), "%D0%9D%D1%8C%D1%8E%20%D0%99%D0%BE%D1%80%D0%BA%26a");
    }

    #[test]
    fn a_city() {
        let v = json!({ "results": [{ "name": "A: b", "latitude": 55.752, "longitude": -37.618, "admin1": "A: b", "country": "C" }, { "name": "no place" }] });
        let all = cities(&Lang(false), &v);
        assert_eq!((all.len(), all[0]["hint"].as_str()), (1, Some("C")));
        assert_eq!(chosen(all[0]["id"].as_str().unwrap()), Some(([55.75, -37.62], "A: b")));
        assert_eq!((chosen("weather_at:95:0:x"), chosen("weather_off")), (None, None));
    }
}
