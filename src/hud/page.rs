//! The HUD's settings: page "hud", and "hud:<item>" for each thing in it.
//! "hud@<program>" is that of a game with its own, "hud@*" that of all the
//! others; without one it is the running game's, if it has its own.

use super::Here;
use super::look::{ITEMS, Look, MOST};
use crate::config::{self, Config};
use crate::lenta::Lang;
use serde_json::{Value, json};

pub fn ours(page: &str) -> bool {
    page == "hud" || page.starts_with("hud:") || page.starts_with("hud@")
}

/// Whose settings a page is about.
struct Whose {
    /// A game with its own: its program.
    game: Option<String>,
    item: Option<&'static str>,
}

fn whose(page: &str, cfg: &Config, here: impl Fn() -> Option<Here>) -> Whose {
    let rest = page.strip_prefix("hud").unwrap_or_default();
    // A program's name may have a colon in it.
    let (of, item) = match rest.rsplit_once(':').and_then(|(a, i)| Some((a, ITEMS.iter().find(|x| x.0 == i)?.0))) {
        Some((a, i)) => (a, Some(i)),
        None => (rest, None),
    };
    let game = match of.strip_prefix('@') {
        Some(g) => Some(g.to_owned()),
        None => here().map(|h| h.exe),
    };
    Whose { game: game.filter(|g| cfg.hud_games.contains_key(g)), item }
}

impl Whose {
    fn page(&self) -> String {
        format!("hud@{}", self.game.as_deref().unwrap_or("*"))
    }

    fn cfg(&self, cfg: &Config) -> Config {
        self.game.as_ref().map_or_else(|| cfg.clone(), |g| cfg.hud_of(g))
    }

    fn save(&self, values: impl IntoIterator<Item = (String, toml_edit::Item)>) -> anyhow::Result<()> {
        match &self.game {
            // Its name too, if it is better known now.
            Some(g) => {
                let name = super::recent().filter(|h| h.exe == *g).map(|h| ("title".to_owned(), toml_edit::value(h.title)));
                config::set_hud_of(g, values.into_iter().chain(name))
            }
            None => config::set_all(values),
        }
    }
}

fn title_of(cfg: &Config, exe: &str, here: Option<&Here>) -> String {
    if let Some(h) = here.filter(|h| h.exe == exe) {
        return h.title.clone();
    }
    let title = cfg.hud_games.get(exe).and_then(|t| t.get("title")?.as_str()).filter(|t| !t.is_empty());
    title.unwrap_or(exe.trim_end_matches(".exe")).to_owned()
}

/// Ready layouts: id, words, a word under them; background, columns, what
/// is there with its column and width.
type Ready = (&'static str, (&'static str, &'static str), (&'static str, &'static str), &'static str, usize, &'static [(&'static str, usize, usize)]);
const READY: [Ready; 5] = [
    ("islands", ("Islands", "Островки"), ("in one row", "в строку"), "islands", 0, &[("fps", 0, 1), ("graph", 0, 1), ("ms", 0, 1), ("low", 0, 1), ("gpu", 0, 1), ("cpu", 0, 1)]),
    ("line", ("Line", "Строка"), ("all together", "плашка"), "card", 0, &[("fps", 0, 1), ("graph", 0, 1), ("low", 0, 1), ("gpu", 0, 1), ("cpu", 0, 1), ("ram", 0, 1)]),
    ("card", ("Card", "Карточка"), ("two columns", "две колонки"), "card", 2, &[("fps", 0, 1), ("low", 0, 1), ("graph", 0, 2), ("gpu", 0, 2), ("cpu", 0, 2), ("vram", 0, 1), ("ram", 0, 1)]),
    ("all", ("In detail", "Подробно"), ("clocks, cores", "частоты и ядра"), "card", 2, &[
        ("fps", 0, 1), ("real", 0, 1), ("low", 0, 1), ("rare", 0, 1), ("graph", 0, 2), ("gpu", 0, 2), ("gpu_clock", 0, 2), ("vram", 0, 1), ("held", 0, 1),
        ("cpu", 0, 2), ("cpu_clock", 0, 2), ("cores", 0, 2), ("ram", 0, 1), ("game", 0, 1), ("engine", 0, 1), ("res", 0, 1),
    ]),
    ("fps", ("FPS only", "Только FPS"), ("the least", "минимум"), "islands", 0, &[("fps", 0, 1)]),
];

