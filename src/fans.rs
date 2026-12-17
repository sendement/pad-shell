//! Cooling: the fans' curves, "at this many degrees, this fast". Profiles
//! of them, ready ones and one's own, each with as many points as wanted;
//! the hardware gets eight (the rest repeat the last one) through the root
//! helper. The firmware forgets a curve when the power profile changes, so
//! it is put back while it is wanted.

use crate::lenta::Lang;
use crate::machine::{self, Change, FAN_HOT_LEAST, FAN_POINTS, FAN_TEMPS, FanCurve};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

pub const PAGE: &str = "fans";
/// The temperatures a curve is drawn over.
pub const SHOWN: (u8, u8) = (30, 100);

type Points = Vec<[u8; 2]>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// The graphics fan has a curve of its own.
    #[serde(default)]
    pub apart: bool,
    pub cpu: Points,
    #[serde(default)]
    pub gpu: Points,
}

/// Ready ones: id, English, Russian, points.
const READY: [(&str, &str, &str, &[[u8; 2]]); 3] = [
    ("quiet", "Quiet", "Тихий", &[[50, 0], [62, 20], [72, 35], [82, 55], [90, 80]]),
    ("balance", "Balanced", "Сбалансированный", &[[45, 0], [55, 25], [65, 40], [75, 60], [85, 90]]),
    ("max", "Strong", "Мощный", &[[40, 30], [50, 45], [60, 60], [70, 80], [80, 100]]),
];

