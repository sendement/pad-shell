//! The shell's settings as a lenta module (see lenta's docs/modules.md):
//! lenta runs `pad-shell lenta-module` once per question, a JSON line in,
//! a JSON answer out, and draws the pages itself (pad, keyboard, mouse).
//!
//! The shell puts the module in lenta's modules folder on start.

use crate::config::{self, Config};
use crate::hypr::Hypr;
use anyhow::Result;
use serde_json::{Value, json};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// The module's id: its folder name in lenta's modules folder.
const ID: &str = "pad-shell";

fn modules_dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    data.join("lenta/modules")
}

/// Put the module where lenta finds it: module.json and a link to this
/// program (lenta looks for `exec` in the module's folder first, and the
/// shell's folder may not be on the PATH lenta's host commands get).
pub fn install() {
    let dir = modules_dir().join(ID);
    let manifest = json!({
        "id": ID,
        "name": { "en": "Shell", "ru": "Шелл" },
        "description": { "en": "Gamepad shell settings and this device", "ru": "Настройки шелла и сведения об устройстве" },
        "version": env!("CARGO_PKG_VERSION"),
        "exec": ["./pad-shell", "lenta-module"],
        "icon": "settings",
        "pages": true,
        "show": "section"
    });
    let text = serde_json::to_string_pretty(&manifest).unwrap_or_default() + "\n";
    let res = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("module.json");
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            std::fs::write(&path, &text)?;
        }
        let link = dir.join("pad-shell");
        let exe = std::env::current_exe()?;
        if std::fs::read_link(&link).ok().as_deref() != Some(exe.as_path()) {
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&exe, &link)?;
        }
        Ok(())
    })();
    if let Err(e) = res {
        log::warn!("lenta module in {}: {e}", dir.display());
    }
}

struct Lang(bool);

impl Lang {
    fn t<'a>(&self, en: &'a str, ru: &'a str) -> &'a str {
        if self.0 { ru } else { en }
    }
}

/// One question from lenta, one answer.
pub async fn serve() -> Result<()> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let req: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
    let lang = req["lang"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| std::env::var("LENTA_LANG").ok())
        .unwrap_or_default();
    let l = Lang(lang == "ru");
    let page = req["page"].as_str().unwrap_or("main");
    let mut h = Hypr::new();
    let answer = match req["op"].as_str().unwrap_or("page") {
        "set" => set(&mut h, &l, req["id"].as_str().unwrap_or_default(), &req["value"]).await,
        _ => match page {
            "system" => system_page(&mut h, &l).await,
            "finger" => finger_page(&l),
            _ => main_page(&mut h, &l).await,
        },
    };
    println!("{}", serde_json::to_string(&answer)?);
    Ok(())
}

fn nav(l: &Lang) -> Value {
    json!([
        { "page": "main", "label": l.t("Interface", "Интерфейс"), "icon": "sliders" },
        { "page": "finger", "label": l.t("Finger", "Палец"), "icon": "play" },
        { "page": "system", "label": l.t("System", "Система"), "icon": "about" },
    ])
}

/// The focused monitor as Hyprland reports it.
async fn monitor(h: &mut Hypr) -> Option<Value> {
    let mons = h.json("monitors").await.ok()?;
    mons.as_array()?
        .iter()
        .find(|m| m["focused"].as_bool() == Some(true))
        .or_else(|| mons.as_array()?.first())
        .cloned()
}

/// What "auto" picks on this monitor, before the user's own size.
fn auto_zoom(m: &Value) -> f32 {
    let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
    Config::default().ui_scale((f("width"), f("height")), f("scale").max(0.1), (f("physicalWidth"), f("physicalHeight")))
}

