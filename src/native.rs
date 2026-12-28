//! The tab on a game's page in lenta: the HUD over it (src/hud.rs), and who
//! has the pad there. Either the
//! shell (games see an Xbox pad, its layouts work), or the game sees a
//! Sony pad itself: adaptive triggers, its fine vibration, its touchpad.
//!
//! What a game sees is settled when it starts, by the list of pads hidden
//! from it; lenta puts ours in the game's start and remembers it.

use crate::lenta::Lang;
use serde_json::{Value, json};

/// lenta's name for a game's tab.
pub const PAGE: &str = "game";
pub const VAR: &str = "SDL_GAMECONTROLLER_IGNORE_DEVICES";

/// The HUD's layers: the one near the game, the one near the driver, and what
/// the HUD is to call the game.
const HUD: &str = "PAD_SHELL_FRAMES";
const LAYERS: &str = "VK_INSTANCE_LAYERS";
const NAME: &str = "PAD_SHELL_GAME";
/// DirectX 8 drawn by DXVK: most Protons leave it to WineD3D, on OpenGL,
/// where frames are not counted.
const OLD: &str = "PROTON_DXVK_D3D8";

/// The button that has lenta restart Steam.
const RESTART: &str = "steam_restart";

/// The Steam game of this window class, if lenta is to start it with the
/// frames' layer.
pub fn chosen_for(class: &str) -> Option<u64> {
    let id: u64 = class.strip_prefix("steam_app_")?.parse().ok()?;
    let data = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
    let data = data.or_else(|| Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    std::fs::read_to_string(data.join(format!("lenta/launch/steam_{id}.sh"))).is_ok_and(|s| has_layer(&s)).then_some(id)
}

/// Does Steam start this game through lenta's script? (Its file is written
/// while it is closed, and read as it comes up.)
pub fn steam_knows(id: u64) -> bool {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else { return false };
    [".local/share/Steam", ".steam/steam", ".var/app/com.valvesoftware.Steam/.local/share/Steam"]
        .iter()
        .filter_map(|r| std::fs::read_dir(home.join(r).join("userdata")).ok())
        .flatten()
        .flatten()
        .any(|u| std::fs::read(u.path().join("config/localconfig.vdf")).is_ok_and(|t| goes_through(&String::from_utf8_lossy(&t), id)))
}

fn goes_through(config: &str, id: u64) -> bool {
    let mark = format!("/lenta-run steam_{id} ");
    config.lines().any(|l| l.trim_start().starts_with("\"LaunchOptions\"") && l.contains(&mark))
}

fn has_layer(script: &str) -> bool {
    script.lines().any(|l| l.strip_prefix("export ").and_then(|l| l.strip_prefix(HUD)).is_some_and(|l| l.starts_with('=')))
}

/// For module.json.
pub fn hook() -> Value {
    json!({ "label": { "en": "Shell", "ru": "Шелл" }, "sources": ["own", "steam"] })
}

/// What is chosen for a game. Steam's have Steam Input: no pads there.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Choice {
    native: bool,
    hud: bool,
    old: bool,
}

impl Choice {
    fn of(game: &Value) -> Choice {
        let env = &game["added"]["env"];
        Choice { native: env[VAR].is_string(), hud: env[HUD].is_string(), old: env[OLD].is_string() }
    }

    /// Our part of the game's start; null: none.
    fn part(self, game: &Value, list: impl Fn() -> String, run: Option<String>) -> Value {
        let mut env = serde_json::Map::new();
        if self.native {
            env.insert(VAR.into(), json!(list()));
        }
        if self.hud {
            env.insert(HUD.into(), json!("1"));
            env.insert(LAYERS.into(), json!("VK_LAYER_PAD_SHELL_screen"));
            env.insert(NAME.into(), json!(game["title"].as_str().unwrap_or_default()));
        }
        if self.old {
            env.insert(OLD.into(), json!("1"));
        }
        match run.filter(|_| self.hud) {
            Some(run) => json!({ "env": env, "wrap": [run] }),
            None if env.is_empty() => Value::Null,
            None => json!({ "env": env }),
        }
    }
}

/// The list without Sony's pads.
fn without_sony(list: &str) -> String {
    list.split(',').map(str::trim).filter(|d| !d.is_empty() && !d.to_lowercase().starts_with("0x054c/")).collect::<Vec<_>>().join(",")
}

