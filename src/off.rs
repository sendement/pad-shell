//! Sleep, restart and power off: the section of the panel, and the
//! device's own power button (a press sleeps, a hold opens the section).
//! All of it is logind's to do; we only ask.

use crate::chord::Action;
use crate::config::Config;
use crate::lenta::Lang;
use crate::lenta_net::{act, run};
use evdev::{Device, EventSummary, KeyCode};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub const PAGE: &str = "off";
pub const SHELLS: &str = "shells";
const LOGIND: [&str; 3] = ["org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager"];

/// For tests: everything but the deed.
fn dry() -> bool {
    std::env::var_os("PAD_SHELL_DRY").is_some()
}

// ---------------------------------------------------------------- the page

/// Can the machine sleep? Logind's own answers (`CanSuspend`…) take it up to
/// a second each, so it is not asked: what it forbids it says when told.
fn sleeps() -> bool {
    std::fs::read_to_string("/sys/power/state").is_ok_and(|s| s.split_whitespace().any(|w| w == "mem" || w == "freeze"))
}

/// Programs that asked not to be interrupted: who, why.
fn blockers() -> Vec<(String, String)> {
    let [d, p, i] = LOGIND;
    let v: Value = serde_json::from_str(&run("busctl", &["--system", "--json=short", "call", d, p, i, "ListInhibitors"])).unwrap_or(Value::Null);
    blocking(&v)
}

fn blocking(v: &Value) -> Vec<(String, String)> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    v["data"][0]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x[3] == "block" && s(&x[0]).split(':').any(|w| w == "sleep" || w == "shutdown"))
        .map(|x| (s(&x[1]), s(&x[2])))
        .collect()
}

pub fn page(l: &Lang) -> Value {
    let mut items = Vec::new();
    for (who, why) in blockers() {
        items.push(json!({ "type": "text", "text": format!("{} {who}: {why}", l.t("Asks to wait:", "Просит подождать")) }));
    }
    let mut button = |id: &str, can: bool, label: &str, text: &str, hint: &str| {
        if can {
            items.push(json!({ "type": "button", "id": id, "label": label, "text": text, "hint": hint, "danger": !matches!(id, "sleep" | "lock" | "screen_off") }));
        }
    };
    button("sleep", sleeps(), l.t("Sleep", "Сон"), l.t("Sleep", "Усыпить"),
        l.t("All stays open; downloads stop", "Всё останется открытым, загрузки встанут"));
    button("lock", true, l.t("Lock", "Блокировка"), l.t("Lock", "Заблокировать"),
        l.t("Opened with the gamepad code or the password", "Открывается кодом с геймпада или паролем"));
    button("screen_off", true, l.t("Screen", "Экран"), l.t("Turn off", "Погасить"),
        l.t("Games and sound go on; any button lights it", "Игры и звук продолжают работать, любая кнопка включит"));
    let lost = l.t("What is not saved in games is lost", "Несохранённое в играх пропадёт");
    button("reboot", true, l.t("Restart", "Перезагрузка"), l.t("Restart", "Перезагрузить"), lost);
    button("poweroff", true, l.t("Power off", "Выключение"), l.t("Power off", "Выключить"), lost);
    button("firmware", Path::new("/sys/firmware/efi").exists(), l.t("Restart into BIOS", "Перезагрузка в BIOS"), l.t("Restart", "Перезагрузить"),
        l.t("To the device's own settings", "В настройки самого устройства"));
    // (More about them on a page of their own.)
    if has_shells() && crate::select::shells().len() > 1 {
        items.push(json!({ "type": "button", "id": format!("shell:{}", crate::select::CHOOSE), "label": l.t("Another shell", "Другая оболочка"), "text": l.t("Choose", "Выбрать"),
            "hint": l.t("This shell closes, the choice comes up. Unsaved is lost", "Эта закроется, откроется выбор. Несохранённое пропадёт"), "danger": true }));
    }
    items.push(json!({ "type": "header", "text": l.t("When nobody is about", "При бездействии") }));
    let cfg = Config::load();
    let mins = |v: &[u32]| -> Vec<Value> {
        v.iter()
            .map(|&m| json!({ "value": m.to_string(), "label": if m == 0 { l.t("Never", "Никогда").to_owned() } else { format!("{m} {}", l.t("min", "мин")) } }))
            .collect()
    };
    items.push(json!({ "type": "choice", "id": "idle_screen", "label": l.t("The screen goes dark", "Гасить экран"),
        "value": cfg.idle_screen.to_string(), "options": mins(&[0, 1, 2, 3, 5, 10, 15, 30]),
        "hint": l.t("Not while a program keeps it on (a video)", "Не во время видео и пока программа просит не гасить") }));
    items.push(json!({ "type": "choice", "id": "idle_sleep", "label": l.t("Sleeps", "Сон"),
        "value": cfg.idle_sleep.to_string(), "options": mins(&[0, 5, 10, 15, 20, 30, 60]),
        "hint": l.t("Not while a program asks to wait (downloads)", "Не пока программа просит подождать (загрузки)") }));
    items.push(json!({ "type": "header", "text": l.t("The device's power button", "Кнопка питания на корпусе") }));
    items.push(json!({ "type": "choice", "id": "power_button", "label": l.t("A press", "Нажатие"), "value": Config::load().power_button,
        "options": [
            { "value": "sleep", "label": l.t("Sleeps", "Усыпляет") },
            { "value": "menu", "label": l.t("Opens this", "Открывает раздел") },
            { "value": "none", "label": l.t("Not ours", "Не трогать") },
        ],
        "hint": l.t("A hold opens this section", "Удержание открывает этот раздел") }));
    json!({ "title": l.t("Power", "Питание"), "items": items })
}