async fn main_page(h: &mut Hypr, l: &Lang) -> Value {
    let cfg = Config::load();
    let mon = monitor(h).await;
    let auto = mon.as_ref().map(auto_zoom);
    let total = mon.as_ref().map(|m| {
        let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
        cfg.ui_scale((f("width"), f("height")), f("scale").max(0.1), (f("physicalWidth"), f("physicalHeight")))
    });
    let profile = crate::profile::current();
    let mut items = vec![
        json!({ "type": "header", "text": l.t("Shell screens", "Экраны шелла") }),
        json!({
            "type": "slider", "id": "ui_zoom",
            "label": l.t("Size", "Размер"),
            "value": (cfg.ui_zoom * 100.0).round(), "min": 70, "max": 200, "step": 5, "unit": "%",
            "hint": l.t("On top of what suits this screen", "Поверх того, что подходит этому экрану")
        }),
    ];
    if let (Some(a), Some(t)) = (auto, total) {
        items.push(json!({
            "type": "info",
            "label": l.t("Scale here", "Масштаб здесь"),
            "value": format!("{t:.2}× ({}: {a:.2}×)", l.t("for the screen", "под экран")),
        }));
    }
    items.push(json!({ "type": "header", "text": l.t("Touch", "Касания") }));
    items.push(json!({
        "type": "toggle", "id": "gestures",
        "label": l.t("Swipes from the edges", "Жесты от краёв"),
        "value": cfg.gestures,
        "hint": l.t("Up from the bottom: launcher, up and hold: apps, down from the top: quick settings. Over games, twice.",
                    "Снизу вверх — лаунчер, вверх и задержать — приложения, сверху вниз — быстрые настройки. Поверх игр — дважды.")
    }));
    items.push(json!({
        "type": "slider", "id": "gesture_edge",
        "label": l.t("Edge width", "Ширина края"),
        "value": cfg.gesture_edge.round(), "min": 2, "max": 40, "step": 1, "unit": l.t(" px", " пикс"),
        "disabled": !cfg.gestures,
        "hint": l.t("Touches and clicks there go to the shell, not the app", "Касания и клики там достаются шеллу, а не приложению")
    }));
    items.push(json!({ "type": "header", "text": l.t("Windows", "Окна") }));
    items.push(json!({
        "type": "choice", "id": "profile",
        "label": l.t("Profile", "Профиль"),
        "value": profile,
        "options": [
            { "value": "game", "label": l.t("Game: one app per screen", "Игровой: приложение на весь экран") },
            { "value": "pc", "label": l.t("PC: tiling", "ПК: плитка") },
        ],
        "hint": l.t("Also Xbox + View", "Также Xbox + View")
    }));
    json!({ "title": l.t("Shell", "Шелл"), "items": items, "nav": nav(l) })
}

async fn set(h: &mut Hypr, l: &Lang, id: &str, v: &Value) -> Value {
    let res: Result<()> = match id {
        "ui_zoom" => {
            let z = v.as_f64().unwrap_or(100.0) / 100.0;
            config::set("ui_zoom", toml_edit::value((z * 100.0).round() / 100.0))
        }
        "gesture_edge" => config::set("gesture_edge", toml_edit::value(v.as_f64().unwrap_or(6.0).round())),
        "gestures" => config::set("gestures", toml_edit::value(v.as_bool().unwrap_or(true))),
        "finger_stick" => config::set("finger_stick", toml_edit::value(v.as_str().unwrap_or("right"))),
        "finger_speed" => config::set("finger_speed", toml_edit::value(v.as_f64().unwrap_or(1200.0).round())),
        "finger_curve" => config::set("finger_curve", toml_edit::value((v.as_f64().unwrap_or(20.0)).round() / 10.0)),
        "finger_size" => config::set("finger_size", toml_edit::value(v.as_f64().unwrap_or(100.0).round() / 100.0)),
        "profile" => {
            let p = if v.as_str() == Some("pc") { "pc" } else { "game" };
            h.eval(&format!("padshell.set_profile(\"{p}\")")).await
        }
        _ => Ok(()),
    };
    match res {
        // lenta asks for the page again.
        Ok(()) => json!({}),
        Err(e) => json!({ "error": format!("{}: {e:#}", l.t("Not saved", "Не сохранено")) }),
    }
}