/// What the shell hides from games now: as it told the session, else as
/// lenta was started with.
fn hidden_now() -> String {
    let out = std::process::Command::new("systemctl").args(["--user", "show-environment"]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix(VAR)?.strip_prefix('='))
        .map(|v| v.trim_matches(|c| "$'\"".contains(c)).to_owned())
        .or_else(|| std::env::var(VAR).ok())
        .unwrap_or_default()
}

pub fn page(l: &Lang, game: &Value) -> Value {
    page_with(l, game, || without_sony(&hidden_now()), crate::hud::runner())
}

fn page_with(l: &Lang, game: &Value, list: impl Fn() -> String, run: Option<String>) -> Value {
    // An older lenta would take the choice and do nothing with it.
    if !game["added"].is_object() {
        return json!({ "title": l.t("Shell", "Шелл"), "items": [{ "type": "text", "text": l.t(
            "This needs a newer lenta.", "Для этого нужна более новая Lenta.") }] });
    }
    let now = Choice::of(game);
    let mut a = view(l, now, game);
    // The shell hides other pads since then, or the game has another name:
    // our part is brought up to date.
    let part = now.part(game, list, run);
    let wrap = |p: &Value| p["wrap"].as_array().cloned().unwrap_or_default();
    if !part.is_null() && (part["env"] != game["added"]["env"] || wrap(&part) != wrap(&game["added"])) {
        a["launch"] = part;
    }
    a
}

fn view(l: &Lang, now: Choice, game: &Value) -> Value {
    let ready = crate::hud::ready();
    // lenta says how it was when the tab was opened: Steam may know by now.
    let pending = game["launch"] == "pending" && !game["steam_appid"].as_u64().is_some_and(steam_knows);
    let mut items = vec![json!({
        "type": "toggle", "id": "hud", "label": l.t("Numbers and the frame limit", "Показатели и ограничение кадров"), "value": now.hud, "disabled": !ready && !now.hud,
        "hint": match (ready, pending) {
            (false, _) => l.t("The Vulkan layer that counts frames is not installed here", "Здесь не установлен слой Vulkan, который считает кадры").to_owned(),
            (_, true) => l.t("Works after Steam is restarted", "Заработает после перезапуска Steam").to_owned(),
            _ => crate::hotkeys::hint(l, l.t("From the game's next start. Numbers: Super + G, the limit: “Performance” in the shell's settings", "Со следующего запуска игры. Показатели — Super + G, ограничение — «Производительность» в настройках шелла"), "Super + G", "hud"),
        }
    }), json!({
        "type": "toggle", "id": "old", "label": l.t("DirectX 8 through Vulkan", "DirectX 8 через Vulkan"), "value": now.old,
        "hint": l.t("For old games, as Morrowind, whose numbers don't show. With Proton; if the picture breaks, turn it off", "Для старых игр вроде Morrowind, если показатели не появляются. Работает с Proton; если картинка испортится — выключи"),
    })];
    let waiting = game["source"] == "steam" && pending && (now.hud || now.old);
    if waiting {
        items.insert(0, waits(l, steam_game()));
    }
    if game["source"] != "steam" {
        items.extend(pads(l, now.native));
    }
    let mut page = json!({ "title": l.t("Shell", "Шелл"), "items": items });
    if waiting {
        // Till Steam is back, or the game closed.
        page["refresh"] = json!(1500);
    }
    page
}

/// Chosen, but Steam reads a game's start only as it comes up itself. It
/// takes the game that runs along, so that one is closed first.
fn waits(l: &Lang, playing: bool) -> Value {
    json!({
        "type": "button", "id": RESTART, "disabled": playing,
        "label": l.t("Not in effect yet: Steam must be restarted", "Ещё не действует: нужен перезапуск Steam"),
        "text": l.t("Restart Steam", "Перезапустить"),
        "hint": if playing {
            l.t("Close the game first: restarting Steam would shut it", "Сначала закрой игру: вместе со Steam закроется и она")
        } else {
            l.t("Steam comes back by itself in the tray, then start the game", "Steam сам вернётся в трей, после этого запускай игру")
        }
    })
}