fn like(cfg: &Config, r: &Ready) -> bool {
    let of = |look: &str, columns, items: Vec<String>, place| Look::of(&Config { hud_look: look.into(), hud_columns: columns, hud_items: items, hud_place: place, ..Default::default() });
    let (now, it) = (of(&cfg.hud_look, cfg.hud_columns, cfg.hud_items.clone(), cfg.hud_place.clone()), ready(r));
    now == of(r.3, r.4, it.0, it.1)
}

type Placed = (Vec<String>, std::collections::HashMap<String, [usize; 2]>);

fn ready(r: &Ready) -> Placed {
    (r.5.iter().map(|i| i.0.to_owned()).collect(), r.5.iter().filter(|i| (i.1, i.2) != (0, 1)).map(|i| (i.0.to_owned(), [i.1, i.2])).collect())
}

fn list(items: &[String]) -> toml_edit::Item {
    toml_edit::value(items.iter().map(String::as_str).collect::<toml_edit::Array>())
}

fn table(place: &std::collections::HashMap<String, [usize; 2]>) -> toml_edit::Item {
    let mut all: Vec<_> = place.iter().collect();
    all.sort();
    let pair = |v: &[usize; 2]| toml_edit::Value::from(v.iter().map(|n| *n as i64).collect::<toml_edit::Array>());
    toml_edit::value(all.into_iter().map(|(k, v)| (k.as_str(), pair(v))).collect::<toml_edit::InlineTable>())
}

pub fn page(l: &Lang, page: &str) -> Value {
    let cfg = Config::load();
    let w = whose(page, &cfg, super::recent);
    match w.item {
        Some(id) => item_page(l, &w.cfg(&cfg), id),
        None => main_page(l, &cfg, &w),
    }
}

/// Whose settings these are, and the way to those of others.
fn games(l: &Lang, all: &Config, w: &Whose, here: Option<&Here>) -> Vec<Value> {
    let mut items = Vec::new();
    match &w.game {
        Some(g) => {
            items.push(json!({ "type": "toggle", "id": "own", "label": format!("{} {}", l.t("Own settings for", "Свои настройки для"), title_of(all, g, here)), "value": true,
                               "hint": l.t("Off: as for all games", "Выключить — будет как у всех игр") }));
            if let Some(h) = here.filter(|h| h.exe != *g) {
                items.push(json!({ "type": "link", "page": "hud", "label": h.title, "value": l.t("running now", "запущена сейчас") }));
            }
            items.push(json!({ "type": "link", "page": "hud@*", "label": l.t("For all the other games", "Для всех остальных игр") }));
        }
        None => {
            if let Some(h) = here.filter(|h| !all.hud_games.contains_key(&h.exe)) {
                items.push(json!({ "type": "toggle", "id": "own", "label": format!("{} {}", l.t("Own settings for", "Свои настройки для"), h.title), "value": false,
                                   "hint": l.t("What is below is for all games", "То, что ниже, — для всех игр") }));
            }
            for g in all.hud_games.keys() {
                items.push(json!({ "type": "link", "page": format!("hud@{g}"), "label": title_of(all, g, here), "value": l.t("its own", "свои настройки") }));
            }
        }
    }
    if !items.is_empty() {
        items.insert(0, json!({ "type": "header", "text": l.t("Games", "Игры") }));
    }
    items
}