fn finger_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let items = vec![
        json!({ "type": "text", "text": l.t(
            "Xbox + R3 turns the finger on and off. A stick moves the circle, the bumper on the same side touches: tap, hold, drag; with both sticks, two fingers.",
            "Xbox + R3 включает и выключает палец. Стик водит кружок, верхний курок с той же стороны касается: тап, удержание, перетаскивание; с двумя стиками — два пальца.") }),
        json!({
            "type": "choice", "id": "finger_stick",
            "label": l.t("Stick", "Стик"),
            "value": cfg.finger_stick,
            "options": [
                { "value": "right", "label": l.t("Right (RB touches)", "Правый (касается RB)") },
                { "value": "left", "label": l.t("Left (LB touches)", "Левый (касается LB)") },
                { "value": "both", "label": l.t("Both: two fingers", "Оба: два пальца") },
            ]
        }),
        json!({
            "type": "slider", "id": "finger_speed",
            "label": l.t("Speed", "Скорость"),
            "value": cfg.finger_speed.round(), "min": 300, "max": 4000, "step": 100,
            "unit": l.t(" px/s", " пикс/с"),
            "hint": l.t("Stick pushed all the way", "Стик отклонён до упора")
        }),
        json!({
            "type": "slider", "id": "finger_curve",
            "label": l.t("Precision near the middle", "Точность у центра"),
            "value": (cfg.finger_curve * 10.0).round(), "min": 10, "max": 35, "step": 1,
            "hint": l.t("10: even; higher: slower near the middle", "10 — ровно; больше — медленнее у центра")
        }),
        json!({
            "type": "slider", "id": "finger_size",
            "label": l.t("Circle size", "Размер кружка"),
            "value": (cfg.finger_size * 100.0).round(), "min": 50, "max": 250, "step": 10, "unit": "%"
        }),
    ];
    json!({ "title": l.t("Finger", "Палец"), "items": items, "nav": nav(l) })
}

fn read(p: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn gib(kib: u64) -> String {
    format!("{:.1}", kib as f64 / 1024.0 / 1024.0)
}

fn meminfo() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let get = |k: &str| {
        text.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
    };
    Some((get("MemTotal:")?, get("MemAvailable:")?))
}

fn cpu() -> Option<String> {
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let model = text.lines().find(|l| l.starts_with("model name"))?.split_once(':')?.1.trim().to_owned();
    let threads = text.lines().filter(|l| l.starts_with("processor")).count();
    Some(format!("{model} · {threads}"))
}

fn gpu() -> Option<String> {
    let out = std::process::Command::new("lspci").arg("-mm").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("VGA") || l.contains("Display") || l.contains("3D"))?;
    // "00:02.0" "VGA compatible controller" "Vendor" "Device" …
    let f: Vec<&str> = line.split('"').filter(|s| !s.trim().is_empty()).collect();
    let dev = f.get(3)?;
    let dev = dev.split(['[', ']']).nth(1).unwrap_or(dev);
    Some(dev.trim().to_owned())
}

fn disk() -> Option<(u64, u64)> {
    let path = std::ffi::CString::new("/").ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let bs = s.f_frsize as u64;
    Some((s.f_blocks as u64 * bs / 1024, s.f_bavail as u64 * bs / 1024))
}

fn battery(l: &Lang) -> Option<String> {
    let dir = std::fs::read_dir("/sys/class/power_supply").ok()?.flatten().map(|e| e.path()).find(|p| {
        read(p.join("type")).as_deref() == Some("Battery")
    })?;
    let cap = read(dir.join("capacity"))?;
    let status = match read(dir.join("status")).as_deref() {
        Some("Charging") => l.t("charging", "заряжается"),
        Some("Discharging") => l.t("on battery", "от батареи"),
        Some("Full") => l.t("full", "полная"),
        Some("Not charging") => l.t("plugged in", "от сети"),
        _ => "",
    };
    // Watts now, when the battery says.
    let watts = read(dir.join("power_now"))
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|w| *w > 0.0)
        .map(|w| format!(", {:.1} W", w / 1e6))
        .unwrap_or_default();
    Some(format!("{cap}% · {status}{watts}"))
}

/// The processor's temperature: k10temp / coretemp / zenpower.
fn cpu_temp() -> Option<String> {
    for e in std::fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let p = e.path();
        if matches!(read(p.join("name")).as_deref(), Some("k10temp" | "coretemp" | "zenpower"))
            && let Some(t) = read(p.join("temp1_input")).and_then(|v| v.parse::<f64>().ok())
        {
            return Some(format!("{:.0} °C", t / 1000.0));
        }
    }
    None
}

