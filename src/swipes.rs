//! Gestures on the touchpad: what three and four fingers do. Hyprland tells
//! them apart (hypr/shell/swipes.lua); here is what is chosen for each.

use crate::config::{self, Config};
use crate::hotkeys::name;
use crate::hypr::{lua_str, request_blocking};
use crate::lenta::Lang;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const PAGE: &str = "swipes";

/// A gesture: id, fingers, its names, what it does from the start.
type Slot = (&'static str, u8, &'static str, &'static str, &'static str);
#[rustfmt::skip]
const SLOTS: [Slot; 8] = [
    ("4h", 4, "Left and right", "Влево и вправо", "desks"),
    ("4up", 4, "Up", "Вверх", "switcher"),
    ("4down", 4, "Down", "Вниз", "show_desktop"),
    ("4in", 4, "Pinch", "Щипок", "start"),
    ("4out", 4, "Spread", "Развести пальцы", "none"),
    ("3h", 3, "Left and right", "Влево и вправо", "side"),
    ("3up", 3, "Up", "Вверх", "maximize"),
    ("3down", 3, "Down", "Вниз", "panel"),
];

/// Of the ones both ways: id, names; the actions leftwards and rightwards;
/// by steps while the fingers go.
type Pair = (&'static str, &'static str, &'static str, &'static str, &'static str, bool);
#[rustfmt::skip]
const PAIRS: [Pair; 8] = [
    ("desks", "Between workspaces, along with the fingers", "Рабочие столы, вслед за пальцами", "", "", false),
    ("side", "The control panel from its side, along with the fingers", "Боковая панель со своего края, вслед за пальцами", "", "", false),
    ("focus", "To the window at that side", "К окну с этой стороны", "focus_left", "focus_right", false),
    ("move", "The window a place that way", "Переставить окно", "move_left", "move_right", false),
    ("send", "The window to the workspace beside", "Окно на соседний стол", "move_prev", "move_next", false),
    ("monitor", "To the other screen", "На другой экран", "other_monitor", "other_monitor", false),
    ("track", "The track before or the next", "Предыдущий или следующий трек", "track_prev", "track_next", false),
    ("volume", "Volume, along with the fingers", "Громкость, вслед за пальцами", "volume_down", "volume_up", true),
];

/// To choose from for the rest.
const ONES: [&str; 20] = [
    "switcher", "show_desktop", "start", "home", "panel", "notes", "player", "help", "maximize", "fullscreen", "float", "close", "last_window", "previous", "hidden", "hide",
    "keyboard", "screenshot", "play", "lock",
];

/// Where the desktop is ours they are there from the start.
pub fn on(cfg: &Config) -> bool {
    cfg.touchpad_swipes.unwrap_or_else(crate::parts::desktop)
}

fn set_to<'a>(cfg: &'a Config, s: &Slot) -> &'a str {
    cfg.touchpad_does.get(s.0).map_or(s.4, String::as_str)
}

/// Is there one to speak of?
pub fn touchpad() -> bool {
    let all: Value = request_blocking("j/devices").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    all["mice"].as_array().into_iter().flatten().any(|m| m["name"].as_str().is_some_and(|n| n.contains("touchpad") || n.contains("trackpad")))
}

fn lua(cfg: &Config, me: &str) -> String {
    let mut o = format!("if padshell and padshell.gestures then padshell.gestures({}, {{\n", lua_str(&format!("{me} do ")));
    if on(cfg) {
        for s in &SLOTS {
            let does = set_to(cfg, s);
            let act = |a: &str| crate::hotkeys::action(a).map(|_| lua_str(a));
            let (fingers, way) = (s.1, &s.0[1..]);
            let line = match way {
                "h" => PAIRS.iter().find(|p| p.0 == does).map(|p| match p.0 {
                    "desks" => "direction = \"horizontal\", live = true".to_owned(),
                    "side" => "direction = \"horizontal\", side = true".to_owned(),
                    _ => format!("direction = \"horizontal\", back = {}, on = {}, steps = {}", lua_str(p.3), lua_str(p.4), p.5),
                }),
                "up" => act(does).map(|a| format!("direction = \"up\", back = {a}")),
                "down" => act(does).map(|a| format!("direction = \"down\", on = {a}")),
                // Both ways in one: Hyprland's own names for them are the
                // other way about (0.57).
                "in" => {
                    let out = SLOTS.iter().find(|o| o.1 == fingers && o.0.ends_with("out")).and_then(|o| act(set_to(cfg, o)));
                    let (a, b) = (act(does), out);
                    (a.is_some() || b.is_some()).then(|| format!("direction = \"pinch\", back = {}, on = {}", a.unwrap_or("nil".into()), b.unwrap_or("nil".into())))
                }
                _ => None,
            };
            if let Some(l) = line {
                o += &format!("    {{ fingers = {fingers}, {l} }},\n");
            }
        }
    }
    o += "}) end\n";
    let of: String = cfg.mouse_hold_of.iter().map(|(class, h)| format!("[{}] = {}, ", lua_str(class), lua_str(&h.keys))).collect();
    o + &format!("if padshell and padshell.hold then padshell.hold({}, {}, {{ {of}}}) end", lua_str(&cfg.mouse_hold), lua_str(&cfg.mouse_hold_games))
}

