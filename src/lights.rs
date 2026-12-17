//! The lights round a handheld's sticks: their colour, how bright, or none.
//! The kernel has them as one multicolour LED; on handheld systems it is the
//! user's to write. Till something is chosen they are left to the device,
//! whose own effects the kernel knows nothing of.

use crate::config::Config;
use crate::lenta::Lang;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const PAGE: &str = "lights";

/// Id, English, Russian, RGB.
const COLORS: [(&str, &str, &str, [u8; 3]); 10] = [
    ("white", "White", "Белый", [255, 255, 255]),
    ("warm", "Warm white", "Тёплый белый", [255, 150, 60]),
    ("red", "Red", "Красный", [255, 0, 0]),
    ("orange", "Orange", "Оранжевый", [255, 70, 0]),
    ("yellow", "Yellow", "Жёлтый", [255, 180, 0]),
    ("green", "Green", "Зелёный", [0, 255, 0]),
    ("cyan", "Cyan", "Бирюзовый", [0, 255, 200]),
    ("blue", "Blue", "Синий", [0, 0, 255]),
    ("purple", "Purple", "Фиолетовый", [120, 0, 255]),
    ("pink", "Pink", "Розовый", [255, 0, 120]),
];

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned())
}

/// The LED, if there is one.
fn find_in(root: &Path) -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    all.sort();
    all.into_iter().find(|p| p.to_string_lossy().ends_with(":joystick_rings") && p.join("multi_intensity").exists())
}

pub fn find() -> Option<PathBuf> {
    find_in(Path::new("/sys/class/leds"))
}

/// The colour in the LED's own words: a whole one for each "rgb" zone, or
/// its parts in the order told.
fn words(index: &str, [r, g, b]: [u8; 3]) -> Option<String> {
    let all: Option<Vec<String>> = index
        .split_whitespace()
        .map(|i| {
            Some(match i {
                "rgb" => u32::from_be_bytes([0, r, g, b]).to_string(),
                "red" => r.to_string(),
                "green" => g.to_string(),
                "blue" => b.to_string(),
                _ => return None,
            })
        })
        .collect();
    all.filter(|a| !a.is_empty()).map(|a| a.join(" "))
}

/// What is wanted: nothing (left alone), dark, or a colour and 0..1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Want {
    Leave,
    Dark,
    Color([u8; 3], f32),
}

pub fn wanted(cfg: &Config, saver: bool) -> Want {
    match cfg.lights.as_str() {
        _ if saver && cfg.saver_lights => Want::Dark,
        "off" => Want::Dark,
        "color" => {
            let c = COLORS.iter().find(|c| c.0 == cfg.lights_color).unwrap_or(&COLORS[0]);
            Want::Color(c.3, cfg.lights_level.clamp(0.0, 1.0))
        }
        _ => Want::Leave,
    }
}

/// Do it; `before`: how bright it was when we first darkened it, for giving
/// it back to the device.
fn write(led: &Path, w: Want, before: &mut Option<String>) -> std::io::Result<()> {
    let bright = led.join("brightness");
    match w {
        Want::Leave => {
            if let Some(b) = before.take() {
                std::fs::write(&bright, b)?;
            }
        }
        Want::Dark => {
            if before.is_none() {
                // Dark already (we were started anew): half of it, then.
                let half = || read(&led.join("max_brightness")).and_then(|m| m.parse::<u32>().ok()).map(|m| (m / 2 + 1).to_string());
                *before = read(&bright).filter(|b| b != "0").or_else(half);
            }
            std::fs::write(&bright, "0")?;
        }
        Want::Color(c, level) => {
            *before = None;
            let max: f32 = read(&led.join("max_brightness")).and_then(|m| m.parse().ok()).unwrap_or(255.0);
            if let Some(w) = words(&read(&led.join("multi_index")).unwrap_or_default(), c) {
                std::fs::write(led.join("multi_intensity"), w)?;
            }
            std::fs::write(&bright, ((max * level).round() as u32).to_string())?;
        }
    }
    Ok(())
}

