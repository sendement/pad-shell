//! Screen recording: `pad-shell-rec` (rec/) does it, a program of its own;
//! here it is started, paused while the screen is locked, stopped, and what
//! it says is shown: the dock's mark, the panel's tile, a notification.

use crate::config::Config;
use crate::lenta::Lang;
use crate::sfx::{self, Sound};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const PAGE: &str = "record";

struct Run {
    to: ChildStdin,
    /// The first picture is in it: since when it goes on, and how long it
    /// was before that.
    since: Option<Instant>,
    before: Duration,
    paused: bool,
    /// Paused by the lock, not by hand.
    locked: bool,
    /// Told to stop: the file is being ended.
    ending: bool,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Option<Run>) -> R) -> R {
    f(&mut RUN.lock().unwrap_or_else(|e| e.into_inner()))
}

impl Run {
    fn long(&self) -> Duration {
        self.before + self.since.filter(|_| !self.paused).map_or(Duration::ZERO, |s| s.elapsed())
    }

    fn pause(&mut self, on: bool) {
        if self.paused == on || self.ending {
            return;
        }
        self.before = self.long();
        self.paused = on;
        self.since = self.since.map(|_| Instant::now());
        let _ = self.to.write_all(if on { b"pause\n" } else { b"resume\n" });
    }
}

/// How long it is by now, and whether it is paused; None: nothing is
/// recorded.
pub fn state() -> Option<(u64, bool)> {
    with(|r| r.as_ref().filter(|r| !r.ending).map(|r| (r.long().as_secs(), r.paused)))
}

pub fn words(secs: u64) -> String {
    if secs >= 3600 { format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60) } else { format!("{}:{:02}", secs / 60, secs % 60) }
}

/// The program, beside this one or where the package has it.
fn program() -> PathBuf {
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("pad-shell-rec"))).filter(|p| p.is_file());
    beside.unwrap_or_else(|| "/usr/lib/pad-shell/pad-shell-rec".into())
}

/// Start it, or stop it. `window`: the one in focus (its stable id, title),
/// if that is to be recorded and not the monitor.
pub fn flip(output: &str, window: Option<(String, String)>) -> Result<()> {
    if stop() {
        return Ok(());
    }
    let exe = program();
    if !exe.is_file() {
        bail!("нет программы записи: {}", exe.display());
    }
    let cfg = Config::load();
    let dir = folder();
    std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    let path = free(&dir, window.as_ref().map_or("", |w| w.1.as_str()), &now());
    let mut c = Command::new(&exe);
    match &window {
        Some((id, _)) => c.args(["--window", id]),
        None => c.args(["--output", output]),
    };
    c.arg("--file").arg(&path).args(options(&cfg));
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().with_context(|| exe.display().to_string())?;
    let to = child.stdin.take().context("no input")?;
    log::info!("recording {} into {}", window.as_ref().map_or(output, |w| w.1.as_str()), path.display());
    let taken = with(|r| {
        let free = r.is_none();
        if free {
            *r = Some(Run { to, since: None, before: Duration::ZERO, paused: false, locked: false, ending: false });
        }
        free
    });
    if !taken {
        // (Its input is gone with `to`: it ends by itself.)
        let _ = child.wait();
        bail!("запись уже идёт");
    }
    // Before the first picture, or it would be the first thing heard.
    sfx::play(Sound::ToggleOn);
    std::thread::Builder::new().name("record".into()).spawn(move || follow(child, path))?;
    std::thread::Builder::new().name("record-time".into()).spawn(|| {
        while with(|r| r.is_some()) {
            crate::bar::redraw();
            std::thread::sleep(Duration::from_millis(500));
        }
        crate::bar::redraw();
    })?;
    Ok(())
}

/// False: there was nothing to stop.
pub fn stop() -> bool {
    let was = with(|r| {
        let Some(r) = r else { return false };
        r.ending = true;
        let _ = r.to.write_all(b"stop\n");
        true
    });
    if was {
        crate::bar::redraw();
    }
    was
}

pub fn pause() -> bool {
    with(|r| {
        let Some(r) = r else { return false };
        let on = !r.paused;
        r.pause(on);
        true
    })
}

/// The lock screen is no part of it, nor is what is typed there.
pub fn locked(on: bool) {
    with(|r| {
        let Some(r) = r else { return };
        if on && !r.paused {
            r.pause(true);
            r.locked = true;
        } else if !on && std::mem::take(&mut r.locked) {
            r.pause(false);
        }
    });
}