/// Is a game of Steam's running? Each has Steam's reaper over it.
fn steam_game() -> bool {
    std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| {
        e.file_name().to_string_lossy().bytes().all(|c| c.is_ascii_digit()) && std::fs::read(e.path().join("cmdline")).is_ok_and(|c| is_reaper(&c))
    })
}

fn is_reaper(cmdline: &[u8]) -> bool {
    let mut args = cmdline.split(|b| *b == 0);
    args.next().is_some_and(|a| a.ends_with(b"/reaper") || a == b"reaper") && args.any(|a| a == b"SteamLaunch")
}

pub fn press(l: &Lang, id: &str, game: &Value) -> Value {
    if id != RESTART || steam_game() {
        return page(l, game);
    }
    // lenta does it: it writes the start down while Steam is away.
    json!({ "restart_steam": true })
}

fn pads(l: &Lang, native: bool) -> Vec<Value> {
    let about = if native {
        l.t(
            "The game sees a DualSense or DualShock 4 itself: adaptive triggers, fine vibration and PlayStation icons, if it has them. The shell's layouts don't work on that pad, only the PS button stays the shell's. Other pads are as before.",
            "Игра видит сам DualSense или DualShock 4: адаптивные курки, тонкая вибрация и значки PlayStation, если они в ней есть. Раскладки шелла на этом паде не действуют, шеллу остаётся только кнопка PS. Остальные пады работают как раньше.",
        )
    } else {
        l.t(
            "The game sees an Xbox pad, whichever one is in your hands. The shell's layouts, fingers and stick settings work.",
            "Игра видит пад Xbox, какой бы ни был в руках. Работают раскладки шелла, пальцы и настройки стиков.",
        )
    };
    vec![
        json!({
            "type": "choice", "id": "pad", "label": l.t("DualSense in this game", "DualSense в этой игре"),
            "value": if native { "native" } else { "shell" },
            "options": [
                { "value": "shell", "label": l.t("Through the shell", "Ведёт шелл") },
                { "value": "native", "label": l.t("The real one", "Настоящий") },
            ],
            "hint": l.t("From the game's next start", "Со следующего запуска игры")
        }),
        json!({ "type": "text", "text": about }),
    ]
}

pub fn set(l: &Lang, id: &str, v: &Value, game: &Value) -> Value {
    set_with(l, id, v, game, crate::hud::runner())
}