/// Is the chooser of shells installed?
pub fn has_shells() -> bool {
    Path::new("/usr/share/wayland-sessions").join(format!("{}.desktop", crate::select::SESSION)).exists()
}

/// Which shells start without a password.
pub fn free_items(l: &Lang, items: &mut Vec<Value>) {
    if !has_shells() {
        return;
    }
    let prefs = crate::select::Prefs::load();
    items.push(json!({ "type": "header", "text": l.t("Start without a password", "Запуск без пароля") }));
    for s in &crate::select::shells() {
        items.push(json!({ "type": "toggle", "id": format!("shell_free:{}", s.id), "label": s.name, "value": prefs.free(&s.id) }));
    }
}

/// The other shells: going there, which starts and which are offered.
pub fn shells_page(l: &Lang) -> Value {
    let all = crate::select::shells();
    let prefs = crate::select::Prefs::load();
    let mut items = Vec::new();
    for s in all.iter().filter(|s| !s.ours() && !prefs.hidden(s)) {
        items.push(json!({ "type": "button", "id": format!("shell:{}", s.id), "label": format!("{} {}", l.t("Go to", "Перейти в"), s.name),
            "text": l.t("Go", "Перейти"), "hint": l.t("This shell closes; unsaved is lost", "Эта оболочка закроется, несохранённое пропадёт") }));
    }
    items.push(json!({ "type": "button", "id": format!("shell:{}", crate::select::CHOOSE), "label": l.t("Choose a shell", "Выбор оболочки"),
        "text": l.t("Open", "Открыть"), "hint": l.t("This shell closes, the choice comes up", "Эта оболочка закроется, откроется выбор") }));
    items.push(json!({ "type": "choice", "id": "shell_default", "label": l.t("Starts by itself", "Запускается сама"), "value": prefs.default,
        "options": all.iter().filter(|s| !prefs.hidden(s)).map(|s| json!({ "value": s.id, "label": s.name })).collect::<Vec<_>>(),
        "hint": l.t("Xbox held at start: the choice", "С зажатой Xbox при включении: выбор") }));
    items.push(json!({ "type": "header", "text": l.t("Offered in the choice", "Предлагать в выборе") }));
    for s in all.iter().filter(|s| !s.ours()) {
        let fixed = s.id == prefs.default;
        items.push(json!({ "type": "toggle", "id": format!("shell_shown:{}", s.id), "label": s.name,
            "value": !prefs.hidden(s), "disabled": fixed,
            "hint": if fixed { l.t("It starts by itself, so it stays", "Запускается сама, поэтому остаётся") } else { l.t("Hidden: not offered anywhere", "Скрытая нигде не предлагается") } }));
    }
    json!({ "title": l.t("Shells", "Оболочки"), "items": items })
}