/// What it says, till its end.
fn follow(mut child: Child, path: PathBuf) {
    let (mut saved, mut error) = (None, None);
    if let Some(out) = child.stdout.take() {
        for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            log::info!("recording: {l}");
            let v: Value = serde_json::from_str(&l).unwrap_or(Value::Null);
            if v["on"].is_string() {
                with(|r| {
                    if let Some(r) = r {
                        r.since = Some(Instant::now());
                    }
                });
            }
            if v["saved"].is_string() {
                saved = Some((v["secs"].as_f64().unwrap_or(0.0), v["bytes"].as_u64().unwrap_or(0)));
            }
            if let Some(e) = v["error"].as_str() {
                error = Some(e.to_owned());
            }
        }
    }
    let end = child.wait();
    with(|r| *r = None);
    match saved {
        Some((secs, bytes)) => {
            sfx::play(Sound::ToggleOff);
            told(&path, "Запись сохранена", &format!("{} · {} · {}", name(&path), words(secs.round() as u64), size(bytes)));
        }
        None => {
            let why = error.unwrap_or_else(|| format!("программа записи закрылась ({})", end.map_or_else(|e| e.to_string(), |s| s.to_string())));
            log::warn!("recording: {why}");
            sfx::play(Sound::Bad);
            // What there is of it can be played.
            let some = std::fs::metadata(&path).is_ok_and(|m| m.len() > 100_000);
            if !some {
                let _ = std::fs::remove_file(&path);
            }
            told(if some { &path } else { Path::new("") }, if some { "Запись прервалась" } else { "Запись не вышла" }, &why);
        }
    }
}

/// A notification with the file to open; waits till it is gone.
fn told(path: &Path, title: &str, body: &str) {
    let mut c = Command::new("notify-send");
    c.args(["-a", "Запись экрана", "-i", "video-x-generic", "-h", "boolean:suppress-sound:true"]);
    if path.as_os_str().is_empty() {
        let _ = c.args([title, body]).status();
        return;
    }
    c.args(["-A", "default=Открыть", "-A", "open=Открыть", "-A", "folder=Показать в папке", title, body]);
    let said = c.output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
    let what = match said.as_str() {
        "default" | "open" => path,
        "folder" => path.parent().unwrap_or(path),
        _ => return,
    };
    let _ = Command::new("xdg-open").arg(what).status();
}

fn name(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn size(b: u64) -> String {
    let mb = b as f64 / 1e6;
    if mb >= 1000.0 { format!("{:.1} ГБ", mb / 1000.0) } else { format!("{:.0} МБ", mb.max(1.0)) }
}

fn ru() -> bool {
    std::env::var("LANG").unwrap_or_default().starts_with("ru")
}

/// The user's own folder of videos, a folder in it.
fn folder() -> PathBuf {
    let out = Command::new("xdg-user-dir").arg("VIDEOS").output().ok();
    let own = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).filter(|p| !p.is_empty()).map(PathBuf::from);
    let videos = own.unwrap_or_else(|| Path::new(&std::env::var("HOME").unwrap_or_default()).join("Videos"));
    videos.join(if ru() { "Записи экрана" } else { "Recordings" })
}

fn now() -> String {
    let out = Command::new("date").arg("+%Y-%m-%d %H-%M-%S").output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default()
}

/// A name nothing has yet: of what is recorded, and when.
fn free(dir: &Path, title: &str, now: &str) -> PathBuf {
    let title: String = title.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { ' ' } else { c }).collect();
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    let title = title.trim_matches(['.', ' ']);
    let title = if title.is_empty() { if ru() { "Запись" } else { "Recording" } } else { title };
    let of = |n: u32| dir.join(if n == 1 { format!("{title} {now}.mp4") } else { format!("{title} {now} ({n}).mp4") });
    (1..).map(of).find(|p| !p.exists()).expect("some number is free")
}

fn options(cfg: &Config) -> Vec<String> {
    let mut v: Vec<String> = ["--fps", &cfg.rec_fps.to_string(), "--codec", &cfg.rec_codec, "--quality", &cfg.rec_quality.to_string()].map(String::from).to_vec();
    if cfg.rec_cursor {
        v.push("--cursor".into());
    }
    if matches!(cfg.rec_sound.as_str(), "system" | "both") {
        v.extend(["--sound", "@DEFAULT_MONITOR@"].map(String::from));
    }
    if matches!(cfg.rec_sound.as_str(), "mic" | "both") {
        v.extend(["--sound", "@DEFAULT_SOURCE@"].map(String::from));
    }
    v
}

/// The window alone and not the monitor: as set, for the window in focus.
pub fn by_window(cfg: &Config, game: bool) -> bool {
    match cfg.rec_what.as_str() {
        "window" => true,
        "screen" => false,
        _ => game,
    }
}