fn set_with(l: &Lang, id: &str, v: &Value, game: &Value, run: Option<String>) -> Value {
    if !game["added"].is_object() {
        return page(l, game);
    }
    let mut now = Choice::of(game);
    match id {
        "pad" => now.native = v.as_str() == Some("native"),
        "hud" => now.hud = v.as_bool() == Some(true),
        "old" => now.old = v.as_bool() == Some(true),
        _ => return page(l, game),
    }
    let mut a = view(l, now, game);
    a["launch"] = now.part(game, || without_sony(&hidden_now()), run);
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_games_list() {
        assert_eq!(without_sony("0x0b05/0x1b4c, 0x054C/0x0CE6,0x28de/0x11ff,0x054c/0x0df2"), "0x0b05/0x1b4c,0x28de/0x11ff");
        assert_eq!(without_sony(""), "");
    }

    #[test]
    fn steam_must_be_restarted() {
        let l = Lang(false);
        let game = |state: &str, source: &str, added: Value| json!({ "title": "T", "source": source, "launch": state, "added": added });
        let hud = json!({ "env": { HUD: "1", LAYERS: "x", NAME: "T" } });
        let first = |g: &Value| view(&l, Choice::of(g), g)["items"][0]["id"].as_str().unwrap_or_default().to_owned();
        assert_eq!(first(&game("pending", "steam", hud.clone())), RESTART);
        assert_eq!(first(&game("ready", "steam", hud.clone())), "hud");
        assert_eq!(first(&game("pending", "own", hud)), "hud");
        // Something else waits for it, not ours.
        assert_eq!(first(&game("pending", "steam", json!({}))), "hud");
        assert_eq!((&waits(&l, true)["disabled"], &waits(&l, false)["disabled"]), (&json!(true), &json!(false)));
        assert!(is_reaper(b"/home/u/.local/share/Steam/ubuntu12_32/reaper\0SteamLaunch\0AppId=1\0--\0game"));
        assert!(!is_reaper(b"grep\0reaper\0SteamLaunch") && !is_reaper(b""));
        assert!(has_layer("# Written by lenta.\nexport PAD_SHELL_FRAMES=1\n") && !has_layer("export PAD_SHELL_GAME='x'\n"));
        assert_eq!((chosen_for("steam_app_../x"), chosen_for("kitty")), (None, None));
        let line = "\t\t\"LaunchOptions\"\t\t\"/h/bin/lenta-run steam_206 --lenta-cmd %command% --lenta-end\"\n";
        assert!(goes_through(line, 206) && !goes_through(line, 20) && !goes_through("", 206));
        // Asked again while it waits, not after.
        let p = |state: &str| view(&l, Choice { native: false, hud: true, old: false }, &game(state, "steam", json!({})));
        assert_eq!((p("pending")["refresh"].as_u64(), p("ready").get("refresh")), (Some(1500), None));
    }

    #[test]
    fn a_games_tab() {
        let l = Lang(false);
        let list = || "0x1/0x2".to_owned();
        let part = |list: &str| json!({ "env": { VAR: list } });
        let own = |added: Value| json!({ "title": "T", "source": "own", "added": added });
        let value = |p: &Value| p["items"][2]["value"].as_str().map(str::to_owned);
        // An older lenta: nothing to choose.
        assert_eq!(value(&page_with(&l, &json!({}), list, None)), None);
        let p = page_with(&l, &own(json!({})), list, None);
        assert_eq!((value(&p).as_deref(), p.get("launch")), (Some("shell"), None));
        // As it is now: said once, not over and over.
        let p = page_with(&l, &own(part("0x1/0x2")), list, None);
        assert_eq!((value(&p).as_deref(), p.get("launch")), (Some("native"), None));
        let p = page_with(&l, &own(part("0x1/0x3")), list, None);
        assert_eq!(p["launch"], part("0x1/0x2"));
        // Back to the shell: our part goes.
        let s = set_with(&l, "pad", &json!("shell"), &own(part("0x1/0x2")), None);
        assert!(s["launch"].is_null() && s.get("launch").is_some());
        // The HUD beside it: neither takes the other away.
        let s = set_with(&l, "hud", &json!(true), &own(json!({})), None);
        let hud = s["launch"].clone();
        assert_eq!((hud["env"][HUD].as_str(), hud["env"][NAME].as_str(), hud["env"].get(VAR)), (Some("1"), Some("T"), None));
        let both = Choice { native: true, hud: true, old: false }.part(&own(json!({})), list, None);
        let p = page_with(&l, &own(both.clone()), list, None);
        assert_eq!((value(&p).as_deref(), &p["items"][0]["value"], p.get("launch")), (Some("native"), &json!(true), None));
        assert_eq!(set_with(&l, "pad", &json!("shell"), &own(both), None)["launch"], hud);
        // One ticked before games were started through ours: brought up to date, once.
        let run = || Some("/f/run".to_owned());
        let p = page_with(&l, &own(hud.clone()), list, run());
        assert_eq!((&p["launch"]["env"], &p["launch"]["wrap"]), (&hud["env"], &json!(["/f/run"])));
        assert_eq!(page_with(&l, &own(p["launch"].clone()), list, run()).get("launch"), None);
        // Not without the HUD.
        assert_eq!(set_with(&l, "hud", &json!(false), &own(p["launch"].clone()), run())["launch"], Value::Null);
        // A game of Steam's: only the HUD.
        let p = page_with(&l, &json!({ "title": "T", "source": "steam", "added": {} }), list, None);
        assert_eq!(p["items"].as_array().map(Vec::len), Some(2));
        // DirectX 8: by itself, and beside the rest.
        let s = set_with(&l, "old", &json!(true), &own(json!({})), run());
        assert_eq!(s["launch"], json!({ "env": { OLD: "1" } }));
        let s = set_with(&l, "hud", &json!(true), &own(s["launch"].clone()), run());
        assert_eq!((s["launch"]["env"][OLD].as_str(), s["launch"]["env"][HUD].as_str()), (Some("1"), Some("1")));
        assert!(set_with(&l, "old", &json!(false), &own(json!({ "env": { OLD: "1" } })), run())["launch"].is_null());
    }
}