fn main_page(l: &Lang, all: &Config, w: &Whose) -> Value {
    let cfg = w.cfg(all);
    let look = Look::of(&cfg);
    let off = !cfg.hud;
    let mut items = vec![
        json!({ "type": "toggle", "id": "hud", "label": l.t("Numbers over games", "Показатели поверх игр"), "value": cfg.hud,
                "hint": crate::hotkeys::hint(l, l.t("Changes show at once: over the game, or as an example. Also Super + G, and a tile in the control panel while a game runs", "Изменения видны сразу: поверх игры или на примере. Ещё есть Super + G и плитка в панели управления, пока идёт игра"), "Super + G", "hud") }),
        json!({ "type": "text", "text": l.t("For games on Vulkan (DXVK and Proton too). Turned on for a game on its page in Lenta: the \"Shell\" tab.", "Для игр на Vulkan, в том числе через DXVK и Proton. Для каждой игры включается на её странице в Lenta, вкладка «Шелл».") }),
    ];
    let here = super::recent();
    items.extend(games(l, all, w, here.as_ref()));
    items.extend([
        json!({ "type": "header", "text": l.t("Ready layouts", "Готовые компоновки") }),
        json!({ "type": "choice", "look": "tiles", "id": "ready", "disabled": off,
                "value": READY.iter().find(|r| like(&cfg, r)).map_or("", |r| r.0),
                "options": READY.iter().map(|r| json!({ "value": r.0, "label": l.t(r.1.0, r.1.1), "note": l.t(r.2.0, r.2.1) })).collect::<Vec<_>>() }),
        json!({ "type": "header", "text": l.t("Look", "Внешний вид") }),
        json!({ "type": "choice", "id": "hud_look", "label": l.t("Background", "Фон"), "value": cfg.hud_look, "disabled": off, "options": [
            { "value": "islands", "label": l.t("An island each", "Островок у каждого") },
            { "value": "card", "label": l.t("One for all", "Один на всех") },
            { "value": "bare", "label": l.t("None", "Без фона") },
        ] }),
        json!({ "type": "choice", "id": "hud_corner", "label": l.t("Place", "Место"), "value": cfg.hud_corner, "disabled": off, "options": super::look::CORNERS.iter().map(|c| {
            json!({ "value": c, "label": match *c {
                "top_left" => l.t("Top left", "Слева вверху"),
                "top" => l.t("Top", "Вверху"),
                "top_right" => l.t("Top right", "Справа вверху"),
                "bottom_left" => l.t("Bottom left", "Слева внизу"),
                "bottom" => l.t("Bottom", "Внизу"),
                _ => l.t("Bottom right", "Справа внизу"),
            } })
        }).collect::<Vec<_>>() }),
        json!({ "type": "slider", "id": "hud_size", "label": l.t("Size", "Размер"), "value": (look.size * 100.0).round(), "min": 50, "max": 250, "step": 10, "unit": "%", "disabled": off }),
        json!({ "type": "slider", "id": "hud_glass", "label": l.t("Background covers", "Плотность фона"), "value": (look.glass() * 100.0).round(), "min": 0, "max": 100, "step": 5, "unit": "%", "disabled": off || cfg.hud_look == "bare" }),
        json!({ "type": "slider", "id": "hud_round", "label": l.t("Round corners", "Скругление"), "value": (look.round() * 100.0).round(), "min": 0, "max": 100, "step": 10, "unit": "%", "disabled": off || cfg.hud_look == "bare" }),
        json!({ "type": "choice", "id": "hud_color", "label": l.t("Accent", "Акцент"), "value": cfg.hud_color, "disabled": off,
                "options": std::iter::once(json!({ "value": "", "label": l.t("The shell's", "Как у шелла") }))
                    .chain(crate::theme::ACCENTS.iter().filter(|a| a.0 != "wallpaper").map(|a| json!({ "value": a.0, "label": l.t(a.1, a.2) }))).collect::<Vec<_>>() }),
        json!({ "type": "button", "id": "as_shell", "label": l.t("Background, corners and accent", "Фон, углы и акцент"), "text": l.t("As the shell's", "Как у шелла"),
                "disabled": off || (cfg.hud_glass.is_none() && cfg.hud_round.is_none() && cfg.hud_color.is_empty()) }),
        json!({ "type": "header", "text": l.t("Layout", "Компоновка") }),
        json!({ "type": "choice", "id": "hud_columns", "label": l.t("Columns", "Колонки"), "value": look.columns, "disabled": off,
                "options": (0..=MOST).map(|n| json!({ "value": n, "label": if n == 0 { l.t("All in one row", "Всё в одну строку").to_owned() } else { n.to_string() } })).collect::<Vec<_>>() }),
        json!({ "type": "header", "text": l.t("Shown, in this order", "Показывать, в этом порядке") }),
    ]);
    let name = |id: &str| ITEMS.iter().find(|i| i.0 == id).map_or("", |i| l.t(i.1, i.2));
    for (n, s) in look.spots.iter().enumerate() {
        items.push(json!({ "type": "link", "page": format!("{}:{}", w.page(), s.id), "label": format!("{}. {}", n + 1, name(s.id)), "value": place_words(l, look.columns, s.col, s.span), "disabled": off }));
    }
    let hidden: Vec<Value> = ITEMS
        .iter()
        .filter(|i| !look.spots.iter().any(|s| s.id == i.0))
        .map(|i| json!({ "type": "toggle", "id": format!("show:{}", i.0), "label": l.t(i.1, i.2), "value": false, "disabled": off }))
        .collect();
    if !hidden.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("Not shown", "Не показываются") }));
        items.extend(hidden);
    }
    let title = l.t("Over games", "Поверх игр");
    json!({ "title": w.game.as_ref().map_or(title.to_owned(), |g| format!("{title}: {}", title_of(all, g, here.as_ref()))), "items": items })
}