fn uptime(l: &Lang) -> Option<String> {
    let s: f64 = read("/proc/uptime")?.split_whitespace().next()?.parse().ok()?;
    let m = (s / 60.0) as u64;
    Some(if m >= 60 {
        format!("{} {} {} {}", m / 60, l.t("h", "ч"), m % 60, l.t("min", "мин"))
    } else {
        format!("{m} {}", l.t("min", "мин"))
    })
}

fn ip() -> Option<String> {
    let out = std::process::Command::new("ip").args(["-4", "-o", "addr", "show", "scope", "global"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v: Vec<String> = text
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            Some(format!("{} ({})", f.get(3)?.split('/').next()?, f.get(1)?))
        })
        .collect();
    (!v.is_empty()).then(|| v.join(", "))
}

/// Our virtual pad and the real one behind it, from the input devices.
fn pads(l: &Lang) -> String {
    let text = std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default();
    let names: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("N: Name=")).map(|n| n.trim_matches('"')).collect();
    let virt = names.iter().any(|n| *n == "Microsoft X-Box 360 pad");
    let real: Vec<&&str> = names.iter().filter(|n| n.contains("Gamepad") || n.contains("Controller")).collect();
    let real = real.first().map(|s| s.to_string()).unwrap_or_else(|| l.t("none", "нет").into());
    if virt {
        format!("{real} → Xbox 360")
    } else {
        format!("{real} ({})", l.t("no virtual pad", "нет виртуального пада"))
    }
}

async fn system_page(h: &mut Hypr, l: &Lang) -> Value {
    let mut items = Vec::new();
    let mut info = |label: &str, value: Option<String>| {
        if let Some(v) = value {
            items.push(json!({ "type": "info", "label": label, "value": v }));
        }
    };
    let vendor = read("/sys/class/dmi/id/sys_vendor");
    let product = read("/sys/class/dmi/id/product_name");
    info(
        l.t("Device", "Устройство"),
        match (vendor, product) {
            (Some(v), Some(p)) => Some(format!("{v} {p}")),
            (v, p) => v.or(p),
        },
    );
    let os = std::fs::read_to_string("/etc/os-release").ok().and_then(|t| {
        t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|v| v.trim_matches('"').to_owned())
    });
    info(l.t("System", "Система"), os);
    info(l.t("Kernel", "Ядро"), read("/proc/sys/kernel/osrelease"));
    let hv = h.json("version").await.ok().and_then(|v| v["tag"].as_str().map(str::to_owned));
    info("Hyprland", hv);
    info(l.t("Processor", "Процессор"), cpu());
    info(l.t("Temperature", "Температура"), cpu_temp());
    info(l.t("Graphics", "Видеокарта"), gpu());
    info(
        l.t("Memory", "Память"),
        meminfo().map(|(t, a)| format!("{} / {} {}", gib(t - a), gib(t), l.t("GiB", "ГиБ"))),
    );
    info(
        l.t("Disk", "Диск"),
        disk().map(|(t, a)| format!("{} {} {} {}", gib(a), l.t("GiB free of", "ГиБ свободно из"), gib(t), l.t("GiB", "ГиБ"))),
    );
    info(l.t("Battery", "Батарея"), battery(l));
    info(l.t("Network", "Сеть"), ip());
    info(l.t("Pad", "Геймпад"), Some(pads(l)));
    info(l.t("Up for", "Работает"), uptime(l));
    if let Some(m) = monitor(h).await {
        let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
        let diag = (f("physicalWidth").powi(2) + f("physicalHeight").powi(2)).sqrt() / 25.4;
        info(
            l.t("Screen", "Экран"),
            Some(format!(
                "{}×{} @ {:.0} {} · {:.1}\"",
                f("width"),
                f("height"),
                f("refreshRate"),
                l.t("Hz", "Гц"),
                diag
            )),
        );
    }
    json!({ "title": l.t("System", "Система"), "items": items, "nav": nav(l), "refresh": 2000 })
}
