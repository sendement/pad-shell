//! The saver: one switch that has the machine live on little, and gives all
//! of it back. What it holds is done where it belongs: the power limit in
//! `tune.rs`, the screen's rate in `screen.rs`, the sticks' lights in
//! `lights.rs`; here are the switch itself, the brightness, and turning on
//! by itself when the battery runs low.

use crate::config::Config;
use crate::lenta::Lang;
use crate::lights::{self, Lights};
use crate::quick;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

pub const PAGE: &str = "saver";

fn file() -> PathBuf {
    crate::profile::state_dir().join("saver")
}

/// The brightness it found, and the one it set: "0.500 0.250".
fn light_file() -> PathBuf {
    crate::profile::state_dir().join("saver-light")
}

/// On? "auto": by itself, so it goes off by itself as well.
fn state() -> String {
    std::fs::read_to_string(file()).map(|s| s.trim().to_owned()).unwrap_or_default()
}

pub fn on() -> bool {
    matches!(state().as_str(), "on" | "auto")
}

/// Ours is on, or the machine's own profile is the thrifty one (a laptop's
/// key, the desktop's power menu).
pub fn sparing() -> bool {
    on() || std::fs::read_to_string("/sys/firmware/acpi/platform_profile").is_ok_and(|p| thrifty(p.trim()))
}

fn thrifty(profile: &str) -> bool {
    matches!(profile, "low-power" | "quiet" | "cool")
}

/// The blur follows (`theme::apply_hypr`). The machine's profile has no
/// event all drivers send: looked at now and then.
fn follow_blur() {
    let mut was = None;
    loop {
        let now = sparing() && Config::load().saver_blur;
        if was.is_some_and(|w| w != now) {
            log::info!("saver: {} blur", if now { "the light" } else { "the full" });
            crate::theme::apply_hypr();
        }
        was = Some(now);
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn write(f: PathBuf, text: &str) -> std::io::Result<()> {
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = f.with_extension("new");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, f)
}

/// From any process: the daemon sees the file change.
pub fn set(on: bool) -> std::io::Result<()> {
    write(file(), if on { "on" } else { "off" })
}

/// What to make of the battery: `Some(x)`: go there by itself.
fn by_itself(state: &str, below: u32, battery: Option<(u8, bool)>, refused: bool) -> Option<&'static str> {
    let (pct, plugged) = battery?;
    match state {
        "auto" if plugged || below == 0 => Some("off"),
        "on" | "auto" => None,
        _ if !plugged && !refused && below > 0 && pct as u32 <= below => Some("auto"),
        _ => None,
    }
}

/// The brightness for the saver coming or going: what to set, and what to
/// remember.
fn dim(on: bool, now: f32, most: f32, kept: Option<(f32, f32)>) -> (Option<f32>, Option<(f32, f32)>) {
    let same = |a: f32, b: f32| (a - b).abs() < 0.02;
    match (on, kept) {
        (true, None) if now > most + 0.005 => (Some(most), Some((now, most))),
        // Moved by hand since: let it be.
        (false, Some((was, ours))) => (same(now, ours).then_some(was), None),
        (_, k) => (None, k),
    }
}

fn follow(rx: &Receiver<()>) {
    let mut lights = Lights::default();
    let mut before: Option<bool> = None;
    // Turned off by hand while the battery is low: not on again till it
    // was charged.
    let mut refused = false;
    let mut last = String::new();
    let mut clock = (Instant::now(), SystemTime::now());
    loop {
        // The battery has no events; a change of the files wakes us.
        let files = rx.recv_timeout(Duration::from_secs(10)).is_ok();
        while rx.recv_timeout(Duration::from_millis(40)).is_ok() {}
        let slept = clock.1.elapsed().unwrap_or_default() > clock.0.elapsed() + Duration::from_secs(5);
        clock = (Instant::now(), SystemTime::now());
        let cfg = Config::load();
        let battery = crate::bar::battery();
        let mut s = state();
        if battery.is_none_or(|b| b.1) {
            refused = false;
        } else if s == "off" && matches!(last.as_str(), "on" | "auto") {
            refused = true;
        }
        if let Some(to) = by_itself(&s, cfg.saver_below, battery, refused) {
            log::info!("saver: {to} by itself, battery {battery:?}");
            if let Err(e) = write(file(), to) {
                log::warn!("saver: {e}");
            }
            s = to.to_owned();
        }
        let on = matches!(s.as_str(), "on" | "auto");
        if before != Some(on) {
            if before.is_some() || on {
                log::info!("saver: {}", if on { "on" } else { "off" });
            }
            before = Some(on);
            let kept = std::fs::read_to_string(light_file()).ok().and_then(|t| {
                let mut n = t.split_whitespace().map(|n| n.parse::<f32>().ok());
                Some((n.next()??, n.next()??))
            });
            if let Some(now) = quick::brightness() {
                let (to, keep) = dim(on && cfg.saver_light, now, cfg.saver_level.clamp(0.05, 1.0), kept);
                if let Some(v) = to {
                    let (ok, e) = quick::set_level(quick::Level::Brightness, v);
                    if !ok {
                        log::warn!("saver: brightness: {e}");
                    }
                }
                let done = match keep {
                    Some((a, b)) if keep != kept => write(light_file(), &format!("{a:.3} {b:.3}")),
                    None if kept.is_some() => std::fs::remove_file(light_file()),
                    _ => Ok(()),
                };
                if let Err(e) = done {
                    log::warn!("saver: {e}");
                }
            }
        }
        last = s;
        if files || slept {
            lights.follow(&cfg, on, slept);
        }
    }
}