fn place_words(l: &Lang, columns: usize, col: usize, span: usize) -> String {
    if columns < 2 {
        return String::new();
    }
    if span >= columns {
        return l.t("across", "вся ширина").to_owned();
    }
    let col = match col {
        0 => String::new(),
        c if span > 1 => format!("{} {c}–{}", l.t("columns", "колонки"), c + span - 1),
        c => format!("{} {c}", l.t("column", "колонка")),
    };
    if col.is_empty() && span > 1 { format!("{} {span}", l.t("columns wide:", "ширина:")) } else { col }
}

fn item_page(l: &Lang, cfg: &Config, id: &str) -> Value {
    let look = Look::of(cfg);
    let what = ITEMS.iter().find(|i| i.0 == id).unwrap_or(&ITEMS[0]);
    let at = look.spots.iter().position(|s| s.id == id);
    let mut items = vec![json!({ "type": "toggle", "id": format!("show:{id}"), "label": l.t("Show", "Показывать"), "value": at.is_some() })];
    if let Some(n) = at {
        let (s, all, columns) = (look.spots[n], look.spots.len(), look.columns);
        items.push(json!({ "type": "header", "text": format!("{}: {} {} {all}", l.t("Order", "Порядок"), n + 1, l.t("of", "из")) }));
        items.push(json!({ "type": "button", "id": "earlier", "label": l.t("Nearer the beginning", "Ближе к началу"), "text": l.t("Earlier", "Раньше"), "disabled": n == 0 }));
        items.push(json!({ "type": "button", "id": "later", "label": l.t("Nearer the end", "Ближе к концу"), "text": l.t("Later", "Позже"), "disabled": n + 1 == all }));
        items.push(json!({ "type": "header", "text": l.t("Columns", "Колонки") }));
        if columns < 2 {
            items.push(json!({ "type": "text", "text": l.t("With two columns or more, its column and width are chosen here.", "Когда колонок две или больше, здесь выбираются колонка и ширина.") }));
        } else {
            items.push(json!({ "type": "choice", "id": "span", "label": l.t("How many it takes", "Сколько колонок занимает"), "value": s.span,
                "options": (1..=columns).map(|n| json!({ "value": n, "label": if n == columns { format!("{n} ({})", l.t("across", "во всю ширину")) } else { n.to_string() } })).collect::<Vec<_>>() }));
            items.push(json!({ "type": "choice", "id": "col", "label": l.t("Beginning with", "Начиная с колонки"), "value": s.col, "disabled": s.span == columns,
                "options": (0..=columns + 1 - s.span).map(|n| json!({ "value": n, "label": if n == 0 { l.t("Where there is room", "Где есть место").to_owned() } else { n.to_string() } })).collect::<Vec<_>>() }));
        }
    }
    json!({ "title": l.t(what.1, what.2), "items": items })
}

fn answer(l: &Lang, page: &str, r: anyhow::Result<()>) -> Value {
    match r {
        Ok(()) => self::page(l, page),
        Err(e) => json!({ "error": format!("{}: {e:#}", l.t("Not saved", "Не сохранено")) }),
    }
}

/// Numbers and those in words alike.
fn number(v: &Value) -> usize {
    v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0.0).max(0.0) as usize
}

pub fn set(l: &Lang, page: &str, id: &str, v: &Value) -> Value {
    let part = |v: &Value| ((v.as_f64().unwrap_or(100.0)).round() / 100.0).clamp(0.0, 2.5);
    let all = Config::load();
    let w = whose(page, &all, super::recent);
    let cfg = w.cfg(&all);
    let item = w.item.unwrap_or_default();
    let save = |v: toml_edit::Item| w.save([(id.to_owned(), v)]);
    let r = match id {
        "own" => match (&w.game, v.as_bool()) {
            (Some(g), Some(false)) => config::own_hud(g, "", false),
            (None, Some(true)) => super::recent().map_or(Ok(()), |h| config::own_hud(&h.exe, &h.title, true)),
            _ => Ok(()),
        },
        "hud" => save(toml_edit::value(v.as_bool().unwrap_or(false))),
        "hud_look" | "hud_corner" | "hud_color" => save(toml_edit::value(v.as_str().unwrap_or_default())),
        "hud_size" | "hud_glass" | "hud_round" => save(toml_edit::value(part(v))),
        "hud_columns" => save(toml_edit::value(number(v).min(MOST) as i64)),
        "ready" => match READY.iter().find(|r| Some(r.0) == v.as_str()) {
            Some(r) => {
                let (items, place) = ready(r);
                w.save([
                    ("hud_look".to_owned(), toml_edit::value(r.3)),
                    ("hud_columns".to_owned(), toml_edit::value(r.4 as i64)),
                    ("hud_items".to_owned(), list(&items)),
                    ("hud_place".to_owned(), table(&place)),
                ])
            }
            None => Ok(()),
        },
        "col" | "span" => {
            let mut place = cfg.hud_place.clone();
            let p = place.entry(item.to_owned()).or_insert([0, 1]);
            p[(id == "span") as usize] = number(v).min(MOST);
            w.save([("hud_place".to_owned(), table(&place))])
        }
        id => match id.strip_prefix("show:").filter(|i| ITEMS.iter().any(|x| x.0 == *i)) {
            Some(i) => {
                let mut items = cfg.hud_items.clone();
                items.retain(|x| x != i);
                if v.as_bool() == Some(true) {
                    items.push(i.to_owned());
                }
                w.save([("hud_items".to_owned(), list(&items))])
            }
            None => Ok(()),
        },
    };
    answer(l, page, r)
}