/// When the device locks by itself.
pub fn lock_items(l: &Lang, items: &mut Vec<Value>) {
    items.push(json!({ "type": "choice", "id": "lock_after", "label": l.t("Locks after sleep", "Блокировать после сна"),
        "value": Config::load().lock_after.to_string(),
        "options": [
            { "value": "-1", "label": l.t("Never", "Никогда") },
            { "value": "0", "label": l.t("Always", "Всегда") },
            { "value": "5", "label": l.t("After 5 min", "Если спал 5 мин") },
            { "value": "15", "label": l.t("After 15 min", "Если спал 15 мин") },
            { "value": "60", "label": l.t("After an hour", "Если спал час") },
        ] }));
    let cfg = Config::load();
    items.push(json!({ "type": "toggle", "id": "lock_wall", "label": l.t("Wallpaper on the lock screen", "Обои на экране блокировки"), "value": cfg.lock_wall,
        "hint": l.t("Without it: what was on the screen, blurred", "Без них: то, что было на экране, размытое") }));
    items.push(json!({ "type": "slider", "id": "lock_blur", "label": l.t("Its blur", "Размытие блокировки"),
        "value": (cfg.lock_blur * 100.0).round(), "min": 10, "max": 100, "step": 10, "unit": "%",
        "hint": l.t("The wallpaper blurs when the password is asked. Windows are always blurred enough not to be read",
                    "Обои размываются при вводе пароля. Окна всегда размыты так, чтобы их было не прочесть") }));
    items.push(json!({ "type": "toggle", "id": "lock_live", "label": l.t("Live blur", "Живое размытие"), "value": cfg.lock_live, "disabled": cfg.lock_wall,
        "hint": l.t("The windows go on moving behind the lock; takes more of the battery", "Окна продолжают двигаться за блокировкой; сильнее расходует батарею") }));
}

/// A setting of the shells' part.
pub fn set_shell(id: &str, v: &Value) -> anyhow::Result<()> {
    let mut p = crate::select::Prefs::load();
    if id == "shell_default" {
        p.default = v.as_str().unwrap_or("hyprland").to_owned();
    } else if let Some(s) = id.strip_prefix("shell_shown:") {
        p.hidden.retain(|h| h != s);
        if v.as_bool() == Some(false) {
            p.hidden.push(s.to_owned());
        }
    } else if let Some(s) = id.strip_prefix("shell_free:") {
        p.free.retain(|f| f != s);
        if v.as_bool() == Some(true) {
            p.free.push(s.to_owned());
        }
    }
    p.save()
}

pub fn press(l: &Lang, id: &str) -> Value {
    if id == "lock" || id == "screen_off" {
        return json!({ "close": true, "then": id });
    }
    if let Some(shell) = id.strip_prefix("shell:") {
        if dry() {
            eprintln!("dry run: {id}");
            return json!({ "close": true });
        }
        if let Err(e) = crate::select::set_next(shell) {
            return json!({ "error": format!("{e:#}") });
        }
        // The session ends; the login manager starts the chooser again.
        let _ = crate::hypr::request_blocking("dispatch hl.dsp.exit()");
        return json!({ "close": true });
    }
    let method = match id {
        "sleep" => "Suspend",
        "reboot" | "firmware" => "Reboot",
        "poweroff" => "PowerOff",
        _ => return json!({}),
    };
    if dry() {
        eprintln!("dry run: {id}");
        return json!({ "close": true });
    }
    let [d, p, i] = LOGIND;
    // Dark on the way out, not a frozen picture.
    // Not when a password is to be asked: it would be asked in the dark.
    let dark = id != "sleep"
        && run("busctl", &["--system", "call", d, p, i, &format!("Can{method}")]).contains("\"yes\"");
    if dark {
        let _ = crate::hypr::request_blocking("dispatch hl.dsp.dpms({ action = \"off\" })");
    }
    // A password may be asked for, on our window.
    let call = |m: &str| act("busctl", &["--system", "--timeout=120", "call", d, p, i, m, "b", "true"], 125);
    let (mut ok, mut e) = if id == "firmware" { call("SetRebootToFirmwareSetup") } else { (true, String::new()) };
    if ok {
        (ok, e) = call(method);
    }
    if !ok && dark {
        let _ = crate::hypr::request_blocking("dispatch hl.dsp.dpms({ action = \"on\" })");
    }
    if ok { json!({ "close": true }) } else { json!({ "error": format!("{}: {e}", l.t("It did not work", "Не получилось")) }) }
}