pub fn page(l: &Lang) -> Value {
    let cfg = Config::load();
    let items = json!([
        { "type": "text", "text": crate::hotkeys::hint(l, l.t(
            "Start and stop: the tile in the control panel, Super + Alt + R, or a button of your choice in \"Hotkeys\". A press on the red mark on the dock stops it too. While the screen is locked it is paused.",
            "Начать и остановить: плитка в панели управления, Super + Alt + R или любая кнопка, выбранная в «Горячих клавишах». Нажатие на красный значок на доке тоже останавливает. Пока экран заблокирован, запись на паузе."), "Super + Alt + R", "record") },
        { "type": "choice", "id": "rec_what", "label": l.t("Record", "Что записывать"), "value": cfg.rec_what, "options": [
            { "value": "auto", "label": l.t("In a game its window, else the screen", "В игре — её окно, иначе экран") },
            { "value": "screen", "label": l.t("The whole screen", "Весь экран") },
            { "value": "window", "label": l.t("The window in focus", "Окно в фокусе") },
          ], "hint": l.t("A window is recorded by itself: no notifications or numbers over it", "Окно пишется само по себе: без уведомлений и показателей поверх него") },
        { "type": "choice", "id": "rec_sound", "label": l.t("Sound", "Звук"), "value": cfg.rec_sound, "options": [
            { "value": "system", "label": l.t("What plays", "Что играет") },
            { "value": "both", "label": l.t("What plays and the microphone", "Что играет и микрофон") },
            { "value": "mic", "label": l.t("The microphone", "Микрофон") },
            { "value": "none", "label": l.t("None", "Без звука") },
          ] },
        { "type": "choice", "id": "rec_fps", "label": l.t("Frames a second", "Кадров в секунду"), "value": cfg.rec_fps.to_string(), "options": [
            { "value": "30", "label": "30" }, { "value": "60", "label": "60" }, { "value": "120", "label": "120" },
          ] },
        { "type": "choice", "id": "rec_quality", "label": l.t("Quality", "Качество"), "value": cfg.rec_quality.to_string(), "options": [
            { "value": "1", "label": l.t("Small file", "Маленький файл") },
            { "value": "2", "label": l.t("Usual", "Обычное") },
            { "value": "3", "label": l.t("High", "Высокое") },
            { "value": "4", "label": l.t("The best", "Наилучшее") },
          ], "hint": l.t("Usual: up to 90 MB a minute at 1080p, 60 a second", "Обычное: до 90 МБ в минуту при 1080p и 60 к/с") },
        { "type": "choice", "id": "rec_codec", "label": l.t("Format", "Формат"), "value": cfg.rec_codec, "options": [
            { "value": "h264", "label": l.t("H.264: plays everywhere", "H.264: открывается везде") },
            { "value": "hevc", "label": l.t("HEVC: smaller", "HEVC: меньше размер") },
            { "value": "av1", "label": l.t("AV1: the smallest", "AV1: самый маленький") },
          ], "hint": l.t("One the graphics card cannot do gives way to another", "Если видеокарта формат не умеет, берётся другой") },
        { "type": "toggle", "id": "rec_cursor", "label": l.t("The mouse pointer", "Указатель мыши"), "value": cfg.rec_cursor },
    ]);
    json!({ "title": l.t("Screen recording", "Запись экрана"), "items": items })
}

pub fn set(l: &Lang, id: &str, v: &Value) -> Value {
    let word = v.as_str().unwrap_or_default();
    let res = match id {
        "rec_what" | "rec_sound" | "rec_codec" => crate::config::set(id, toml_edit::value(word)),
        "rec_fps" | "rec_quality" => match word.parse::<i64>() {
            Ok(n) => crate::config::set(id, toml_edit::value(n)),
            Err(e) => Err(e.into()),
        },
        "rec_cursor" => crate::config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        _ => Err(anyhow::anyhow!("no such setting: {id}")),
    };
    match res {
        Ok(()) => page(l),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_files() {
        let d = std::env::temp_dir().join(format!("pad-shell-rec-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let of = |t: &str| free(&d, t, "2026").file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(of("Black Myth: Wukong"), "Black Myth Wukong 2026.mp4");
        assert_eq!(of("../../a/b"), "a b 2026.mp4");
        assert_eq!(of(&"я".repeat(100)), format!("{} 2026.mp4", "я".repeat(60)));
        std::fs::write(d.join("x 2026.mp4"), b"").unwrap();
        assert_eq!(of("x"), "x 2026 (2).mp4");
        assert!(["Запись 2026.mp4", "Recording 2026.mp4"].contains(&of("...").as_str()));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn how_long_and_how_big() {
        assert_eq!((words(5).as_str(), words(754).as_str(), words(3725).as_str()), ("0:05", "12:34", "1:02:05"));
        assert_eq!((size(10).as_str(), size(83_400_000).as_str(), size(1_250_000_000).as_str()), ("1 МБ", "83 МБ", "1.2 ГБ"));
    }

    #[test]
    fn what_is_asked_of_it() {
        let mut c = Config { rec_sound: "both".into(), ..Config::default() };
        assert_eq!(options(&c).iter().filter(|o| *o == "--sound").count(), 2);
        c.rec_sound = "none".into();
        assert!(!options(&c).contains(&"--sound".to_string()));
        assert!(by_window(&c, true) && !by_window(&c, false));
        c.rec_what = "screen".into();
        assert!(!by_window(&c, true));
    }
}