pub fn press(l: &Lang, page: &str, id: &str) -> Value {
    let all = Config::load();
    let w = whose(page, &all, super::recent);
    let r = match (id, w.item) {
        ("as_shell", _) => w.save(["hud_glass", "hud_round", "hud_color"].map(|k| (k.to_owned(), toml_edit::Item::None))),
        ("earlier" | "later", Some(item)) => {
            // Those there are: of unknown ones nothing is kept.
            let ids: Vec<String> = Look::of(&w.cfg(&all)).spots.iter().map(|s| s.id.to_owned()).collect();
            w.save([("hud_items".to_owned(), list(&moved(ids, item, id == "later")))])
        }
        _ => Ok(()),
    };
    answer(l, page, r)
}

/// One place on, or back.
fn moved(mut items: Vec<String>, id: &str, later: bool) -> Vec<String> {
    if let Some(n) = items.iter().position(|i| i == id) {
        let to = if later { n + 1 } else { n.wrapping_sub(1) };
        if to < items.len() {
            items.swap(n, to);
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_page() {
        let mut cfg = Config::default();
        cfg.hud_games.insert("a:b.exe".into(), Default::default());
        let here = |e: &'static str| move || Some(Here { exe: e.into(), title: "T".into() });
        let of = |page: &str, e| {
            let w = whose(page, &cfg, here(e));
            (w.game.clone(), w.item, w.page())
        };
        let own = Some("a:b.exe".to_owned());
        assert_eq!(of("hud", "a:b.exe"), (own.clone(), None, "hud@a:b.exe".into()));
        assert_eq!(of("hud", "other"), (None, None, "hud@*".into()));
        assert_eq!(of("hud:fps", "a:b.exe"), (own.clone(), Some("fps"), "hud@a:b.exe".into()));
        assert_eq!(of("hud@a:b.exe:fps", "other"), (own.clone(), Some("fps"), "hud@a:b.exe".into()));
        assert_eq!(of("hud@a:b.exe", "other"), (own, None, "hud@a:b.exe".into()));
        // All the others', though this one runs; and one no longer there.
        assert_eq!(of("hud@*:cores", "a:b.exe"), (None, Some("cores"), "hud@*".into()));
        assert_eq!(of("hud@gone", "a:b.exe"), (None, None, "hud@*".into()));
    }

    #[test]
    fn order() {
        let of = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(moved(of("a b c"), "b", false), of("b a c"));
        assert_eq!(moved(of("a b c"), "b", true), of("a c b"));
        assert_eq!(moved(of("a b c"), "a", false), of("a b c"));
        assert_eq!(moved(of("a b c"), "c", true), of("a b c"));
        assert_eq!(moved(of("a b c"), "x", true), of("a b c"));
    }

    #[test]
    fn ready_ones_are_known_again() {
        // As it is with nothing set.
        assert!(like(&Config::default(), &READY[0]));
        for r in &READY {
            let (items, place) = ready(r);
            assert!(items.iter().all(|i| ITEMS.iter().any(|x| x.0 == i)), "{}", r.0);
            // As written to the file and read again.
            let mut doc = toml_edit::DocumentMut::new();
            doc["hud_look"] = toml_edit::value(r.3);
            doc["hud_columns"] = toml_edit::value(r.4 as i64);
            doc["hud_items"] = list(&items);
            doc["hud_place"] = table(&place);
            let cfg: Config = toml::from_str(&doc.to_string()).unwrap();
            assert_eq!(READY.iter().filter(|x| like(&cfg, x)).map(|x| x.0).collect::<Vec<_>>(), [r.0]);
        }
    }
}
