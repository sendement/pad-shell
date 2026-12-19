//! Frame generation in the running game. lenta's module "framegen" turns it
//! on; a game started so carries its name there in the environment. Over
//! the game it is paused or changed here, by the module itself.

use crate::lenta::Lang;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

pub const PAGE: &str = "frames";
const MODULE: &str = "framegen";

/// Its name in the module's files, if generation was on when it started.
fn profile(env: &[u8]) -> Option<String> {
    let get = |k: &str| env.split(|b| *b == 0).find_map(|kv| kv.strip_prefix(k.as_bytes())).map(|v| String::from_utf8_lossy(v).into_owned());
    ["HAQENGINE_PROFILE=", "MAKO_PROFILE=", "LSFGVK_PROFILE="].into_iter().filter_map(get).find(|p| p.starts_with("lenta-"))
}

/// The game looked at last: its name there and its process.
fn running() -> Option<(String, u32)> {
    let all: Value = serde_json::from_str(&crate::hypr::request_blocking("j/clients").ok()?).ok()?;
    let mut all: Vec<&Value> = all.as_array()?.iter().collect();
    all.sort_by_key(|w| w["focusHistoryID"].as_i64().filter(|n| *n >= 0).unwrap_or(i64::MAX));
    all.into_iter().find_map(|w| {
        let pid = u32::try_from(w["pid"].as_i64()?).ok().filter(|p| *p > 0)?;
        Some((profile(&std::fs::read(format!("/proc/{pid}/environ")).ok()?)?, pid))
    })
}

/// The module's folder (the user's own goes first, as in lenta) and its data.
fn module() -> Option<(PathBuf, PathBuf)> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let own = data.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?.join("lenta");
    let dir = [own.join("modules"), "/usr/local/share/lenta/modules".into(), "/usr/share/lenta/modules".into()]
        .into_iter()
        .map(|d| d.join(MODULE))
        .find(|d| d.join("framegen.py").is_file())?;
    Some((dir, own.join("module-data").join(MODULE)))
}

fn ask(l: &Lang, game: &(String, u32), what: Option<(&str, &Value)>) -> Option<Value> {
    let (dir, data) = module()?;
    let mut q = json!({ "op": "page", "page": "live", "lang": if l.0 { "ru" } else { "en" }, "profile": game.0, "pid": game.1 });
    if let Some((id, value)) = what {
        q["op"] = json!("set");
        q["id"] = json!(id);
        q["value"] = value.clone();
    }
    let mut c = Command::new("python3")
        .args(["-B", "framegen.py"])
        .current_dir(dir)
        .env("LENTA_MODULE_DATA", data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let _ = writeln!(c.stdin.take()?, "{q}");
    let until = Instant::now() + Duration::from_secs(5);
    // Its answer is smaller than a pipe holds.
    while c.try_wait().ok()?.is_none() {
        if Instant::now() > until {
            let _ = c.kill();
            let _ = c.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = c.wait_with_output().ok()?.stdout;
    let a: Value = serde_json::from_slice(&out).ok()?;
    a["items"].as_array().is_some_and(|i| !i.is_empty()).then_some(a)
}

fn read_state(a: &Value) -> Option<(bool, u32)> {
    Some((a["state"]["on"].as_bool()?, a["state"]["mult"].as_u64()? as u32))
}

/// Is it on now, and how many frames for one; `None` = no such game runs.
/// Asked every second while the panel is open: the module only when its
/// settings have changed.
pub fn now() -> Option<(bool, u32)> {
    type Seen = ((String, u32), Option<SystemTime>, Option<(bool, u32)>);
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let game = running()?;
    let at = std::fs::metadata(module()?.1.join("state.json")).and_then(|m| m.modified()).ok();
    let mut seen = SEEN.lock().unwrap();
    if let Some((g, t, v)) = &*seen
        && *g == game
        && *t == at
    {
        return *v;
    }
    let v = ask(&Lang(true), &game, None).as_ref().and_then(read_state);
    *seen = Some((game, at, v));
    v
}

/// On or off in the running game; its next start is as it was set in lenta.
pub fn run(on: bool) -> Result<(), String> {
    let game = running().ok_or("Игра уже закрыта")?;
    ask(&Lang(true), &game, Some(("run", &json!(on)))).map(|_| ()).ok_or("Модуль генерации кадров не ответил".into())
}

fn none(l: &Lang) -> Value {
    json!({ "title": l.t("Frame generation", "Генерация кадров"), "refresh": 3000, "items": [{ "type": "text", "text": l.t(
        "No game with frame generation is running. It is turned on in lenta, on the game's page.",
        "Сейчас не запущена игра с генерацией кадров. Включается она в Lenta, на странице игры.") }] })
}

pub fn page(l: &Lang) -> Value {
    running().and_then(|g| ask(l, &g, None)).unwrap_or_else(|| none(l))
}

pub fn set(l: &Lang, id: &str, value: &Value) -> Value {
    running().and_then(|g| ask(l, &g, Some((id, value)))).unwrap_or_else(|| none(l))
}

/// The way to the page, while there is such a game.
pub fn link(l: &Lang) -> Option<Value> {
    let a = ask(l, &running()?, None)?;
    let (on, mult) = read_state(&a)?;
    Some(json!({ "type": "link", "page": PAGE, "label": l.t("Frame generation", "Генерация кадров"),
        "value": words(l, on, mult, &a) }))
}

/// "2× · 30 → 60 FPS": the rates when the engine tells them.
fn words(l: &Lang, on: bool, mult: u32, a: &Value) -> String {
    if !on {
        return l.t("Paused", "Пауза").into();
    }
    let rate = a["items"].as_array().into_iter().flatten().find(|i| i["type"] == "info").and_then(|i| i["value"].as_str());
    rate.map_or_else(|| format!("{mult}×"), |r| format!("{mult}× · {r}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_is_known_by_its_environment() {
        assert_eq!(profile(b"A=1\0HAQENGINE=1\0HAQENGINE_PROFILE=lenta-own_17\0B=2").as_deref(), Some("lenta-own_17"));
        assert_eq!(profile(b"MAKO_PROFILE=lenta-steam_5\0").as_deref(), Some("lenta-steam_5"));
        // Another program's, or the user's own.
        assert_eq!(profile(b"HAQENGINE_PROFILE=Game.exe\0XHAQENGINE_PROFILE=lenta-x\0"), None);
        assert_eq!(profile(b""), None);
    }

    #[test]
    fn the_tile_reads_the_state() {
        assert_eq!(read_state(&json!({ "state": { "on": false, "mult": 3 } })), Some((false, 3)));
        assert_eq!(read_state(&json!({ "items": [] })), None);
        let a = json!({ "items": [{ "type": "info", "value": "30 → 60 FPS" }] });
        assert_eq!(words(&Lang(true), true, 2, &a), "2× · 30 → 60 FPS");
        assert_eq!(words(&Lang(true), true, 2, &json!({})), "2×");
        assert_eq!(words(&Lang(true), false, 2, &a), "Пауза");
    }
}