/// The buttons to choose from; what else a mouse has is told by pressing it.
const HELD: [(&str, &str, &str); 5] = [
    ("", "None", "Никакой"),
    ("mouse:276", "The side one, forward", "Боковая «вперёд»"),
    ("mouse:275", "The side one, back", "Боковая «назад»"),
    ("mouse:274", "The middle one", "Средняя"),
    ("SUPER + mouse:274", "Super and the middle one", "Super и средняя"),
];

fn held_options(l: &Lang, now: &str, first: Vec<Value>) -> Vec<Value> {
    let mut options = first;
    options.extend(HELD.iter().filter(|h| !h.0.is_empty()).map(|h| json!({ "value": h.0, "label": l.t(h.1, h.2) })));
    if !options.iter().any(|o| o["value"] == now) {
        let n = now.trim_start_matches("mouse:");
        options.push(json!({ "value": now, "label": format!("{} {n}", l.t("Button", "Кнопка")) }));
    }
    options
}

/// Waiting for a button to be pressed: whose it is to be.
fn waits() -> Option<String> {
    let a = request_blocking("eval error(padshell.learning and \"for \" .. (padshell.learning.whose or \"\") or \"no\", 0)").ok()?;
    a.split_once("for ").map(|w| w.1.trim().to_owned())
}

fn learn_button(l: &Lang, id: &str, on: bool) -> Value {
    json!({ "type": "button", "id": id, "label": l.t("Another button", "Другая кнопка"),
        "text": if on { l.t("Press it now…", "Нажмите её…") } else { l.t("Choose", "Назначить") },
        "hint": l.t("Then press it on the mouse; not the left or the right one", "Затем нажмите её на мыши; левую и правую нельзя") })
}

/// On the page of the mouse.
pub fn held_items(l: &Lang, cfg: &Config) -> Vec<Value> {
    let none = vec![json!({ "value": "", "label": l.t(HELD[0].1, HELD[0].2) })];
    vec![
        json!({ "type": "choice", "id": "mouse_hold", "label": l.t("Hold and move", "Зажать и вести"), "value": cfg.mouse_hold, "options": held_options(l, &cfg.mouse_hold, none),
            "hint": l.t("The canvas goes with the mouse, the wheel goes to its map and back, the left button carries a window, the right one sizes it, twice unfolds it to the screen or back. A plain click stays the program's",
                        "Холст едет за мышью, колесо уводит на карту и обратно, левая кнопка переносит окно, правая меняет размер, двойной щелчок правой разворачивает его на экран и обратно. Простой щелчок остаётся программе") }),
        learn_button(l, "mouse_hold_learn", waits().as_deref() == Some("")),
    ]
}

pub const HOLD: &str = "hotkeys:hold";