/// Keeps them so.
#[derive(Default)]
pub struct Lights {
    now: Option<Want>,
    before: Option<String>,
}

impl Lights {
    /// `anew`: the device may have forgotten (it slept).
    pub fn follow(&mut self, cfg: &Config, saver: bool, anew: bool) {
        let want = wanted(cfg, saver);
        if (self.now == Some(want) && !anew) || (self.now.is_none() && want == Want::Leave) {
            self.now = Some(want);
            return;
        }
        let Some(led) = find() else { return };
        match write(&led, want, &mut self.before) {
            Ok(()) => log::info!("lights: {want:?}"),
            Err(e) => log::warn!("lights: {e}"),
        }
        self.now = Some(want);
    }
}

pub fn page(l: &Lang) -> Value {
    let cfg = Config::load();
    let own = cfg.lights == "color";
    let mut items = Vec::new();
    if crate::saver::on() && cfg.saver_lights {
        items.push(json!({ "type": "text", "text": l.t("Dark now: the saver is on.", "Сейчас погашена: включена экономия.") }));
    }
    let colors: Vec<Value> = COLORS.iter().map(|c| json!({ "value": c.0, "label": l.t(c.1, c.2) })).collect();
    items.extend([
        json!({ "type": "choice", "id": "lights", "label": l.t("Lights round the sticks", "Подсветка стиков"), "value": cfg.lights, "options": [
            { "value": "", "label": l.t("The device's own", "Как у устройства") },
            { "value": "color", "label": l.t("One colour", "Один цвет") },
            { "value": "off", "label": l.t("Off", "Выключена") },
        ], "hint": l.t("The device's own effect may come back only after a restart", "Заводская радуга может вернуться только после перезагрузки") }),
        json!({ "type": "choice", "id": "lights_color", "label": l.t("Colour", "Цвет"), "value": cfg.lights_color, "options": colors, "disabled": !own }),
        json!({ "type": "slider", "id": "lights_level", "label": l.t("Brightness", "Яркость"), "value": (cfg.lights_level * 100.0).round(),
            "min": 5, "max": 100, "step": 5, "unit": "%", "disabled": !own }),
    ]);
    json!({ "title": l.t("Lights", "Подсветка"), "items": items })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_words() {
        assert_eq!(words("rgb rgb rgb rgb", [255, 0, 1]).as_deref(), Some("16711681 16711681 16711681 16711681"));
        assert_eq!(words("red green blue", [1, 2, 3]).as_deref(), Some("1 2 3"));
        assert_eq!(words("white", [1, 2, 3]), None);
        assert_eq!(words("", [1, 2, 3]), None);
    }

    #[test]
    fn dark_and_back() {
        let d = std::env::temp_dir().join(format!("pad-shell-led-{}", std::process::id()));
        let led = d.join("ally:rgb:joystick_rings");
        std::fs::create_dir_all(&led).unwrap();
        for (f, v) in [("brightness", "128"), ("max_brightness", "255"), ("multi_index", "rgb rgb"), ("multi_intensity", "0 0")] {
            std::fs::write(led.join(f), v).unwrap();
        }
        assert_eq!(find_in(&d), Some(led.clone()));
        let get = |f: &str| std::fs::read_to_string(led.join(f)).unwrap();
        let mut before = None;
        write(&led, Want::Dark, &mut before).unwrap();
        write(&led, Want::Dark, &mut before).unwrap();
        assert_eq!(get("brightness"), "0");
        write(&led, Want::Leave, &mut before).unwrap();
        assert_eq!((get("brightness").as_str(), get("multi_intensity").as_str()), ("128", "0 0"));
        write(&led, Want::Color([0, 0, 255], 0.5), &mut before).unwrap();
        assert_eq!((get("brightness").as_str(), get("multi_intensity").as_str()), ("128", "255 255"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