/// For the power button.
pub async fn sleep() -> anyhow::Result<()> {
    if dry() {
        log::info!("dry run: sleep");
        return Ok(());
    }
    let [d, p, i] = LOGIND;
    let conn = zbus::Connection::system().await?;
    zbus::Proxy::new(&conn, d, p, i).await?.call_method("Suspend", &(true,)).await?;
    Ok(())
}

// ---------------------------------------------------------------- the button

/// Held this long it is a hold.
const LONG: Duration = Duration::from_millis(700);
/// One press comes from several devices (ACPI's only blinks, the key's own
/// lasts as long as the finger): over when none said more for this long.
const SETTLE: Duration = Duration::from_millis(150);
/// The press that woke the machine is not another one.
const WAKING: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Press {
    Short,
    Long,
}

#[derive(Default)]
struct Button {
    down: HashSet<PathBuf>,
    since: Option<Instant>,
    up: Option<Instant>,
    /// Told already, or not to be told.
    done: bool,
    blind: Option<Instant>,
}

impl Button {
    fn event(&mut self, dev: &Path, down: bool, now: Instant) {
        if down {
            if self.since.is_none() {
                self.since = Some(now);
                self.done = self.blind.is_some_and(|t| now < t);
            }
            self.up = None;
            self.down.insert(dev.to_owned());
        } else if self.down.remove(dev) && self.down.is_empty() {
            self.up = Some(now);
        }
    }

    /// When to look again.
    fn due(&self) -> Option<Instant> {
        match (self.up, self.since) {
            (Some(up), _) => Some(up + SETTLE),
            (None, Some(since)) if !self.done => Some(since + LONG),
            _ => None,
        }
    }

    fn tick(&mut self, now: Instant) -> Option<Press> {
        if self.due().is_none_or(|t| now < t) {
            return None;
        }
        if self.up.is_none() {
            self.done = true;
            return Some(Press::Long);
        }
        let told = self.done;
        (self.since, self.up, self.done) = (None, None, false);
        (!told).then_some(Press::Short)
    }

    fn woke(&mut self, now: Instant) {
        *self = Button { blind: Some(now + WAKING), ..Button::default() };
    }
}

/// How long the machine slept since it started.
fn slept() -> Duration {
    let at = |clock| {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(clock, &mut t) };
        Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    };
    at(libc::CLOCK_BOOTTIME).saturating_sub(at(libc::CLOCK_MONOTONIC))
}

enum Heard {
    Key(PathBuf, bool),
    Gone(PathBuf),
}

/// Listen to the devices with a power key that are new. Read beside others:
/// they are keyboards too.
fn listen(known: &mut HashSet<PathBuf>, tx: &UnboundedSender<Heard>) {
    let Ok(dir) = std::fs::read_dir("/dev/input") else { return };
    for path in dir.flatten().map(|e| e.path()) {
        if known.contains(&path) || !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")) {
            continue;
        }
        let Ok(dev) = Device::open(&path) else { continue };
        known.insert(path.clone());
        if !dev.supported_keys().is_some_and(|k| k.contains(KeyCode::KEY_POWER)) || dev.name().is_some_and(|n| n.starts_with("pad-shell")) {
            continue;
        }
        log::debug!("power button: {} ({})", dev.name().unwrap_or("?"), path.display());
        let Ok(mut stream) = dev.into_event_stream() else { continue };
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Ok(ev) = stream.next_event().await {
                if let EventSummary::Key(_, KeyCode::KEY_POWER, v @ (0 | 1)) = ev.destructure()
                    && tx.send(Heard::Key(path.clone(), v == 1)).is_err()
                {
                    return;
                }
            }
            let _ = tx.send(Heard::Gone(path));
        });
    }
}

/// While we hold this logind leaves the button to us.
async fn claim() -> anyhow::Result<zbus::OwnedFd> {
    let [d, p, i] = LOGIND;
    let conn = zbus::Connection::system().await?;
    let r = zbus::Proxy::new(&conn, d, p, i)
        .await?
        .call_method("Inhibit", &("handle-power-key", "pad-shell", "The shell handles the power button", "block"))
        .await?;
    Ok(r.body().deserialize()?)
}