/// Windows of games there are now: class, title.
fn playing() -> Vec<(String, String)> {
    let all: Value = request_blocking("j/clients").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut v: Vec<(String, String)> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let class = c["class"].as_str().filter(|k| !k.is_empty())?;
            // As canvas.lua (`is_playing`) has it.
            let game = c["contentType"] == "game" || class.strip_prefix("steam_app_").is_some_and(|n| n.starts_with(|d: char| d.is_ascii_digit())) || class == "gamescope" || class.ends_with(".exe");
            game.then(|| (class.to_owned(), c["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(class).to_owned()))
        })
        .collect();
    v.sort();
    v.dedup_by(|a, b| a.0 == b.0);
    v
}

/// The button to hold, everywhere and in games: a page of the hotkeys.
pub fn hold_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let wait = waits();
    let mut items = held_items(l, &cfg);
    let theirs = |same: &str| vec![json!({ "value": "", "label": same }), json!({ "value": "none", "label": l.t("None: left to the game", "Никакая: остаётся игре") })];
    items.push(json!({ "type": "header", "text": l.t("In full-screen games", "В играх на весь экран") }));
    items.push(json!({ "type": "choice", "id": "mouse_hold_games", "label": l.t("Hold and move", "Зажать и вести"), "value": cfg.mouse_hold_games,
        "options": held_options(l, &cfg.mouse_hold_games, theirs(l.t("The same button", "Та же кнопка"))),
        "hint": l.t("A click still comes to the game, a held button does not", "Щелчок до игры доходит, удержание этой кнопки — нет") }));
    items.push(learn_button(l, "mouse_hold_learn:games", wait.as_deref() == Some("games")));
    items.push(json!({ "type": "header", "text": l.t("In one game", "В отдельной игре") }));
    let mut games: Vec<(String, String)> = playing();
    games.extend(cfg.mouse_hold_of.iter().filter(|(c, _)| !games.iter().any(|g| g.0 == **c)).map(|(c, h)| (c.clone(), if h.title.is_empty() { c.clone() } else { h.title.clone() })).collect::<Vec<_>>());
    if games.is_empty() {
        items.push(json!({ "type": "text", "text": l.t("Start a game, and it is here.", "Запустите игру, и она появится здесь.") }));
    }
    for (class, title) in games {
        let now = cfg.mouse_hold_of.get(&class).map_or("", |h| h.keys.as_str());
        items.push(json!({ "type": "choice", "id": format!("mouse_hold_of:{class}"), "label": title, "value": now,
            "options": held_options(l, now, theirs(l.t("As in all games", "Как во всех играх"))) }));
    }
    let mut page = json!({ "title": l.t("The mouse: hold and move", "Мышь: зажать и вести") });
    if learning(&items) {
        page["refresh"] = 700.into();
    }
    page["items"] = items.into();
    page
}

/// Of this page or that of the mouse.
pub fn set_hold(id: &str, v: &str) -> anyhow::Result<()> {
    if let Some(class) = id.strip_prefix("mouse_hold_of:") {
        let mut all = Config::load().mouse_hold_of;
        if v.is_empty() {
            all.remove(class);
        } else {
            let title = playing().into_iter().find(|g| g.0 == class).map(|g| g.1).or_else(|| all.get(class).map(|h| h.title.clone())).unwrap_or_default();
            all.insert(class.into(), crate::config::HeldIn { keys: v.into(), title });
        }
        let t: toml_edit::InlineTable = all
            .iter()
            .map(|(k, h)| {
                let one: toml_edit::InlineTable = [("keys", h.keys.as_str()), ("title", h.title.as_str())].into_iter().map(|(k, v)| (k, toml_edit::Value::from(v))).collect();
                (k.as_str(), toml_edit::Value::InlineTable(one))
            })
            .collect();
        config::set("mouse_hold_of", toml_edit::value(t))?;
    } else {
        config::set(id, toml_edit::value(v))?;
    }
    apply()
}

pub fn learning(items: &[Value]) -> bool {
    items.iter().any(|i| i["id"].as_str().is_some_and(|i| i.starts_with("mouse_hold_learn")) && i["text"].as_str().is_some_and(|t| t.ends_with('…')))
}

/// The next button pressed is the one (`told_held`).
pub fn learn(games: bool) -> anyhow::Result<()> {
    let a = request_blocking(if games { "eval padshell.learn_hold(\"games\")" } else { "eval padshell.learn_hold()" })?;
    anyhow::ensure!(a.trim() == "ok", "{}", a.trim());
    Ok(())
}

/// It was pressed, or none was (0); for games?
fn told_held(line: &str) -> Option<(u32, bool)> {
    let (n, whose) = line.strip_prefix("custom>>pad-shell-swipe hold ")?.trim().split_once(' ').map_or_else(|| (line.rsplit(' ').next().unwrap_or_default(), ""), |x| x);
    n.parse().ok().filter(|n| *n == 0 || (274..=287).contains(n)).map(|n| (n, whose == "games"))
}

fn learned(n: u32, games: bool) {
    let r = if n > 0 { config::set(if games { "mouse_hold_games" } else { "mouse_hold" }, toml_edit::value(format!("mouse:{n}"))) } else { Ok(()) };
    if let Err(e) = r.and_then(|_| apply()) {
        log::warn!("the button to hold: {e:#}");
    }
}

