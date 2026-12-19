//! The tab on a game's page in lenta: who has the pad there. Either the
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

/// For module.json. Steam's games have Steam Input for that.
pub fn hook() -> Value {
    json!({ "label": { "en": "Gamepad", "ru": "Геймпад" }, "sources": ["own"] })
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

fn part(list: &str) -> Value {
    json!({ "env": { VAR: list } })
}

pub fn page(l: &Lang, game: &Value) -> Value {
    page_with(l, game, || without_sony(&hidden_now()))
}

fn page_with(l: &Lang, game: &Value, list: impl Fn() -> String) -> Value {
    // An older lenta would take the choice and do nothing with it.
    if !game["added"].is_object() {
        return json!({ "title": l.t("Gamepad", "Геймпад"), "items": [{ "type": "text", "text": l.t(
            "This needs a newer lenta.", "Для этого нужна более новая Lenta.") }] });
    }
    let was = game["added"]["env"][VAR].as_str();
    let mut a = view(l, was.is_some());
    // The shell hides other pads since then: the list is brought up to date.
    if let Some(was) = was {
        let now = list();
        if was != now {
            a["launch"] = part(&now);
        }
    }
    a
}

fn view(l: &Lang, native: bool) -> Value {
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
    json!({ "title": l.t("Gamepad", "Геймпад"), "items": [
        {
            "type": "choice", "id": "pad", "label": l.t("DualSense in this game", "DualSense в этой игре"),
            "value": if native { "native" } else { "shell" },
            "options": [
                { "value": "shell", "label": l.t("Through the shell", "Ведёт шелл") },
                { "value": "native", "label": l.t("The real one", "Настоящий") },
            ],
            "hint": l.t("From the game's next start", "Со следующего запуска игры")
        },
        { "type": "text", "text": about },
    ]})
}

pub fn set(l: &Lang, id: &str, v: &Value, game: &Value) -> Value {
    if id != "pad" || !game["added"].is_object() {
        return page(l, game);
    }
    let native = v.as_str() == Some("native");
    let mut a = view(l, native);
    a["launch"] = if native { part(&without_sony(&hidden_now())) } else { Value::Null };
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
    fn a_games_tab() {
        let l = Lang(false);
        let list = || "0x1/0x2".to_owned();
        let value = |p: &Value| p["items"][0]["value"].as_str().map(str::to_owned);
        // An older lenta: nothing to choose.
        assert_eq!(value(&page_with(&l, &json!({}), list)), None);
        let p = page_with(&l, &json!({ "added": {} }), list);
        assert_eq!((value(&p).as_deref(), p.get("launch")), (Some("shell"), None));
        // As it is now: said once, not over and over.
        let p = page_with(&l, &json!({ "added": part("0x1/0x2") }), list);
        assert_eq!((value(&p).as_deref(), p.get("launch")), (Some("native"), None));
        let p = page_with(&l, &json!({ "added": part("0x1/0x3") }), list);
        assert_eq!(p["launch"], part("0x1/0x2"));
        // Back to the shell: our part goes.
        let s = set(&l, "pad", &json!("shell"), &json!({ "added": part("0x1/0x2") }));
        assert!(s["launch"].is_null() && s.get("launch").is_some());
    }
}