fn ready(id: &str, l: &Lang) -> Option<Profile> {
    let r = READY.iter().find(|r| r.0 == id)?;
    Some(Profile { id: r.0.into(), name: l.t(r.1, r.2).into(), apart: false, cpu: r.3.to_vec(), gpu: r.3.to_vec() })
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Store {
    /// The one in force; "" = the firmware's own.
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

fn file() -> PathBuf {
    crate::config::path().with_file_name("fans.toml")
}

impl Store {
    pub fn load() -> Store {
        let mut s: Store = std::fs::read_to_string(file()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
        let l = Lang(true);
        for r in READY.iter().rev() {
            if !s.profiles.iter().any(|p| p.id == r.0) {
                s.profiles.insert(0, ready(r.0, &l).unwrap());
            }
        }
        if !s.profile.is_empty() && !s.profiles.iter().any(|p| p.id == s.profile) {
            s.profile.clear();
        }
        s
    }

    fn save(&self) -> Result<()> {
        let f = file();
        let tmp = f.with_extension("new");
        std::fs::write(&tmp, toml::to_string(self)?)?;
        std::fs::rename(tmp, f)?;
        poke();
        Ok(())
    }

    fn chosen(&mut self) -> Option<&mut Profile> {
        let id = self.profile.clone();
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    /// What the fans are to have; `None`: the firmware's own.
    pub fn wanted(&self, fans: &[u8]) -> Option<Vec<FanCurve>> {
        let p = self.profiles.iter().find(|p| p.id == self.profile)?;
        Some(fans.iter().map(|&fan| FanCurve { fan, points: if fan == 2 && p.apart { p.gpu.clone() } else { p.cpu.clone() } }).collect())
    }
}

// ------------------------------------------------------------ curves

/// Speed at a temperature, on the curve.
fn at(points: &[[u8; 2]], t: f32) -> f32 {
    let (Some(a), Some(b)) = (points.first(), points.last()) else { return 0.0 };
    if t <= a[0] as f32 {
        return a[1] as f32;
    }
    for w in points.windows(2) {
        let (x0, x1) = (w[0][0] as f32, w[1][0] as f32);
        if t <= x1 {
            let k = if x1 > x0 { (t - x0) / (x1 - x0) } else { 1.0 };
            return w[0][1] as f32 + (w[1][1] as f32 - w[0][1] as f32) * k;
        }
    }
    b[1] as f32
}

/// The same curve with `n` points, evenly from its first to its last.
fn resample(points: &[[u8; 2]], n: usize) -> Points {
    let n = n.clamp(2, FAN_POINTS);
    let (a, b) = match (points.first(), points.last()) {
        (Some(a), Some(b)) if b[0] > a[0] => (a[0] as f32, b[0] as f32),
        _ => (50.0, 90.0),
    };
    (0..n)
        .map(|i| {
            let t = a + (b - a) * i as f32 / (n - 1) as f32;
            [t.round() as u8, at(points, t).round() as u8]
        })
        .collect()
}

/// Made sound: neither going down, within the bounds, hot enough at the
/// end. Point `held` keeps where it was put; the others give way.
pub fn mend(mut points: Points, held: Option<usize>) -> Points {
    points.truncate(FAN_POINTS);
    while points.len() < 2 {
        points.push(points.last().copied().unwrap_or([FAN_TEMPS.1, 100]));
    }
    let n = points.len();
    for p in &mut points {
        p[0] = p[0].clamp(SHOWN.0, SHOWN.1);
        p[1] = p[1].min(100);
    }
    if let Some(h) = held.filter(|h| *h < n) {
        let c = points[h];
        for p in &mut points[h + 1..] {
            p[0] = p[0].max(c[0]);
            p[1] = p[1].max(c[1]);
        }
        for p in &mut points[..h] {
            p[0] = p[0].min(c[0]);
            p[1] = p[1].min(c[1]);
        }
    }
    for i in 1..n {
        points[i][0] = points[i][0].max(points[i - 1][0]);
        points[i][1] = points[i][1].max(points[i - 1][1]);
    }
    if points[n - 1][1] < FAN_HOT_LEAST {
        points[n - 1][1] = FAN_HOT_LEAST;
    }
    points
}

// ------------------------------------------------------------ the machine

struct Hw {
    curves: PathBuf,
    fans: Vec<u8>,
}

fn hw() -> Option<Hw> {
    let curves = machine::fan_curves(Path::new("/"))?;
    let fans = machine::curve_fans(&curves);
    (!fans.is_empty()).then_some(Hw { curves, fans })
}

pub fn here() -> bool {
    hw().is_some()
}

fn hwmon(name: &str) -> Option<PathBuf> {
    let all = std::fs::read_dir("/sys/class/hwmon").ok()?;
    all.flatten().map(|e| e.path()).find(|d| std::fs::read_to_string(d.join("name")).is_ok_and(|n| n.trim() == name))
}

fn number(p: PathBuf) -> Option<f32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// The processor's temperature, °C.
pub fn temp() -> Option<f32> {
    number(hwmon("k10temp").or_else(|| hwmon("coretemp"))?.join("temp1_input")).map(|t| t / 1000.0)
}

/// The fans' speeds, rpm, as they are labelled.
fn speeds() -> Vec<(String, f32)> {
    let Some(d) = hwmon("asus") else { return Vec::new() };
    (1..=3)
        .filter_map(|n| {
            let rpm = number(d.join(format!("fan{n}_input")))?;
            let label = std::fs::read_to_string(d.join(format!("fan{n}_label"))).unwrap_or_default();
            Some((label.trim().to_owned(), rpm))
        })
        .collect()
}

/// What went wrong putting the curve in, for the page.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);
static WAKE: Mutex<Option<Sender<()>>> = Mutex::new(None);

fn poke() {
    if let Ok(w) = WAKE.lock()
        && let Some(w) = w.as_ref()
    {
        let _ = w.send(());
    }
}

fn trouble(t: Option<String>) {
    if let Ok(mut x) = TROUBLE.lock() {
        *x = t;
    }
}

/// Does the hardware have this already?
fn holds(hw: &Hw, want: &FanCurve) -> bool {
    let (on, now) = machine::fan_now(&hw.curves, want.fan);
    on && now.iter().zip(machine::hw_points(&want.points)).all(|(a, b)| a[0] == b[0] && a[1].abs_diff(b[1]) <= 3)
}

fn follow(rx: &Receiver<()>) {
    let Some(hw) = hw() else { return };
    // A curve of ours is in (to give back to the firmware when unwanted).
    let mut ours = false;
    let mut failed: Option<Instant> = None;
    loop {
        let _ = rx.recv_timeout(Duration::from_secs(2));
        while rx.try_recv().is_ok() {}
        let store = Store::load();
        let ask = match store.wanted(&hw.fans) {
            Some(w) => {
                let c: Vec<FanCurve> = w.into_iter().filter(|c| !holds(&hw, c)).collect();
                (!c.is_empty()).then_some(c)
            }
            None if ours => Some(hw.fans.iter().map(|&fan| FanCurve { fan, points: Vec::new() }).collect()),
            None => None,
        };
        let Some(c) = ask else {
            trouble(None);
            continue;
        };
        if failed.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            continue;
        }
        let back = c.iter().all(|c| c.points.is_empty());
        log::info!("fans: {}", if back { "the firmware's own".into() } else { format!("{:?}", c[0].points) });
        let done = if crate::tune::helper() {
            crate::tune::ask(&Change { fans: Some(c), ..Change::default() })
        } else {
            Err(anyhow::anyhow!("the power service is not installed"))
        };
        match done {
            Ok(()) => {
                ours = !back;
                failed = None;
                trouble(None);
            }
            Err(e) => {
                let e = format!("{e:#}");
                log::warn!("fans: {e}");
                failed = Some(Instant::now());
                trouble(Some(if e.contains("unknown field") { "old".into() } else { e }));
            }
        }
    }
}

pub fn spawn() {
    if !here() {
        return;
    }
    let (tx, rx) = channel();
    if let Ok(mut w) = WAKE.lock() {
        *w = Some(tx);
    }
    if let Err(e) = std::thread::Builder::new().name("fans".into()).spawn(move || follow(&rx)) {
        log::warn!("fans: {e}");
    }
}

// ------------------------------------------------------------ the page

fn curve_item(id: &str, label: &str, points: &[[u8; 2]], now: Option<f32>, l: &Lang) -> Value {
    json!({ "type": "curve", "id": id, "label": label, "value": points, "min": [SHOWN.0, 0], "max": [SHOWN.1, 100],
        "now": now, "unit": ["°C", "%"], "hint": l.t("A: move a point; arrows: where", "A: двигать точку, стрелки: куда") })
}

pub fn page(l: &Lang) -> Value {
    let mut s = Store::load();
    let now = temp();
    let mut items = Vec::new();
    let rpm: Vec<String> = speeds().iter().map(|(_, r)| format!("{r:.0}")).collect();
    let mut state = now.map(|t| format!("{t:.0} °C")).unwrap_or_default();
    if !rpm.is_empty() {
        state += &format!("  ·  {} {}", rpm.join(" / "), l.t("rpm", "об/мин"));
    }
    items.push(json!({ "type": "info", "label": l.t("Now", "Сейчас"), "value": state }));
    match TROUBLE.lock().ok().and_then(|t| t.clone()) {
        Some(t) if t == "old" => items.push(json!({ "type": "text", "text": l.t(
            "The power service is older than this: install it again (packaging/install-power.sh) for the curves to work.",
            "Служба питания старее шелла: переустановите её (packaging/install-power.sh), чтобы графики заработали.") })),
        Some(t) => items.push(json!({ "type": "text", "text": format!("{}: {t}", l.t("Could not set the curve", "Не удалось задать график")) })),
        None => {}
    }
    let mut options = vec![json!({ "value": "", "label": l.t("Device", "Заводской"), "note": l.t("as it came", "как было") })];
    options.extend(s.profiles.iter().map(|p| {
        let name = if READY.iter().any(|r| r.0 == p.id) { ready(&p.id, l).map_or(p.name.clone(), |r| r.name) } else { p.name.clone() };
        let top = p.cpu.last().map_or(String::new(), |x| format!("{} % {} {} °C", x[1], l.t("at", "при"), x[0]));
        json!({ "value": p.id, "label": name, "note": top })
    }));
    items.push(json!({ "type": "choice", "look": "tiles", "id": "fan_profile", "label": l.t("Profile", "Профиль"), "value": s.profile, "options": options }));
    let own = !READY.iter().any(|r| r.0 == s.profile);
    match s.chosen() {
        None => items.push(json!({ "type": "text", "text": l.t(
            "The fans go as the firmware has them for the power profile.",
            "Вентиляторы работают, как задумал производитель для текущего режима питания.") })),
        Some(p) => {
            let p = p.clone();
            items.push(json!({ "type": "header", "text": l.t("Curve", "График") }));
            if own {
                items.push(json!({ "type": "input", "id": "fan_name", "label": l.t("Name", "Название"), "value": p.name }));
            }
            let n: Vec<Value> = (2..=FAN_POINTS).map(|n| json!(n)).collect();
            items.push(json!({ "type": "choice", "id": "fan_points", "label": l.t("Points", "Точек на графике"), "value": p.cpu.len(), "options": n }));
            let two = hw().is_some_and(|h| h.fans.contains(&2));
            let cpu = if p.apart { l.t("Processor fan", "Вентилятор процессора") } else { l.t("Both fans", "Оба вентилятора") };
            items.push(curve_item("fan_curve:cpu", cpu, &p.cpu, now, l));
            if two {
                items.push(json!({ "type": "toggle", "id": "fan_apart", "label": l.t("Graphics fan apart", "Отдельный график для видеокарты"), "value": p.apart }));
                if p.apart {
                    items.push(curve_item("fan_curve:gpu", l.t("Graphics fan", "Вентилятор видеокарты"), &p.gpu, now, l));
                }
            }
            items.push(json!({ "type": "text", "text": format!("{} {FAN_HOT_LEAST} %.", l.t(
                "Past the last point the fan stays at its speed, so that one is at least",
                "После последней точки скорость больше не растёт, поэтому на ней не меньше")) }));
            items.push(json!({ "type": "button", "id": "fan_copy", "label": l.t("A profile of one's own", "Свой профиль"),
                "text": l.t("Copy this", "Копировать этот"), "hint": l.t("From this curve", "С этим графиком") }));
            if own {
                items.push(json!({ "type": "button", "id": "fan_drop", "label": l.t("This profile", "Этот профиль"), "text": l.t("Delete", "Удалить"), "danger": true }));
            } else {
                items.push(json!({ "type": "button", "id": "fan_reset", "label": l.t("As it was made", "Как было задумано"), "text": l.t("Reset", "Сбросить") }));
            }
        }
    }
    json!({ "title": l.t("Cooling", "Охлаждение"), "items": items })
}

pub fn nav_value(l: &Lang) -> String {
    let s = Store::load();
    match s.profiles.iter().find(|p| p.id == s.profile) {
        None => String::new(),
        Some(p) => ready(&p.id, l).map_or(p.name.clone(), |r| r.name),
    }
}

fn points_of(v: &Value) -> Option<Points> {
    v.as_array()?
        .iter()
        .map(|p| Some([p.get(0)?.as_f64()?.round().clamp(0.0, 255.0) as u8, p.get(1)?.as_f64()?.round().clamp(0.0, 255.0) as u8]))
        .collect()
}

pub fn set(id: &str, v: &Value, l: &Lang) -> Result<()> {
    let mut s = Store::load();
    match id {
        "fan_profile" => s.profile = v.as_str().unwrap_or_default().to_owned(),
        "fan_copy" => {
            let Some(p) = s.chosen().cloned() else { bail!("no profile chosen") };
            let n = (1..).find(|n| !s.profiles.iter().any(|p| p.id == format!("own{n}"))).unwrap_or(1);
            let name = format!("{} {n}", l.t("Mine", "Свой"));
            s.profiles.push(Profile { id: format!("own{n}"), name, ..p });
            s.profile = format!("own{n}");
        }
        "fan_drop" => {
            let id = s.profile.clone();
            s.profiles.retain(|p| p.id != id || READY.iter().any(|r| r.0 == id));
            s.profile.clear();
        }
        _ => {
            let id_now = s.profile.clone();
            let Some(p) = s.chosen() else { bail!("no profile chosen") };
            match id {
                "fan_reset" => {
                    if let Some(r) = ready(&id_now, l) {
                        *p = Profile { name: p.name.clone(), ..r };
                    }
                }
                "fan_name" => p.name = v.as_str().unwrap_or_default().trim().chars().take(30).collect(),
                "fan_apart" => {
                    p.apart = v.as_bool().unwrap_or_default();
                    if p.gpu.len() < 2 {
                        p.gpu = p.cpu.clone();
                    }
                }
                "fan_points" => {
                    let n = v.as_u64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(5) as usize;
                    p.cpu = mend(resample(&p.cpu, n), None);
                    p.gpu = mend(resample(&p.gpu, n), None);
                }
                "fan_curve:cpu" | "fan_curve:gpu" => {
                    let pts = mend(points_of(v).unwrap_or_default(), None);
                    if id.ends_with("gpu") { p.gpu = pts } else { p.cpu = pts }
                }
                _ => bail!("no such setting: {id}"),
            }
        }
    }
    s.save()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves() {
        let c = [[40, 0], [60, 40], [80, 100]];
        assert_eq!((at(&c, 30.0), at(&c, 50.0), at(&c, 70.0), at(&c, 95.0)), (0.0, 20.0, 70.0, 100.0));
        assert_eq!(resample(&c, 3), c);
        assert_eq!(resample(&c, 5), [[40, 0], [50, 20], [60, 40], [70, 70], [80, 100]]);
        assert_eq!(resample(&c, 1).len(), 2);
        // Moved up, the later ones come along; moved past one, it gives way.
        assert_eq!(mend(vec![[40, 0], [60, 90], [80, 60]], Some(1)), [[40, 0], [60, 90], [80, 90]]);
        assert_eq!(mend(vec![[40, 50], [60, 10], [80, 60]], Some(1)), [[40, 10], [60, 10], [80, 60]]);
        assert_eq!(mend(vec![[40, 0], [90, 70], [80, 60]], Some(1)), [[40, 0], [90, 70], [90, 70]]);
        assert_eq!(mend(vec![[10, 0], [200, 5]], None), [[30, 0], [100, FAN_HOT_LEAST]]);
        assert_eq!(mend(vec![[50, 5]], None).len(), 2);
    }

    #[test]
    fn ready_ones_are_sound() {
        for r in READY {
            assert_eq!(mend(r.3.to_vec(), None), r.3, "{}", r.0);
        }
        let s = Store { profile: "quiet".into(), profiles: vec![ready("quiet", &Lang(false)).unwrap()] };
        let w = s.wanted(&[1, 2]).unwrap();
        assert_eq!((w.len(), w[1].fan, &w[1].points), (2, 2, &w[0].points));
        assert!(Store::default().wanted(&[1]).is_none());
    }
}