pub fn apply() -> anyhow::Result<()> {
    let me = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "pad-shell".into());
    crate::parts::save("gestures", &lua(&Config::load(), me.trim_end_matches(" (deleted)")));
    let a = request_blocking(&format!("eval {}", crate::parts::load("gestures")))?;
    anyhow::ensure!(a.trim() == "ok", "{}", a.trim());
    Ok(())
}

/// What the fingers do to the panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Panel {
    /// So much further to the right, px of the touchpad.
    Pull(f32),
    PullEnd,
    /// So far apart, of what they were at first.
    Pinch(f32),
    PinchEnd,
    /// To the section below, or above.
    Section(bool),
}

/// What the main loop is told of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Touch {
    Panel(Panel),
    /// So much more of the whole way (1); none: the fingers are off.
    Switcher(Option<f32>),
    Start(Option<f32>),
}

#[derive(Debug, PartialEq)]
enum Told {
    Switcher(crate::switcher::Fingers),
    Main(Touch),
}

/// Let go, it goes on for as long as this at the same speed (s).
const FLICK: f32 = 0.15;
/// So much of the way, and it goes the rest by itself.
pub const ENOUGH: f32 = 0.3;

/// Fingers on the touchpad hold something: how much of it was out, and since.
pub struct Hold {
    pub from: f32,
    pub by: f32,
    v: f32,
    pub last: Instant,
}

impl Hold {
    pub fn new(from: f32, by: f32) -> Hold {
        Hold { from, by, v: 0.0, last: Instant::now() }
    }

    pub fn go(&mut self, d: f32) {
        // No further than it goes, or the way back would begin late.
        self.by = (self.by + d).clamp(-self.from, 1.0 - self.from);
        let dt = self.last.elapsed().as_secs_f32();
        self.last = Instant::now();
        if dt > 0.0005 {
            self.v += (d / dt - self.v) * (dt / 0.05).min(1.0);
        }
    }

    pub fn at(&self) -> f32 {
        (self.from + self.by).clamp(0.0, 1.0)
    }

    /// Let go now: does it stay out?
    pub fn stays(&self) -> bool {
        let v = if self.last.elapsed() > Duration::from_millis(80) { 0.0 } else { self.v };
        let by = self.by + v * FLICK;
        if self.from >= 0.5 { by > -ENOUGH } else { by > ENOUGH }
    }
}

/// What the fingers do, by Hyprland's event socket.
fn told(line: &str) -> Option<Told> {
    use crate::switcher::Fingers;
    let (what, n) = line.strip_prefix("custom>>pad-shell-swipe ")?.split_once(' ')?;
    if what == "move" {
        let (x, y) = n.trim().split_once(' ')?;
        return Some(Told::Switcher(Fingers::Move(x.parse().ok()?, y.parse().ok()?)));
    }
    let n: f32 = n.trim().parse().ok()?;
    match what {
        "by" => Some(Told::Switcher(Fingers::By(n))),
        "end" => Some(Told::Switcher(Fingers::End)),
        "zoom" => Some(Told::Switcher(Fingers::Zoom(n))),
        "hand" => Some(Told::Switcher(Fingers::Hand(n > 0.0))),
        "step" => Some(Told::Switcher(Fingers::Step(n > 0.0))),
        "pull" => Some(Told::Main(Touch::Panel(Panel::Pull(n)))),
        "pull_end" => Some(Told::Main(Touch::Panel(Panel::PullEnd))),
        "pinch" => Some(Told::Main(Touch::Panel(Panel::Pinch(n)))),
        "pinch_end" => Some(Told::Main(Touch::Panel(Panel::PinchEnd))),
        "section" => Some(Told::Main(Touch::Panel(Panel::Section(n > 0.0)))),
        "switcher" => Some(Told::Main(Touch::Switcher(Some(n)))),
        "switcher_end" => Some(Told::Main(Touch::Switcher(None))),
        "start" => Some(Told::Main(Touch::Start(Some(n)))),
        "start_end" => Some(Told::Main(Touch::Start(None))),
        _ => None,
    }
}

