//! Pairs of stick modes one walks through with a button (Xbox + L3).

use crate::config::{self, Config, Preset};
use crate::finger::Mode;
use crate::lenta::Lang;
use serde_json::{Value, json};

pub const PAGE: &str = "stick_presets";
const ONE: &str = "stick_preset:";

const READY: [(&str, &str, &str); 3] =
    [("Палец и прокрутка", "scroll", "finger"), ("Мышь и прокрутка", "scroll", "mouse"), ("Два пальца", "finger", "finger")];

pub fn all(cfg: &Config) -> Vec<Preset> {
    let ready = || READY.iter().map(|(n, l, r)| Preset { name: n.to_string(), left: l.to_string(), right: r.to_string() }).collect();
    cfg.stick_presets.clone().unwrap_or_else(ready)
}

/// What the button comes to. The modes off: the preset they are at comes
/// back; on: the one after it. `desk`: those of the PC layout.
pub fn next(cfg: &Config, desk: bool, on: bool) -> Option<Preset> {
    let all = all(cfg);
    let (right, left) = if desk { (cfg.desk_right.clone(), cfg.desk_left.clone()) } else { cfg.stick_modes() };
    let at = all.iter().position(|p| p.left == left && p.right == right);
    let i = match at {
        Some(i) if on => (i + 1) % all.len(),
        Some(i) => i,
        None => 0,
    };
    all.get(i).cloned()
}

impl Preset {
    fn modes(&self) -> String {
        format!("левый — {}, правый — {}", Mode::parse(&self.left).words(), Mode::parse(&self.right).words())
    }

    pub fn title(&self) -> String {
        let n = self.name.trim();
        if n.is_empty() { self.modes() } else { n.to_owned() }
    }
}

fn save(all: &[Preset]) -> anyhow::Result<()> {
    let list: toml_edit::Array = all
        .iter()
        .map(|p| {
            let mut t = toml_edit::InlineTable::new();
            t.insert("name", p.name.as_str().into());
            t.insert("left", p.left.as_str().into());
            t.insert("right", p.right.as_str().into());
            toml_edit::Value::InlineTable(t)
        })
        .collect();
    config::set("stick_presets", toml_edit::value(list))
}

pub fn ours(page: &str) -> bool {
    page == PAGE || page.starts_with(ONE)
}

fn index(page: &str) -> Option<usize> {
    page.strip_prefix(ONE)?.parse().ok()
}

pub fn page(l: &Lang, page: &str) -> Value {
    let cfg = Config::load();
    let all = all(&cfg);
    if let Some(i) = index(page) {
        let Some(p) = all.get(i) else { return json!({ "title": l.t("Preset", "Пресет"), "items": [{ "type": "text", "text": l.t("Deleted.", "Удалён.") }] }) };
        let modes = |bumper: &str| {
            json!([
                { "value": "none", "label": l.t("Nothing: left to games", "Ничего: остаётся играм") },
                { "value": "finger", "label": format!("{} ({bumper} {})", l.t("Finger", "Палец"), l.t("touches", "касается")) },
                { "value": "mouse", "label": format!("{} ({bumper} {})", l.t("Mouse", "Мышь"), l.t("clicks", "кликает")) },
                { "value": "scroll", "label": l.t("Scroll", "Прокрутка") },
            ])
        };
        let items = json!([
            { "type": "input", "id": "name", "label": l.t("Name", "Название"), "value": p.name },
            { "type": "choice", "id": "left", "label": l.t("Left stick", "Левый стик"), "value": p.left, "options": modes("LB") },
            { "type": "choice", "id": "right", "label": l.t("Right stick", "Правый стик"), "value": p.right, "options": modes("RB") },
            { "type": "button", "id": "delete", "label": l.t("Delete the preset", "Удалить пресет"), "text": l.t("Delete", "Удалить"), "danger": true, "disabled": all.len() < 2 },
        ]);
        return json!({ "title": p.title(), "items": items });
    }
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "The button (Xbox + L3 unless changed in \"Hotkeys\") turns the sticks' modes on, then walks through these. In the PC layout it changes that layout's sticks.",
        "Кнопка (Xbox + L3, если не изменить в «Горячих клавишах») включает режимы стиков, а дальше перебирает эти пресеты. В режиме ПК меняет стики режима ПК.") })];
    items.extend(all.iter().enumerate().map(|(i, p)| json!({ "type": "link", "page": format!("{ONE}{i}"), "label": p.title(), "value": if p.name.trim().is_empty() { String::new() } else { p.modes() } })));
    items.push(json!({ "type": "button", "id": "add", "label": l.t("One more preset", "Ещё один пресет"), "text": l.t("Add", "Добавить") }));
    json!({ "title": l.t("Stick presets", "Пресеты стиков"), "items": items })
}

pub fn set(l: &Lang, on: &str, id: &str, v: &Value) -> Value {
    let mut all = all(&Config::load());
    let Some(p) = index(on).and_then(|i| all.get_mut(i)) else { return json!({}) };
    let v = v.as_str().unwrap_or_default().trim().to_owned();
    match id {
        "name" => p.name = v,
        "left" => p.left = v,
        "right" => p.right = v,
        _ => return json!({}),
    }
    match save(&all) {
        Ok(()) => page(l, on),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

pub fn press(page: &str, id: &str) -> Value {
    let mut all = all(&Config::load());
    let then = match (id, index(page)) {
        ("add", _) => {
            all.push(Preset { name: String::new(), left: "none".into(), right: "finger".into() });
            json!({ "open": format!("{ONE}{}", all.len() - 1) })
        }
        ("delete", Some(i)) if i < all.len() && all.len() > 1 => {
            all.remove(i);
            json!({ "back": true })
        }
        _ => return json!({}),
    };
    match save(&all) {
        Ok(()) => then,
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_round() {
        let mut cfg = Config { stick_left: Some("scroll".into()), stick_right: Some("finger".into()), ..Config::default() };
        let name = |p: Option<Preset>| p.map(|p| p.name).unwrap_or_default();
        assert_eq!(name(next(&cfg, false, false)), "Палец и прокрутка");
        assert_eq!(name(next(&cfg, false, true)), "Мышь и прокрутка");
        (cfg.stick_left, cfg.stick_right) = (Some("finger".into()), Some("finger".into()));
        assert_eq!(name(next(&cfg, false, true)), "Палец и прокрутка");
        // Set by hand, like none of them: the first. The PC layout's are its own.
        cfg.stick_left = Some("none".into());
        assert_eq!(name(next(&cfg, false, true)), "Палец и прокрутка");
        assert_eq!(name(next(&cfg, true, true)), "Два пальца");
        cfg.stick_presets = Some(Vec::new());
        assert_eq!(next(&cfg, false, true), None);
    }
}