pub fn spawn() {
    let (tx, rx) = channel();
    let _ = tx.send(());
    let files = move || {
        let dirs = [crate::config::path().parent().map(std::path::Path::to_owned), Some(crate::profile::state_dir())];
        if let Err(e) = crate::bar::watch(dirs.into_iter().flatten(), || tx.send(()).is_ok()) {
            log::warn!("saver: watching the settings: {e}");
        }
    };
    for (name, f) in [("saver-files", Box::new(files) as Box<dyn FnOnce() + Send>), ("saver", Box::new(move || follow(&rx))), ("saver-blur", Box::new(follow_blur))] {
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
            log::warn!("{name}: {e}");
        }
    }
}

// ---------------------------------------------------------------- the page

pub fn page(l: &Lang) -> Value {
    let cfg = Config::load();
    let s = state();
    let on = matches!(s.as_str(), "on" | "auto");
    let below = |n: u32| json!({ "value": n, "label": format!("{} {n} %", l.t("At", "При")) });
    let mut items = vec![
        json!({ "type": "toggle", "id": "saver", "label": l.t("Saver", "Экономия"), "value": on,
            "hint": match s.as_str() {
                "auto" => l.t("Came on by itself: the battery is low", "Включилась сама: мало заряда"),
                _ => l.t("Off, all is as it was", "Выключишь, и всё вернётся как было"),
            } }),
        json!({ "type": "choice", "id": "saver_below", "label": l.t("By itself", "Включать самой"), "value": cfg.saver_below,
            "options": [{ "value": 0, "label": l.t("Never", "Никогда") }, below(10), below(15), below(20), below(30), below(50)],
            "hint": l.t("Goes off when the charger is in", "На зарядке выключится") }),
        json!({ "type": "header", "text": l.t("What it does", "Что она делает") }),
    ];
    if let Some(w) = crate::tune::least() {
        items.push(json!({ "type": "toggle", "id": "saver_tdp", "label": format!("{} {w} {}", l.t("Processor at", "Процессор на"), l.t("W", "Вт")),
            "value": cfg.saver_tdp, "hint": l.t("No boost. Games get slow, the desktop does not", "Без ускорения. Игры станут медленнее, рабочий стол нет") }));
    }
    // Measured on the Ally: elsewhere only in words.
    let ally = crate::devices::ally();
    items.push(json!({ "type": "toggle", "id": "saver_light", "label": l.t("Dimmer screen", "Тусклее экран"), "value": cfg.saver_light,
        "hint": if ally {
            l.t("The whole range is worth about 1.2 W", "Вся шкала яркости стоит около 1,2 Вт")
        } else {
            l.t("The backlight is among the biggest draws", "Подсветка — один из главных потребителей")
        } }));
    items.push(json!({ "type": "slider", "id": "saver_level", "label": l.t("Not brighter than", "Не ярче"), "value": (cfg.saver_level * 100.0).round(),
        "min": 5, "max": 80, "step": 5, "unit": "%", "disabled": !cfg.saver_light }));
    items.push(json!({ "type": "toggle", "id": "saver_hz", "label": l.t("Screen at 60 Hz", "Экран на 60 Гц"), "value": cfg.saver_hz,
        "hint": if ally {
            l.t("Matters in games; a still picture gains about 0.1 W", "Важно в играх: на неподвижной картинке всего 0,1 Вт")
        } else {
            l.t("Matters in games; a still picture gains little", "Важно в играх: на неподвижной картинке выигрыш мал")
        } }));
    items.push(json!({ "type": "toggle", "id": "saver_blur", "label": l.t("Lighter blur", "Лёгкое размытие"), "value": cfg.saver_blur,
        "hint": l.t("Behind the panels the wallpaper, not the windows: smoother motion. In the machine's own power saving as well",
                    "За панелями размыты обои, а не окна: анимации плавнее. Работает и в режиме экономии самого ноутбука") }));
    if lights::find().is_some() {
        items.push(json!({ "type": "toggle", "id": "saver_lights", "label": l.t("Stick lights off", "Погасить стики"), "value": cfg.saver_lights }));
    }
    json!({ "title": l.t("Saver", "Экономия"), "items": items })
}

pub fn nav_value(l: &Lang) -> String {
    if on() { l.t("On", "Вкл").to_owned() } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machines_own_thrift() {
        assert!(thrifty("low-power") && thrifty("quiet"));
        assert!(!thrifty("balanced") && !thrifty("performance") && !thrifty("custom"));
    }

    #[test]
    fn comes_by_itself() {
        let low = Some((14, false));
        assert_eq!(by_itself("", 15, low, false), Some("auto"));
        assert_eq!(by_itself("off", 15, low, false), Some("auto"));
        assert_eq!(by_itself("off", 15, low, true), None);
        assert_eq!(by_itself("off", 0, low, false), None);
        assert_eq!(by_itself("off", 15, Some((40, false)), false), None);
        assert_eq!(by_itself("auto", 15, Some((14, true)), false), Some("off"));
        assert_eq!(by_itself("on", 15, Some((14, true)), false), None);
        assert_eq!(by_itself("off", 15, None, false), None);
    }

    #[test]
    fn brightness_comes_back() {
        assert_eq!(dim(true, 0.6, 0.25, None), (Some(0.25), Some((0.6, 0.25))));
        // Dim enough already.
        assert_eq!(dim(true, 0.2, 0.25, None), (None, None));
        // Started again while on.
        assert_eq!(dim(true, 0.25, 0.25, Some((0.6, 0.25))), (None, Some((0.6, 0.25))));
        assert_eq!(dim(false, 0.25, 0.25, Some((0.6, 0.25))), (Some(0.6), None));
        // Moved by hand meanwhile.
        assert_eq!(dim(false, 0.4, 0.25, Some((0.6, 0.25))), (None, None));
        assert_eq!(dim(false, 0.4, 0.25, None), (None, None));
    }
}