pub fn listen(ui: smithay_client_toolkit::reexports::calloop::channel::Sender<crate::switcher::Cmd>, main: tokio::sync::mpsc::UnboundedSender<Touch>, free: smithay_client_toolkit::reexports::calloop::channel::Sender<bool>) {
    use std::io::BufRead;
    let run = move || {
        loop {
            if let Ok(s) = crate::hypr::event_socket().and_then(|p| Ok(std::os::unix::net::UnixStream::connect(p)?)) {
                for l in std::io::BufReader::new(s).lines().map_while(Result::ok) {
                    if let Some((n, games)) = told_held(&l) {
                        learned(n, games);
                        continue;
                    }
                    if let Some(on) = l.strip_prefix("custom>>pad-shell-swipe free ") {
                        let _ = free.send(on.trim() == "1");
                        continue;
                    }
                    let gone = match told(&l) {
                        Some(Told::Switcher(f)) => ui.send(crate::switcher::Cmd::Fingers(f)).is_err(),
                        Some(Told::Main(t)) => main.send(t).is_err(),
                        None => false,
                    };
                    if gone {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    };
    if let Err(e) = std::thread::Builder::new().name("swipes".into()).spawn(run) {
        log::warn!("touchpad gestures: {e}");
    }
}

pub fn page(l: &Lang) -> Value {
    let cfg = Config::load();
    let on = on(&cfg);
    let mut items = vec![json!({ "type": "toggle", "id": "touchpad_swipes", "label": l.t("Gestures on the touchpad", "Жесты на тачпаде"), "value": on,
        "hint": l.t("Your own in pad-shell/user/input.lua go first", "Свои жесты из pad-shell/user/input.lua важнее") })];
    let mut fingers = 0;
    for s in &SLOTS {
        if s.1 != fingers {
            fingers = s.1;
            items.push(json!({ "type": "header", "text": if fingers == 4 { l.t("Four fingers", "Четыре пальца") } else { l.t("Three fingers", "Три пальца") } }));
        }
        let mut options = vec![json!({ "value": "none", "label": l.t("Nothing", "Ничего") })];
        if s.0.ends_with('h') {
            options.extend(PAIRS.iter().map(|p| json!({ "value": p.0, "label": l.t(p.1, p.2) })));
        } else {
            options.extend(ONES.iter().map(|a| json!({ "value": a, "label": name(&cfg, a) })));
        }
        items.push(json!({ "type": "choice", "id": format!("swipe:{}", s.0), "label": l.t(s.2, s.3), "value": set_to(&cfg, s), "options": options, "disabled": !on,
            "hint": if matches!(s.0, "3up" | "3down") { l.t("In the open panel and the settings window: from section to section", "В открытой панели и окне настроек листает разделы") } else { "" } }));
    }
    json!({ "title": l.t("Touchpad gestures", "Жесты тачпада"), "items": items })
}

pub fn set(l: &Lang, id: &str, v: &Value) -> Value {
    let r = match (id.strip_prefix("swipe:").and_then(|i| SLOTS.iter().find(|s| s.0 == i)), v.as_str()) {
        (Some(s), Some(to)) => {
            let mut all = Config::load().touchpad_does;
            if to == s.4 { all.remove(s.0) } else { all.insert(s.0.into(), to.into()) };
            let t: toml_edit::InlineTable = all.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(v.as_str()))).collect();
            config::set("touchpad_does", toml_edit::value(t))
        }
        _ if id == "touchpad_swipes" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        _ => Ok(()),
    };
    match r.and_then(|_| apply()) {
        Ok(()) => page(l),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

/// For the screen with the hotkeys: the fingers, what they do.
pub fn sheet(cfg: &Config) -> Vec<(Vec<String>, String)> {
    if !on(cfg) || !touchpad() {
        return Vec::new();
    }
    rows(cfg)
}

fn rows(cfg: &Config) -> Vec<(Vec<String>, String)> {
    let mut out = Vec::new();
    for s in &SLOTS {
        let does = set_to(cfg, s);
        let words = match PAIRS.iter().find(|p| p.0 == does && s.0.ends_with('h')) {
            Some(p) => p.2.split(", ").next().unwrap_or_default().to_owned(),
            None if crate::hotkeys::action(does).is_some() => name(cfg, does).split([',', '(']).next().unwrap_or_default().trim().to_owned(),
            None => continue,
        };
        let way = match &s.0[1..] {
            "h" => "← →",
            "up" => "↑",
            "down" => "↓",
            "in" => "щипок",
            _ => "развести",
        };
        out.push((vec![if s.1 == 4 { "4 пальца" } else { "3 пальца" }.to_owned(), way.to_owned()], words));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_do_something() {
        for p in PAIRS.iter().filter(|p| !matches!(p.0, "desks" | "side")) {
            assert!(crate::hotkeys::action(p.3).is_some() && crate::hotkeys::action(p.4).is_some(), "{}", p.0);
        }
        assert!(ONES.iter().all(|a| crate::hotkeys::action(a).is_some()));
        for s in SLOTS.iter().filter(|s| s.4 != "none") {
            assert!(if s.0.ends_with('h') { PAIRS.iter().any(|p| p.0 == s.4) } else { ONES.contains(&s.4) }, "{}", s.0);
        }
    }

    #[test]
    fn for_the_switcher() {
        use crate::switcher::Fingers;
        assert_eq!(told("custom>>pad-shell-swipe by -3.25"), Some(Told::Switcher(Fingers::By(-3.25))));
        assert_eq!(told("custom>>pad-shell-swipe end 0"), Some(Told::Switcher(Fingers::End)));
        assert_eq!(told("custom>>pad-shell-swipe step -1"), Some(Told::Switcher(Fingers::Step(false))));
        assert_eq!(told("custom>>pad-shell-swipe pull 4.5"), Some(Told::Main(Touch::Panel(Panel::Pull(4.5)))));
        assert_eq!(told("custom>>pad-shell-swipe pinch_end 0"), Some(Told::Main(Touch::Panel(Panel::PinchEnd))));
        assert_eq!(told("custom>>pad-shell-swipe section -1"), Some(Told::Main(Touch::Panel(Panel::Section(false)))));
        assert_eq!(told("custom>>pad-shell-swipe switcher -0.05"), Some(Told::Main(Touch::Switcher(Some(-0.05)))));
        assert_eq!(told("custom>>pad-shell-swipe start_end 0"), Some(Told::Main(Touch::Start(None))));
        assert_eq!(told("custom>>pad-shell-swipe move 1.50 -2.00"), Some(Told::Switcher(Fingers::Move(1.5, -2.0))));
        assert_eq!(told("custom>>pad-shell-swipe zoom 1.25"), Some(Told::Switcher(Fingers::Zoom(1.25))));
        assert_eq!(told("custom>>pad-shell-swipe move 1.50"), None);
        assert_eq!(told("workspace>>2"), None);
    }

    #[test]
    fn the_button_held() {
        assert_eq!((told_held("custom>>pad-shell-swipe hold 277"), told_held("custom>>pad-shell-swipe hold 0")), (Some((277, false)), Some((0, false))));
        assert_eq!(told_held("custom>>pad-shell-swipe hold 275 games"), Some((275, true)));
        assert_eq!((told_held("custom>>pad-shell-swipe hold 272"), told_held("custom>>pad-shell-swipe by 1")), (None, None));
        let mut cfg = Config::default();
        assert!(lua(&cfg, "/ps").ends_with("padshell.hold(\"\", \"\", { }) end"));
        cfg.mouse_hold = "mouse:276".into();
        cfg.mouse_hold_games = "none".into();
        cfg.mouse_hold_of.insert("steam_app_1".into(), crate::config::HeldIn { keys: "mouse:275".into(), title: "One".into() });
        assert!(lua(&cfg, "/ps").ends_with("padshell.hold(\"mouse:276\", \"none\", { [\"steam_app_1\"] = \"mouse:275\", }) end"));
    }

    #[test]
    fn as_lua() {
        let mut cfg = Config::default();
        assert!(!lua(&cfg, "/ps").contains("fingers"));
        cfg.touchpad_swipes = Some(true);
        assert!(lua(&cfg, "/ps").contains("{ fingers = 3, direction = \"horizontal\", side = true }"));
        cfg.touchpad_does.insert("3h".into(), "volume".into());
        cfg.touchpad_does.insert("4up".into(), "none".into());
        let t = lua(&cfg, "/ps");
        assert!(t.contains("\"/ps do \"") && t.contains("{ fingers = 4, direction = \"horizontal\", live = true }"));
        assert!(t.contains("{ fingers = 3, direction = \"horizontal\", back = \"volume_down\", on = \"volume_up\", steps = true }"));
        assert!(t.contains("{ fingers = 4, direction = \"pinch\", back = \"start\", on = nil }") && t.contains("{ fingers = 3, direction = \"down\", on = \"panel\" }"));
        assert!(!t.contains("\"up\", back = \"switcher\""));
        assert_eq!(rows(&cfg).len(), 6);
    }
}