/// Watch the power button from now on.
pub fn spawn(out: UnboundedSender<Action>) {
    tokio::spawn(async move {
        let (tx, mut rx) = unbounded_channel();
        let mut known = HashSet::new();
        let mut button = Button::default();
        let mut asleep = slept();
        let mut ours = None;
        let mut every = tokio::time::interval(Duration::from_secs(5));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let due = button.due();
            let heard = tokio::select! {
                h = rx.recv() => h,
                _ = async { tokio::time::sleep_until(due.unwrap_or_else(Instant::now).into()).await }, if due.is_some() => None,
                _ = every.tick() => {
                    listen(&mut known, &tx);
                    let want = Config::load().power_button != "none";
                    if !want {
                        ours = None;
                    } else if ours.is_none() {
                        ours = Some(claim().await.map_err(|e| log::warn!("power button: {e:#}")).ok());
                    }
                    None
                }
            };
            let now = Instant::now();
            let s = slept();
            if s > asleep + Duration::from_millis(300) {
                log::info!("slept for {:.0?}", s - asleep);
                button.woke(now);
            }
            asleep = s;
            match heard {
                Some(Heard::Key(dev, down)) => button.event(&dev, down, now),
                Some(Heard::Gone(dev)) => {
                    button.event(&dev, false, now);
                    known.remove(&dev);
                }
                None => {}
            }
            let Some(p) = button.tick(now) else { continue };
            let what = match (Config::load().power_button.as_str(), p) {
                ("none", _) => continue,
                ("menu", _) | (_, Press::Long) => Action::PowerMenu,
                _ => Action::Sleep,
            };
            log::info!("power button: {p:?}");
            if out.send(what).is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn one_press_of_two_devices() {
        let (t, a, b) = (Instant::now(), Path::new("acpi"), Path::new("gpio"));
        let mut k = Button::default();
        // ACPI's blink, then the key itself.
        k.event(a, true, t);
        k.event(a, false, t);
        k.event(b, true, t + ms(5));
        assert_eq!(k.tick(t + ms(200)), None);
        k.event(b, false, t + ms(300));
        assert_eq!(k.tick(t + ms(400)), None);
        assert_eq!(k.tick(t + ms(451)), Some(Press::Short));
        assert_eq!((k.tick(t + ms(900)), k.due()), (None, None));
    }

    #[test]
    fn a_hold_is_told_once() {
        let (t, b) = (Instant::now(), Path::new("gpio"));
        let mut k = Button::default();
        k.event(b, true, t);
        assert_eq!(k.tick(t + ms(699)), None);
        assert_eq!(k.tick(t + ms(701)), Some(Press::Long));
        assert_eq!(k.due(), None);
        k.event(b, false, t + ms(1500));
        assert_eq!(k.tick(t + ms(1700)), None);
        // And the next is a press again.
        k.event(b, true, t + ms(2000));
        k.event(b, false, t + ms(2100));
        assert_eq!(k.tick(t + ms(2300)), Some(Press::Short));
    }

    #[test]
    fn waking_is_not_a_press() {
        let (t, b) = (Instant::now(), Path::new("gpio"));
        let mut k = Button::default();
        k.woke(t);
        k.event(b, true, t + ms(50));
        assert_eq!(k.tick(t + ms(1000)), None);
        k.event(b, false, t + ms(1100));
        assert_eq!(k.tick(t + ms(1300)), None);
        k.event(b, true, t + ms(4000));
        k.event(b, false, t + ms(4100));
        assert_eq!(k.tick(t + ms(4300)), Some(Press::Short));
    }

    #[test]
    fn who_asks_to_wait() {
        let v = json!({ "data": [[
            ["sleep", "NetworkManager", "x", "delay", 0, 1],
            ["handle-power-key", "pad-shell", "y", "block", 1000, 2],
            ["shutdown:sleep", "pacman", "Updating", "block", 0, 3]
        ]] });
        assert_eq!(blocking(&v), vec![("pacman".to_owned(), "Updating".to_owned())]);
    }
}
