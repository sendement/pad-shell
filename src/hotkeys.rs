//! What opens by a chord of the pad (Xbox + a button) or of the keyboard:
//! the shell's actions, programs, the user's own commands. The keyboard's
//! are Hyprland's binds, written to a Lua file the shell's module loads, so
//! they are there after a reload too.

use crate::chord::{Action, Btn, Dir, chord};
use crate::config::{self, Config, Script};
use crate::keysets;
use crate::hypr::{lua_str, request_blocking};
use crate::lenta::Lang;
use crate::quick::Level;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

pub const PAGE: &str = "hotkeys";
const GROUP: &str = "hotkeys:";
const SETS: &str = "hotkey_sets";
const SET: &str = "hotkey_set:";
const APPS: &str = "hotkey_apps";
const OWN: &str = "hotkey_own";

/// The actions: id, group, names.
#[rustfmt::skip]
const ACTS: &[(&str, &str, &str, &str, Action)] = &[
    ("switcher", "shell", "App switcher, task view", "Переключатель приложений, представление задач", Action::Menu),
    ("panel", "shell", "Control panel", "Панель управления", Action::QuickSettings),
    ("notes", "shell", "Notifications", "Уведомления", Action::Panel("notes")),
    ("player", "shell", "Player", "Плеер", Action::Panel("media")),
    ("calendar", "shell", "Clock and calendar", "Часы и календарь", Action::Panel("today")),
    ("load", "shell", "Load monitor", "Монитор нагрузки", Action::Panel("load")),
    ("settings", "shell", "Settings window", "Окно настроек", Action::Settings),
    (crate::bar::EDIT, "shell", "Place the dock's items", "Расстановка на доке", Action::Panel(crate::bar::EDIT)),
    ("play", "shell", "Play or pause", "Воспроизведение или пауза", Action::Media("play")),
    ("track_next", "shell", "The next track", "Следующий трек", Action::Media("next")),
    ("track_prev", "shell", "The track before", "Предыдущий трек", Action::Media("prev")),
    ("preset", "shell", "Next stick preset", "Следующий пресет стиков", Action::PresetNext),
    ("start", "shell", "Apps menu (the game profile: app switcher)", "Меню приложений (в консольном режиме — ряд приложений)", Action::StartMenu),
    ("dock", "shell", "Walk the docks by keyboard", "Ходить по докам с клавиатуры", Action::Dock),
    ("home", "shell", "Launcher", "Лаунчер", Action::Home),
    ("show_desktop", "desks", "Show the desktop, or back", "Показать рабочий стол или вернуться", Action::ShowDesktop),
    ("previous", "shell", "The app before", "Предыдущее приложение", Action::Previous),
    ("keyboard", "shell", "Screen keyboard", "Экранная клавиатура", Action::Osk),
    ("layout", "shell", "Next keyboard layout", "Следующая раскладка", Action::Layout),
    ("screenshot", "shell", "Screenshot", "Скриншот", Action::Screenshot),
    ("record", "shell", "Screen recording: start or stop", "Запись экрана: начать или остановить", Action::Record),
    ("record_pause", "shell", "Screen recording: a pause", "Запись экрана: пауза", Action::RecordPause),
    ("profile", "shell", "Game or PC profile", "Игровой профиль или ПК", Action::ProfileToggle),
    ("pointer", "shell", "Fingers on the sticks", "Палец на стиках", Action::PointerMode),
    ("desk", "shell", "Pad as keyboard and mouse", "Геймпад как клавиатура и мышь", Action::Desk),
    ("power", "shell", "Power menu", "Меню питания", Action::PowerMenu),
    ("intro", "shell", "Introduction to the shell", "Знакомство с оболочкой", Action::Intro),
    ("help", "shell", "The hotkeys at a glance", "Подсказка по горячим клавишам", Action::Help),
    ("lock", "shell", "Lock", "Заблокировать", Action::Lock),
    ("screen_off", "shell", "Screen off", "Погасить экран", Action::ScreenOff),
    ("mic", "shell", "Microphone off or on", "Выключить или включить микрофон", Action::MicMute),
    ("hud", "shell", "Frame rate over the game", "Кадры в секунду поверх игры", Action::Hud),
    ("volume_up", "shell", "Louder", "Громче", Action::Level(Level::Speaker, 5)),
    ("volume_down", "shell", "Quieter", "Тише", Action::Level(Level::Speaker, -5)),
    ("light_up", "shell", "Brighter screen", "Экран ярче", Action::Level(Level::Brightness, 5)),
    ("light_down", "shell", "Dimmer screen", "Экран темнее", Action::Level(Level::Brightness, -5)),
    ("fullscreen", "windows", "Full screen", "На весь экран", Action::Fullscreen),
    ("maximize", "windows", "Maximize, the dock stays", "Развернуть, док остаётся", Action::Maximize),
    ("last_window", "windows", "The window before", "Предыдущее окно", Action::LastWindow),
    ("move_left", "windows", "The window a place left", "Окно на место левее", Action::MoveWin(Dir::Left)),
    ("move_right", "windows", "The window a place right", "Окно на место правее", Action::MoveWin(Dir::Right)),
    ("move_up", "windows", "The window a place up", "Окно на место выше", Action::MoveWin(Dir::Up)),
    ("move_down", "windows", "The window a place down", "Окно на место ниже", Action::MoveWin(Dir::Down)),
    ("resize_left", "windows", "The border between windows left", "Граница окон влево", Action::Resize(Dir::Left)),
    ("resize_right", "windows", "The border between windows right", "Граница окон вправо", Action::Resize(Dir::Right)),
    ("resize_up", "windows", "The border between windows up", "Граница окон вверх", Action::Resize(Dir::Up)),
    ("resize_down", "windows", "The border between windows down", "Граница окон вниз", Action::Resize(Dir::Down)),
    ("float", "windows", "Floating window", "Плавающее окно", Action::FloatToggle),
    ("canvas_mode", "windows", "The canvas: free or sticky", "Холст: свободно или прилипала", Action::CanvasMode),
    ("close", "windows", "Close the window", "Закрыть окно", Action::Close),
    ("focus_left", "windows", "To the window at the left", "К окну слева", Action::Focus(Dir::Left)),
    ("focus_right", "windows", "To the window at the right", "К окну справа", Action::Focus(Dir::Right)),
    ("focus_up", "windows", "To the window above", "К окну сверху", Action::Focus(Dir::Up)),
    ("focus_down", "windows", "To the window below", "К окну снизу", Action::Focus(Dir::Down)),
    ("other_monitor", "windows", "To the other screen", "На другой экран", Action::OtherMonitor),
    ("send_monitor", "windows", "The window to the other screen", "Окно на другой экран", Action::SendMonitor),
    ("ws_prev", "desks", "The workspace before", "Предыдущий стол", Action::WsPrev),
    ("ws_next", "desks", "The next workspace", "Следующий стол", Action::WsNext),
    ("move_prev", "desks", "The window a workspace back", "Окно на стол назад", Action::MovePrev),
    ("hidden", "desks", "Hidden workspace: show or put away", "Скрытый стол: показать или убрать", Action::Hidden),
    ("hide", "desks", "The window to the hidden workspace, or back", "Окно на скрытый стол или обратно", Action::HideWindow),
    ("terminal", "apps", "Terminal", "Терминал", Action::Open("terminal")),
    ("browser", "apps", "Browser", "Браузер", Action::Open("browser")),
    ("files", "apps", "Files", "Файлы", Action::Open("files")),
    ("move_next", "desks", "The window a workspace on", "Окно на стол вперёд", Action::MoveNext),
];

/// Terminals looked for, in this order.
const TERMINALS: [&str; 12] =
    ["xdg-terminal-exec", "kitty", "ghostty", "foot", "alacritty", "wezterm", "konsole", "ptyxis", "gnome-terminal", "kgx", "xfce4-terminal", "xterm"];

/// The buttons that go with Xbox: id, name. B is a hold of its own.
const PAD: [(Btn, &str, &str); 15] = [
    (Btn::A, "a", "A"),
    (Btn::X, "x", "X"),
    (Btn::Y, "y", "Y"),
    (Btn::L1, "lb", "LB"),
    (Btn::R1, "rb", "RB"),
    (Btn::L2, "lt", "LT"),
    (Btn::R2, "rt", "RT"),
    (Btn::L3, "l3", "L3"),
    (Btn::R3, "r3", "R3"),
    (Btn::Up, "up", "↑"),
    (Btn::Down, "down", "↓"),
    (Btn::Left, "left", "←"),
    (Btn::Right, "right", "→"),
    (Btn::Start, "menu", "Menu"),
    (Btn::Select, "view", "View"),
];

/// What these words mean: an action's id, "app:<desktop id>", "run:<n>".
pub fn action(target: &str) -> Option<Action> {
    if target.starts_with("app:") || target.starts_with("run:") {
        return Some(Action::Open(intern(target)));
    }
    // Only from the settings.
    if let Some((add, n)) = crate::prints::wish(target) {
        return Some(Action::Print(add, n as u8));
    }
    // As the paddles' settings have it.
    let target = if target == "menu" { "switcher" } else { target };
    // Of a profile that may not be the one on: only from its settings.
    if let Some(t) = [crate::bar::EDIT_PC, crate::bar::EDIT_GAME].into_iter().find(|t| *t == target) {
        return Some(Action::Panel(t));
    }
    ACTS.iter().find(|a| a.0 == target).map(|a| a.4)
}

/// Kept for good: there are only so many, and an action is copied about.
fn intern(s: &str) -> &'static str {
    static ALL: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = all.iter().find(|x| **x == s) {
        return x;
    }
    let x: &'static str = Box::leak(s.to_owned().into_boxed_str());
    all.push(x);
    x
}

fn act_id(a: Action) -> Option<&'static str> {
    ACTS.iter().find(|x| x.4 == a).map(|x| x.0)
}

/// For the chords: the buttons the user has changed.
pub fn pad(cfg: &Config) -> HashMap<Btn, Option<Action>> {
    PAD.iter().filter_map(|(b, id, _)| Some((*b, action(cfg.pad_keys.get(*id)?)))).collect()
}

/// What a button does with Xbox ("" for nothing).
fn on_button<'a>(cfg: &'a Config, b: Btn, id: &str) -> &'a str {
    match cfg.pad_keys.get(id) {
        Some(t) if t == "none" => "",
        Some(t) => t,
        None => chord(b).and_then(act_id).unwrap_or(""),
    }
}

/// The button that does it with Xbox: its place on the pad ("lb").
pub fn button_of(cfg: &Config, target: &str) -> Option<&'static str> {
    PAD.iter().find(|(b, id, _)| on_button(cfg, *b, id) == target).and_then(|p| crate::remap::place_of(p.0))
}

/// A chord of the keyboard in parts: "Super", "Ctrl"; "Tab"; those of them
/// drawn on the keyboard (dummy.rs).
#[derive(Debug, Clone, PartialEq)]
pub struct Combo {
    pub mods: Vec<String>,
    pub key: String,
    pub lit: Vec<String>,
}

/// The first of the target's own.
pub fn combo_of(cfg: &Config, target: &str) -> Option<Combo> {
    if target == "start" {
        return Some(Combo { mods: vec!["Super".into()], key: String::new(), lit: Vec::new() });
    }
    let all = keys(cfg);
    let c = key_set(cfg, target).into_iter().find(|k| all.get(*k).is_some_and(|t| t == target)).map(str::to_owned);
    let c = c.or_else(|| all.iter().find(|(_, t)| *t == target).map(|(k, _)| k.clone()))?;
    let (mods, key) = c.rsplit_once(" + ").unwrap_or(("", c.as_str()));
    let mods: Vec<&str> = mods.split(" + ").filter(|m| !m.is_empty()).collect();
    let code = KEYS.iter().find(|k| k.1.eq_ignore_ascii_case(key)).map(|k| k.0);
    let held = mods.iter().filter_map(|m| MODS.iter().find(|x| x.0 == *m && x.0 != "SUPER")).map(|m| m.3[0]);
    let lit = held.chain(code).map(|c| format!("{:?}", evdev::KeyCode(c as u16))).collect();
    Some(Combo { mods: mods.iter().map(|m| combo_label(m)).collect(), key: combo_label(key), lit })
}

fn paddle<'a>(cfg: &'a Config, id: &str) -> &'a str {
    let t = if id == "paddle1" { &cfg.paddle1 } else { &cfg.paddle2 };
    match t.as_str() {
        "menu" => "switcher",
        "none" => "",
        t => t,
    }
}

fn pad_label(id: &str) -> String {
    match id {
        "paddle1" => "Левый лепесток".into(),
        "paddle2" => "Правый лепесток".into(),
        _ => format!("Xbox + {}", PAD.iter().find(|p| p.1 == id).map_or("?", |p| p.2)),
    }
}

/// A pressed button's id, if it can be given away.
pub fn button_id(b: Btn) -> Option<&'static str> {
    match b {
        Btn::Paddle1 => Some("paddle1"),
        Btn::Paddle2 => Some("paddle2"),
        _ => PAD.iter().find(|p| p.0 == b).map(|p| p.1),
    }
}

// -------------------------------------------------------------- keyboard

/// Keys by their evdev codes: Hyprland's name and ours ("" the same). As on
/// an English layout, whichever is on.
#[rustfmt::skip]
const KEYS: &[(u32, &str, &str)] = &[
    (2, "1", ""), (3, "2", ""), (4, "3", ""), (5, "4", ""), (6, "5", ""), (7, "6", ""), (8, "7", ""), (9, "8", ""), (10, "9", ""), (11, "0", ""),
    (12, "minus", "-"), (13, "equal", "="), (14, "BackSpace", "Backspace"), (15, "Tab", ""),
    (16, "Q", ""), (17, "W", ""), (18, "E", ""), (19, "R", ""), (20, "T", ""), (21, "Y", ""), (22, "U", ""), (23, "I", ""), (24, "O", ""), (25, "P", ""),
    (26, "bracketleft", "["), (27, "bracketright", "]"), (28, "Return", "Enter"),
    (30, "A", ""), (31, "S", ""), (32, "D", ""), (33, "F", ""), (34, "G", ""), (35, "H", ""), (36, "J", ""), (37, "K", ""), (38, "L", ""),
    (39, "semicolon", ";"), (40, "apostrophe", "'"), (41, "grave", "`"), (43, "backslash", "\\"),
    (44, "Z", ""), (45, "X", ""), (46, "C", ""), (47, "V", ""), (48, "B", ""), (49, "N", ""), (50, "M", ""), (51, "comma", ","), (52, "period", "."), (53, "slash", "/"),
    (57, "space", "Пробел"), (1, "Escape", "Esc"),
    (59, "F1", ""), (60, "F2", ""), (61, "F3", ""), (62, "F4", ""), (63, "F5", ""), (64, "F6", ""), (65, "F7", ""), (66, "F8", ""), (67, "F9", ""), (68, "F10", ""), (87, "F11", ""), (88, "F12", ""),
    (99, "Print", "Print Screen"), (70, "Scroll_Lock", "Scroll Lock"), (119, "Pause", ""),
    (102, "Home", ""), (103, "Up", "↑"), (104, "Prior", "Page Up"), (105, "Left", "←"), (106, "Right", "→"), (107, "End", ""), (108, "Down", "↓"), (109, "Next", "Page Down"), (110, "Insert", ""), (111, "Delete", ""),
    (127, "Menu", ""), (163, "XF86AudioNext", "Следующий трек"), (164, "XF86AudioPlay", "Пауза"), (165, "XF86AudioPrev", "Прошлый трек"), (166, "XF86AudioStop", "Стоп"),
    (113, "XF86AudioMute", "Без звука"), (114, "XF86AudioLowerVolume", "Тише"), (115, "XF86AudioRaiseVolume", "Громче"), (140, "XF86Calculator", "Калькулятор"),
    (224, "XF86MonBrightnessDown", "Экран темнее"), (225, "XF86MonBrightnessUp", "Экран ярче"),
    (155, "XF86Mail", "Почта"), (172, "XF86HomePage", "Браузер"), (217, "XF86Search", "Поиск"),
];

/// The modifiers: Hyprland's name, its bit, our word, evdev codes.
const MODS: [(&str, u64, &str, [u32; 2]); 4] =
    [("SUPER", 64, "Super", [125, 126]), ("CTRL", 4, "Ctrl", [29, 97]), ("ALT", 8, "Alt", [56, 100]), ("SHIFT", 1, "Shift", [42, 54])];

pub fn is_mod(code: u32) -> bool {
    MODS.iter().any(|m| m.3.contains(&code))
}

/// "SUPER + ALT + N" of a key pressed with these held. The error is for the
/// user.
pub fn combo(held: &[u32], code: u32) -> Result<String, &'static str> {
    let Some(k) = KEYS.iter().find(|k| k.0 == code) else { return Err("Эту клавишу назначить нельзя") };
    let mods: Vec<&str> = MODS.iter().filter(|m| m.3.iter().any(|c| held.contains(c))).map(|m| m.0).collect();
    let alone = k.1.starts_with("XF86") || matches!(k.1, "Print" | "Pause" | "Scroll_Lock" | "Menu") || (k.1.len() > 1 && k.1.starts_with('F'));
    if !alone && mods.iter().all(|m| *m == "SHIFT") {
        return Err("Нужна ещё Super, Ctrl или Alt: иначе клавишей нельзя будет печатать");
    }
    Ok(mods.into_iter().chain([k.1]).collect::<Vec<_>>().join(" + "))
}

/// In the user's words.
fn combo_label(c: &str) -> String {
    let one = |p: &str| {
        let m = MODS.iter().find(|m| m.0 == p).map(|m| m.2);
        m.or(KEYS.iter().find(|k| k.1.eq_ignore_ascii_case(p) && !k.2.is_empty()).map(|k| k.2)).unwrap_or(p).to_owned()
    };
    c.split(" + ").map(one).collect::<Vec<_>>().join(" + ")
}

/// How init.lua marks those of pad-shell/user/keys.lua.
const USER: &str = "user: ";

/// Binds that are not the shell's: chord, what it does. From hyprland.lua, or
/// `users`: from the user's file of our folder, which win over ours.
fn foreign(binds: &Value, users: bool) -> Vec<(String, String)> {
    binds
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["submap"] == "" && {
            let d = b["description"].as_str().unwrap_or_default();
            !d.starts_with("pad-shell: ") && d.starts_with(USER) == users
        })
        .filter_map(|b| {
            let key = b["key"].as_str().filter(|k| !k.is_empty() && !k.starts_with("mouse"))?;
            let mask = b["modmask"].as_u64()?;
            let key = KEYS.iter().find(|k| k.1.eq_ignore_ascii_case(key)).map_or(key, |k| k.1);
            let chord = MODS.iter().filter(|m| mask & m.1 != 0).map(|m| m.0).chain([key]).collect::<Vec<_>>().join(" + ");
            // Without a word of its own, by the kind of the dispatcher.
            let what = match b["description"].as_str().map(|d| d.strip_prefix(USER).unwrap_or(d)).filter(|d| !d.is_empty()) {
                Some(d) => d.to_owned(),
                None => match b["dispatcher"].as_str().unwrap_or_default().trim_start_matches("HL.Dispatcher(").trim_end_matches(')') {
                    "exec_cmd" | "exec" | "exec_raw" => "запуск команды".into(),
                    "close" | "kill" => "закрыть окно".into(),
                    "float" => "плавающее окно".into(),
                    "fullscreen" => "на весь экран".into(),
                    "focus" => "переход к окну или столу".into(),
                    "move" => "перенос окна".into(),
                    other => other.to_owned(),
                },
            };
            Some((chord, what))
        })
        .collect()
}

fn binds() -> Value {
    request_blocking("j/binds").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn foreign_now() -> Vec<(String, String)> {
    foreign(&binds(), false)
}

/// Of the screen with all the chords (src/help.rs): its keys, what they do.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: String,
    pub rows: Vec<(Vec<String>, String)>,
}

pub fn sheet() -> Vec<Section> {
    let cfg = Config::load();
    let mut all = sections(&cfg, &binds());
    let rows = crate::swipes::sheet(&cfg);
    if !rows.is_empty() {
        all.push(Section { title: "Тачпад".into(), rows });
    }
    all
}

/// Four chords that differ by the way alone are one: the keys for left,
/// right, up, down, and how they are called together.
const WAYS: [([&str; 4], &str); 3] = [(["left", "right", "up", "down"], "← ↑ ↓ →"), (["H", "L", "K", "J"], "H J K L"), (["A", "D", "W", "S"], "W A S D")];

/// All four ways of it, in words.
fn ways_words(kind: &str) -> &'static str {
    match kind {
        "focus" => "К окну в эту сторону",
        "move" => "Переставить окно",
        _ => "Граница окон",
    }
}

/// What these actions do and by which chord, a line each; `all`: chords and
/// their actions.
fn in_rows(cfg: &Config, targets: &[String], all: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut told: Vec<usize> = Vec::new();
    let split = |c: &str| c.rsplit_once(" + ").map_or((String::new(), c.to_owned()), |(m, k)| (m.to_owned(), k.to_owned()));
    for t in targets {
        if let Some((kind, "left")) = t.rsplit_once('_') {
            let words = ways_words(kind);
            for (mods, first) in all.iter().filter(|a| a.1 == *t).map(|a| split(&a.0)) {
                let Some((ways, label)) = WAYS.iter().find(|w| w.0[0].eq_ignore_ascii_case(&first)) else { continue };
                let four: Vec<usize> = ways.iter().zip(["left", "right", "up", "down"]).filter_map(|(key, way)| {
                    all.iter().position(|a| a.1 == format!("{kind}_{way}") && split(&a.0).0 == mods && split(&a.0).1.eq_ignore_ascii_case(key))
                }).collect();
                if four.len() == 4 {
                    told.extend(four);
                    out.push((words.to_owned(), format!("{} + {label}", combo_label(&mods))));
                }
            }
        }
        // Of a long name its beginning is enough here.
        let mut words = name(cfg, t);
        if words.chars().count() > 34 && let Some(at) = [", ", " ("].iter().filter_map(|c| words.find(c)).min() {
            words.truncate(at);
        }
        out.extend(all.iter().enumerate().filter(|(i, a)| a.1 == *t && !told.contains(i)).map(|(_, a)| (words.clone(), combo_label(&a.0))));
    }
    out
}

/// By what Hyprland has in force, not by what was asked for: a chord of the
/// user's file is there, the one it took the place of is not.
fn sections(cfg: &Config, binds: &Value) -> Vec<Section> {
    let mut ours: Vec<(String, u64, String)> = Vec::new();
    for b in binds.as_array().into_iter().flatten().filter(|b| b["submap"] == "") {
        let (Some(what), Some(key), Some(mask)) =
            (b["description"].as_str().and_then(|d| d.strip_prefix("pad-shell: ")), b["key"].as_str(), b["modmask"].as_u64())
        else {
            continue;
        };
        // The keys with a picture of what they do need no telling.
        if !key.starts_with("XF86") {
            ours.push((what.to_owned(), mask, key.to_owned()));
        }
    }
    let caps = |mask: u64, key: &str| -> Vec<String> {
        let mods = MODS.iter().filter(|m| mask & m.1 != 0).map(|m| m.2.to_owned());
        mods.chain((!key.is_empty()).then(|| combo_label(&KEYS.iter().find(|k| k.1.eq_ignore_ascii_case(key)).map_or(key.to_owned(), |k| k.1.to_owned())))).collect()
    };
    let mut out = Vec::new();
    for (id, _, ru) in GROUPS {
        let mut rows = Vec::new();
        if id == "windows" {
            for (what, words) in [("drag", "Двигать окно мышью"), ("size", "Менять размер мышью")] {
                if let Some(o) = ours.iter().find(|o| o.0 == what) {
                    let mut c = caps(o.1, "");
                    c.push(if what == "drag" { "левая кнопка" } else { "правая кнопка" }.into());
                    rows.push((c, words.into()));
                }
            }
        }
        if id == "desks" {
            for (what, words) in [("desk:", "На рабочий стол"), ("send:", "Окно на рабочий стол")] {
                let all: Vec<_> = ours.iter().filter(|o| o.0.starts_with(what)).collect();
                if let (Some(a), Some(z)) = (all.first(), all.last()) {
                    rows.push((caps(a.1, &if a.2 == z.2 { a.2.clone() } else { format!("{} – {}", a.2, z.2) }), words.into()));
                }
            }
        }
        let all: Vec<(String, String)> = ours.iter().map(|(t, mask, key)| {
            let key = if t == "start" && key.eq_ignore_ascii_case("SUPER_L") { "" } else { key };
            (MODS.iter().filter(|m| mask & m.1 != 0).map(|m| m.0).chain([key]).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" + "), t.clone())
        }).collect();
        for (words, chord) in in_rows(cfg, &group(cfg, id), &all) {
            rows.push((chord.split(" + ").map(str::to_owned).collect(), words));
        }
        if !rows.is_empty() {
            out.push(Section { title: ru.to_owned(), rows });
        }
    }
    for (users, title) in [(true, "Ваши: user/keys.lua"), (false, "Ваши: hyprland.lua")] {
        let rows: Vec<_> = foreign(binds, users)
            .into_iter()
            .filter(|f| !f.0.contains("XF86"))
            .map(|(chord, what)| {
                let mut w = what.chars();
                (chord.split(" + ").map(combo_label).collect(), w.next().map_or(String::new(), |c| c.to_uppercase().chain(w).collect()))
            })
            .collect();
        if !rows.is_empty() {
            out.push(Section { title: title.into(), rows });
        }
    }
    out
}

/// The chords of `hyprland.lua` ours took the place of, one a line: let go,
/// they are Hyprland's again by a reload.
fn over_path() -> PathBuf {
    crate::profile::state_dir().join("keys-over")
}

fn over() -> Vec<String> {
    std::fs::read_to_string(over_path()).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn save_over(all: &[String]) -> anyhow::Result<()> {
    std::fs::create_dir_all(crate::profile::state_dir())?;
    Ok(std::fs::write(over_path(), all.iter().map(|l| format!("{l}\n")).collect::<String>())?)
}

/// The keyboard's chords in force: ours from the start, then the user's
/// ("none": let go of).
fn keys(cfg: &Config) -> BTreeMap<String, String> {
    let mut all: BTreeMap<String, String> = keysets::chords(&cfg.keys_set).into_iter().map(|(k, t)| (k.to_owned(), t.to_owned())).collect();
    all.extend(cfg.hotkeys.clone());
    all.retain(|_, t| t != "none");
    all
}

/// The target's own in the set that is on.
fn key_set(cfg: &Config, target: &str) -> Vec<&'static str> {
    keysets::chords(&cfg.keys_set).into_iter().filter(|k| k.1 == target).map(|k| k.0).collect()
}

/// Its chord in words, for a hint; the first of them if it has several.
pub fn words(target: &str) -> Option<String> {
    let cfg = Config::load();
    let (all, own) = (keys(&cfg), key_set(&cfg, target));
    let k = own.into_iter().find(|k| all.get(*k).is_some_and(|t| t == target));
    k.or_else(|| all.iter().find(|(_, t)| *t == target).map(|(k, _)| k.as_str())).map(combo_label)
}

/// A hint that names the chord as it is from the start, with the one in
/// force in its place.
pub fn hint(l: &Lang, text: &str, set: &str, target: &str) -> String {
    text.replace(set, &words(target).unwrap_or_else(|| l.t("a chord from \"Hotkeys\"", "сочетание из «Горячих клавиш»").to_owned()))
}

pub fn terminals() -> Vec<&'static str> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    TERMINALS.into_iter().filter(|t| dirs.iter().any(|d| d.join(t).is_file())).collect()
}

/// Super + n and Super + Alt (or Shift, by the set) + n, unless the chord is something else's.
fn desks(cfg: &Config) -> Vec<(String, String, u32)> {
    let mut out = Vec::new();
    for n in 1..=9 {
        if cfg.keys_desks {
            out.push((format!("SUPER + {n}"), "desk".to_owned(), n));
        }
        if cfg.keys_send {
            out.push((format!("{} + {n}", keysets::of(&cfg.keys_set).send), "send".to_owned(), n));
        }
    }
    let set = keys(cfg);
    out.retain(|d| !set.contains_key(&d.0));
    out
}

/// The shell command of a program or a script.
pub fn command(cfg: &Config, target: &str) -> Option<String> {
    if target == "terminal" {
        return Some(cfg.terminal.clone()).filter(|t| !t.is_empty()).or_else(|| terminals().first().map(|t| t.to_string()));
    }
    if let Some(kind) = [("browser", "x-scheme-handler/https"), ("files", "inode/directory")].iter().find(|k| k.0 == target).map(|k| k.1) {
        let id = crate::lenta_net::run("xdg-mime", &["query", "default", kind]);
        return command(cfg, &format!("app:{}", id.trim().strip_suffix(".desktop")?));
    }
    if let Some(id) = target.strip_prefix("app:") {
        let a = crate::apps::all().into_iter().find(|a| a.id == id)?;
        return Some(format!("gio launch '{}'", a.path.to_string_lossy().replace('\'', "'\\''")));
    }
    let id: u32 = target.strip_prefix("run:")?.parse().ok()?;
    cfg.scripts.iter().find(|s| s.id == id).map(|s| s.cmd.trim().to_owned()).filter(|c| !c.is_empty())
}

/// Super alone, let go of: the apps menu.
const START: &str = "SUPER + SUPER_L";

/// The binds as Lua. `me`: our program; `theirs`: the chords of others.
fn lua(cfg: &Config, me: &str, over: &[String], theirs: &[String]) -> String {
    let mut o = String::from(
        "for _, b in ipairs(PS_KEYS or {}) do pcall(function() b:remove() end) end\n\
         PS_KEYS = {}\n\
         if PS_START_BIND then pcall(function() PS_START_BIND:remove() end) PS_START_BIND = nil end\n\
         local function theirs(keys) return padshell and padshell.theirs and padshell.theirs(keys) end\n\
         local function free(keys) if not theirs(keys) then pcall(hl.unbind, keys) end end\n\
         local function add(keys, what, d, o)\n\
         \x20   if theirs(keys) then return end\n\
         \x20   o = o or {}\n\
         \x20   o.description = \"pad-shell: \" .. what\n\
         \x20   local ok, b = pcall(hl.bind, keys, d, o)\n\
         \x20   if ok and b then PS_KEYS[#PS_KEYS + 1] = b end\n\
         end\n",
    );
    let run = |cmd: &str| format!("hl.dsp.exec_cmd({})", lua_str(cmd));
    for k in over {
        o += &format!("free({})\n", lua_str(k));
    }
    // Super alone: the apps menu, in the game profile the switcher.
    o += &format!("add({}, \"start\", {}, {{ release = true }})\n", lua_str(START), run(&format!("{me} do start")));
    for (keys, what, n) in desks(cfg) {
        if theirs.iter().any(|t| t.eq_ignore_ascii_case(&keys)) {
            continue;
        }
        let d = if what == "desk" { format!("hl.dsp.focus({{ workspace = {n} }})") } else { format!("hl.dsp.window.move({{ workspace = {n}, follow = false }})") };
        o += &format!("add({}, \"{what}:{n}\", {d})\n", lua_str(&keys));
    }
    for (keys, target) in &keys(cfg) {
        let cmd = match target.starts_with("app:") || target.starts_with("run:") {
            true => command(cfg, target),
            false => action(target).map(|_| format!("{me} do {target}")),
        };
        if let Some(c) = cmd {
            // Held, the border goes on moving; the microphone also locked.
            let opts = match target.as_str() {
                t if t.starts_with("resize_") => ", { repeating = true }",
                "volume_up" | "volume_down" | "light_up" | "light_down" => ", { repeating = true, locked = true }",
                "mic" => ", { locked = true }",
                _ => "",
            };
            o += &format!("add({}, {}, {}{opts})\n", lua_str(keys), lua_str(target), run(&c));
        }
    }
    o
}

/// Write the binds and put them in force. A chord of hyprland.lua we let go
/// of comes back by Hyprland reading it again.
pub fn apply() -> anyhow::Result<()> {
    let cfg = Config::load();
    let set = keys(&cfg);
    let had = over();
    // Ours by name as in our list; Super alone (the apps menu) besides.
    let ours = |k: &str| set.keys().map(String::as_str).chain([START]).find(|s| s.eq_ignore_ascii_case(k)).map(str::to_owned);
    let mut now: Vec<String> = had.iter().filter_map(|k| ours(k)).collect();
    let reload = now.len() < had.len();
    let me = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "pad-shell".into());
    let theirs: Vec<String> = foreign_now().into_iter().map(|f| f.0).collect();
    for k in &theirs {
        if let Some(o) = ours(k)
            && !now.contains(&o)
        {
            now.push(o);
        }
    }
    if now != had {
        save_over(&now)?;
    }
    let text = lua(&cfg, me.trim_end_matches(" (deleted)"), &now, &theirs);
    crate::parts::save("keys", &text);
    let ask = if reload { "reload".to_owned() } else { format!("eval {}", crate::parts::load("keys")) };
    let a = request_blocking(&ask)?;
    anyhow::ensure!(a.trim() == "ok", "{}", a.trim());
    Ok(())
}

// -------------------------------------------------------------- changing

fn save_pad(map: &BTreeMap<String, String>) -> anyhow::Result<()> {
    let t: toml_edit::InlineTable = map.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(v.as_str()))).collect();
    config::set("pad_keys", toml_edit::value(t))
}

fn table(map: &BTreeMap<String, String>) -> toml_edit::InlineTable {
    map.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(v.as_str()))).collect()
}

fn save_keys(map: &BTreeMap<String, String>) -> anyhow::Result<()> {
    config::set("hotkeys", toml_edit::value(table(map)))
}

fn save_scripts(all: &[Script]) -> anyhow::Result<()> {
    let list: toml_edit::Array = all
        .iter()
        .map(|s| {
            let mut t = toml_edit::InlineTable::new();
            t.insert("id", (s.id as i64).into());
            t.insert("name", s.name.as_str().into());
            t.insert("cmd", s.cmd.as_str().into());
            toml_edit::Value::InlineTable(t)
        })
        .collect();
    config::set("scripts", toml_edit::value(list))
}

/// The pad's buttons after `target` goes to `to` (None: to none of them).
fn moved(cfg: &Config, target: &str, to: Option<&str>) -> BTreeMap<String, String> {
    let mut map = cfg.pad_keys.clone();
    for (b, id, _) in PAD {
        let built_in = chord(b).and_then(act_id);
        if Some(id) == to {
            if built_in == Some(target) { map.remove(id) } else { map.insert(id.into(), target.into()) };
        } else if on_button(cfg, b, id) == target {
            map.insert(id.into(), "none".into());
        }
    }
    map
}

/// The target's own buttons as built in, taken back from whatever has them.
fn built_in_pad(target: &str) -> Vec<&'static str> {
    PAD.iter().filter(|(b, ..)| chord(*b).and_then(act_id) == Some(target)).map(|p| p.1).collect()
}

fn give_pad(cfg: &Config, target: &str, id: &str) -> anyhow::Result<()> {
    if id.starts_with("paddle") {
        let t = if target == "switcher" { "menu" } else { target };
        return config::set(id, toml_edit::value(t));
    }
    save_pad(&moved(cfg, target, Some(id)))
}

/// The user's chords after `target` gets this one (None: none).
fn rekeyed(cfg: &Config, target: &str, combo: Option<&str>) -> BTreeMap<String, String> {
    let mut map = cfg.hotkeys.clone();
    map.retain(|_, t| t != target);
    let own = key_set(cfg, target);
    // Its own again, with the others the set has for it.
    if let Some(c) = combo.filter(|c| own.contains(c)) {
        map.retain(|k, t| k != c && !(t == "none" && own.contains(&k.as_str())));
        return map;
    }
    // Another's by now, or the set's to let go of.
    for k in own {
        map.entry(k.to_owned()).or_insert_with(|| "none".into());
    }
    if let Some(c) = combo {
        map.insert(c.to_owned(), target.to_owned());
    }
    map
}

fn give_key(cfg: &Config, target: &str, combo: Option<&str>) -> anyhow::Result<()> {
    save_keys(&rekeyed(cfg, target, combo))?;
    apply()
}

/// Whose this chord is now ("pad:lb", "key:SUPER + N"), if another's.
fn taken(cfg: &Config, target: &str, what: &str) -> Option<String> {
    if let Some(id) = what.strip_prefix("pad:") {
        let has = if id.starts_with("paddle") { paddle(cfg, id) } else { on_button(cfg, PAD.iter().find(|p| p.1 == id)?.0, id) };
        return (!has.is_empty() && has != target).then(|| name(cfg, has));
    }
    let c = what.strip_prefix("key:")?;
    if let Some(t) = keys(cfg).get(c) {
        return (t != target).then(|| name(cfg, t));
    }
    if let Some((_, w, n)) = desks(cfg).into_iter().find(|d| d.0 == c) {
        return Some(if w == "desk" { format!("Стол {n}") } else { format!("Окно на стол {n}") });
    }
    let b = binds();
    let has = |users, from: &str| foreign(&b, users).into_iter().find(|f| f.0.eq_ignore_ascii_case(c)).map(|f| format!("{} (из {from})", f.1));
    has(true, "user/keys.lua").or_else(|| has(false, "hyprland.lua"))
}

// ----------------------------------------------------------------- pages

fn apps() -> &'static [crate::apps::App] {
    static ALL: std::sync::OnceLock<Vec<crate::apps::App>> = std::sync::OnceLock::new();
    ALL.get_or_init(crate::apps::all)
}

pub fn name(cfg: &Config, target: &str) -> String {
    if let Some(id) = target.strip_prefix("app:") {
        return apps().iter().find(|a| a.id == id).map_or_else(|| id.to_owned(), |a| a.name.clone());
    }
    if let Some(id) = target.strip_prefix("run:") {
        let s = cfg.scripts.iter().find(|s| s.id.to_string() == id);
        return s.map(|s| s.name.trim()).filter(|n| !n.is_empty()).map_or_else(|| format!("Скрипт {id}"), str::to_owned);
    }
    ACTS.iter().find(|a| a.0 == target).map_or(target, |a| a.3).to_owned()
}

fn pads_of(cfg: &Config, target: &str) -> Vec<String> {
    let mut out: Vec<String> = match target {
        "switcher" => vec!["Xbox".into()],
        "close" => vec!["Xbox + B (держать)".into()],
        _ => Vec::new(),
    };
    out.extend(PAD.iter().filter(|(b, id, _)| on_button(cfg, *b, id) == target).map(|p| pad_label(p.1)));
    out.extend(["paddle1", "paddle2"].iter().filter(|p| paddle(cfg, p) == target).map(|p| pad_label(p)));
    out
}

fn keys_of(cfg: &Config, target: &str) -> Vec<String> {
    let mut out: Vec<String> = if target == "start" { vec!["Super".into()] } else { Vec::new() };
    out.extend(keys(cfg).iter().filter(|(_, t)| *t == target).map(|(k, _)| combo_label(k)));
    out
}

fn link(cfg: &Config, target: &str) -> Value {
    let all = [pads_of(cfg, target), keys_of(cfg, target)].concat();
    json!({ "type": "link", "page": format!("hotkey:{target}"), "label": name(cfg, target),
            "value": if all.is_empty() { "—".to_owned() } else { all.join("  ·  ") } })
}

/// Is this page one of these?
pub fn ours(page: &str) -> bool {
    page == PAGE || page == SETS || page.starts_with(SET) || page == APPS || page == OWN || page.starts_with("hotkey:") || page.starts_with(GROUP)
}

pub fn page(l: &Lang, page: &str) -> Value {
    match page {
        APPS => apps_page(l),
        OWN => own_page(l),
        SETS => sets_page(l),
        crate::swipes::HOLD => crate::swipes::hold_page(l),
        _ if page.starts_with(SET) => set_page(l, &page[SET.len()..]),
        _ => match page.strip_prefix("hotkey:") {
            Some(t) => target_page(l, t, None),
            None => match page.strip_prefix(GROUP) {
                Some(g) => group_page(l, g),
                None => main_page(l),
            },
        },
    }
}

/// What the first page leads to: "hotkeys:shell", …
const GROUPS: [(&str, &str, &str); 5] =
    [("shell", "Shell", "Шелл"), ("windows", "Windows", "Окна"), ("desks", "Workspaces", "Рабочие столы"), ("apps", "Programs", "Приложения"), ("scripts", "Scripts", "Скрипты")];

/// Everything of a group that can have a chord.
fn group(cfg: &Config, of: &str) -> Vec<String> {
    let mut all: Vec<String> = ACTS.iter().filter(|a| a.1 == of).map(|a| a.0.to_owned()).collect();
    match of {
        "apps" => {
            let mut had: Vec<String> = cfg.hotkeys.values().chain(cfg.pad_keys.values()).chain([&cfg.paddle1, &cfg.paddle2]).filter(|t| t.starts_with("app:")).cloned().collect();
            had.sort_by_key(|t| name(cfg, t).to_lowercase());
            had.dedup();
            all.extend(had);
        }
        "scripts" => all.extend(cfg.scripts.iter().map(|s| format!("run:{}", s.id))),
        _ => {}
    }
    all
}

fn main_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let b = binds();
    let own = [foreign(&b, true), foreign(&b, false)].concat();
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "Choose an action and press its chord: Xbox and a button of the pad, a paddle, or keys.",
        "Выберите действие и нажмите для него сочетание: Xbox и кнопку геймпада, лепесток или клавиши.") })];
    let on = keysets::of(&cfg.keys_set);
    items.push(json!({ "type": "link", "page": SETS, "label": l.t("Set of keys", "Набор клавиш"), "value": l.t(on.en, on.ru),
        "hint": l.t("As in Windows, as in tiling managers, for the left hand", "Как в Windows, как в тайлинге, под левую руку") }));
    for (id, en, ru) in GROUPS {
        let all = group(&cfg, id);
        let set = all.iter().filter(|t| !pads_of(&cfg, t).is_empty() || !keys_of(&cfg, t).is_empty()).count();
        // A taste of what is in there.
        let some = all.iter().take(3).map(|t| name(&cfg, t)).collect::<Vec<_>>().join(", ");
        let hint = match (id, all.len()) {
            ("scripts", 0) => l.t("Commands of your own", "Свои команды").to_owned(),
            (_, n) if n > 3 => format!("{some}…"),
            _ => some,
        };
        items.push(json!({ "type": "link", "page": format!("{GROUP}{id}"), "label": l.t(en, ru), "hint": hint,
            "value": if all.is_empty() { String::new() } else { format!("{set} {} {}", l.t("of", "из"), all.len()) } }));
    }
    items.push(json!({ "type": "link", "page": crate::swipes::HOLD, "label": l.t("The mouse: hold and move", "Мышь: зажать и вести"),
        "hint": l.t("The button the canvas goes with, and another one in games", "Кнопка, за которой едет холст, и другая для игр") }));
    if !own.is_empty() {
        items.push(json!({ "type": "link", "page": OWN, "label": l.t("Chords of your own", "Сочетания из ваших файлов"), "value": own.len().to_string() }));
    }
    json!({ "title": l.t("Hotkeys", "Горячие клавиши"), "items": items })
}

fn sets_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "A set changes the keyboard's chords of the shell all at once. Those you gave yourself stay. Open one to see what it changes.",
        "Набор меняет сразу все сочетания шелла на клавиатуре. Назначенные вами остаются. Откройте набор, чтобы увидеть, что изменится.") })];
    for s in &keysets::ALL {
        items.push(json!({ "type": "link", "page": format!("{SET}{}", s.id), "label": l.t(s.en, s.ru), "hint": l.t(s.hint_en, s.hint_ru),
            "value": if s.id == keysets::of(&cfg.keys_set).id { l.t("on", "включён") } else { "" } }));
    }
    json!({ "title": l.t("Set of keys", "Набор клавиш"), "items": items })
}

/// All the actions' ids, in the groups' order.
fn everything(cfg: &Config) -> Vec<String> {
    GROUPS.iter().flat_map(|g| group(cfg, g.0)).collect()
}

/// The chords in lines, one for an action: what it does, all its chords.
fn told(cfg: &Config) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = keys(cfg).into_iter().filter(|(k, _)| !k.starts_with("XF86")).collect();
    // A set's own order: its first chord goes first.
    let order: Vec<&str> = keysets::chords(&cfg.keys_set).into_iter().map(|c| c.0).collect();
    all.sort_by_key(|(k, _)| order.iter().position(|o| o == k).unwrap_or(usize::MAX));
    let mut out = vec![(name(cfg, "start").split(" (").next().unwrap_or_default().to_owned(), "Super".to_owned())];
    let send = keysets::of(&cfg.keys_set).send;
    let desks = cfg.keys_send.then(|| ("Окно на рабочий стол".to_owned(), format!("{} + 1–9", combo_label(send))));
    for (what, chord) in in_rows(cfg, &everything(cfg), &all).into_iter().chain(desks) {
        match out.iter_mut().find(|o| o.0 == what) {
            Some(o) => o.1 += &format!("  ·  {chord}"),
            None => out.push((what, chord)),
        }
    }
    out
}

/// The settings with this set on.
fn with_set(cfg: &Config, id: &str) -> Config {
    let mut new = cfg.clone();
    new.hotkeys = keysets::switched(&cfg.hotkeys, &keysets::chords(&cfg.keys_set), &keysets::chords(id));
    new.keys_set = keysets::of(id).id.into();
    new
}

/// What a set changes: action, chord now, chord then.
fn changes(cfg: &Config, id: &str) -> Vec<(String, String, String)> {
    let (now, then) = (told(cfg), told(&with_set(cfg, id)));
    let row = |v: &[(String, String)], w: &str| v.iter().find(|x| x.0 == w).map(|x| x.1.clone());
    // One line for the four ways there may be four, or two, here.
    let kinds = ["focus", "move", "resize"].map(|k| (ways_words(k), ["left", "right", "up", "down"].map(|d| name(cfg, &format!("{k}_{d}")))));
    let of = |v: &[(String, String)], w: &str| {
        let other = || match kinds.iter().find(|k| k.0 == w) {
            Some((_, each)) => Some(each.iter().filter_map(|n| row(v, n)).collect::<Vec<_>>().join("  ·  ")).filter(|x| !x.is_empty()),
            None => kinds.iter().find(|k| k.1.iter().any(|n| n == w)).and_then(|k| row(v, k.0)),
        };
        row(v, w).or_else(other).unwrap_or_else(|| "не назначено".to_owned())
    };
    let mut all: Vec<&String> = then.iter().map(|x| &x.0).collect();
    all.extend(now.iter().map(|x| &x.0).filter(|w| !then.iter().any(|t| t.0 == **w)));
    all.into_iter().map(|w| (w.clone(), of(&now, w), of(&then, w))).filter(|x| x.1 != x.2).collect()
}

fn set_page(l: &Lang, id: &str) -> Value {
    let cfg = Config::load();
    let s = keysets::of(id);
    let mut items = vec![json!({ "type": "text", "text": l.t(s.hint_en, s.hint_ru) })];
    let info = |a: &str, b: &str| json!({ "type": "info", "label": a, "value": b });
    if keysets::of(&cfg.keys_set).id == s.id {
        items.push(json!({ "type": "header", "text": l.t("On now", "Включён сейчас") }));
        items.extend(told(&cfg).iter().map(|(a, b)| info(a, b)));
    } else {
        items.push(json!({ "type": "button", "id": "set_on", "label": l.t("Use this set", "Перейти на этот набор"), "text": l.t("Turn on", "Включить") }));
        items.push(json!({ "type": "header", "text": l.t("What changes", "Что изменится") }));
        items.extend(changes(&cfg, id).iter().map(|(a, b, c)| json!({ "type": "info", "label": a, "value": c, "hint": format!("{} {b}", l.t("Now:", "Сейчас:")) })));
    }
    let own: Vec<_> = cfg.hotkeys.iter().filter(|(_, t)| *t != "none").collect();
    if !own.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("Given by you, these stay", "Назначены вами, остаются") }));
        items.extend(own.into_iter().map(|(k, t)| info(&name(&cfg, t), &combo_label(k))));
    }
    json!({ "title": l.t(s.en, s.ru), "items": items })
}

fn take_set(cfg: &Config, id: &str) -> anyhow::Result<()> {
    let new = with_set(cfg, id);
    config::set_all([("keys_set".to_owned(), toml_edit::value(new.keys_set.as_str())), ("hotkeys".to_owned(), toml_edit::value(table(&new.hotkeys)))])?;
    apply()
}

fn group_page(l: &Lang, id: &str) -> Value {
    let Some((_, en, ru)) = GROUPS.iter().find(|g| g.0 == id) else { return main_page(l) };
    let cfg = Config::load();
    let mut items = Vec::new();
    if id == "desks" {
        let own = foreign_now();
        items.push(json!({ "type": "toggle", "id": "keys_desks", "label": l.t("Super + 1–9: to the workspace", "Super + 1–9: на рабочий стол"), "value": cfg.keys_desks,
            "hint": if own.iter().any(|f| f.0 == "SUPER + 1") { l.t("Set in hyprland.lua already: those work", "Уже заданы в hyprland.lua: работают они") } else { "" } }));
        items.push(json!({ "type": "toggle", "id": "keys_send", "label": format!("{} + 1–9: {}", combo_label(keysets::of(&cfg.keys_set).send), l.t("the window there", "окно на рабочий стол")), "value": cfg.keys_send,
            "hint": l.t("The window in focus goes, you stay", "Окно в фокусе уходит туда, вы остаётесь") }));
    }
    items.extend(group(&cfg, id).iter().map(|t| link(&cfg, t)));
    match id {
        "apps" => items.push(json!({ "type": "link", "page": APPS, "label": l.t("Add a program", "Добавить приложение"), "value": "" })),
        "scripts" => items.push(json!({ "type": "button", "id": "add_script", "label": l.t("A command of your own", "Своя команда"), "text": l.t("Add", "Добавить") })),
        _ => {}
    }
    json!({ "title": l.t(en, ru), "items": items })
}

fn own_page(l: &Lang) -> Value {
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "Set in Hyprland's config, the shell leaves these files alone. pad-shell/user/keys.lua wins over the shell; to a chord of hyprland.lua the shell's own is preferred.",
        "Заданы в конфиге Hyprland, эти файлы шелл не меняет. Сочетания из pad-shell/user/keys.lua важнее назначенных в шелле, а сочетаниям из hyprland.lua шелл предпочитает свои.") })];
    let b = binds();
    for (users, from) in [(true, "user/keys.lua"), (false, "hyprland.lua")] {
        let all = foreign(&b, users);
        if !all.is_empty() {
            items.push(json!({ "type": "header", "text": from }));
        }
        items.extend(all.into_iter().map(|(k, what)| json!({ "type": "info", "label": combo_label(&k), "value": what })));
    }
    json!({ "title": l.t("Chords of your own", "Сочетания из ваших файлов"), "items": items })
}

fn apps_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let all = apps();
    let mut items = vec![json!({ "type": "header", "text": l.t("Used most", "Часто используемые") })];
    let entry = |a: &crate::apps::App| link(&cfg, &format!("app:{}", a.id));
    items.extend(crate::apps::top(all, &crate::apps::counts(), &[], 6).into_iter().map(|i| entry(&all[i])));
    for (kind, ru) in crate::apps::KINDS {
        let mut of = all.iter().filter(|a| a.kind == kind).peekable();
        if of.peek().is_some() {
            items.push(json!({ "type": "header", "text": ru }));
            items.extend(of.map(entry));
        }
    }
    // The same program twice: only the first is kept, or a key would be two lines'.
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| i["type"] != "link" || seen.insert(i["page"].to_string()));
    json!({ "title": l.t("Add a program", "Добавить приложение"), "items": items })
}

/// One thing's chords; `ask`: a chord pressed that is another's, and whose.
fn target_page(l: &Lang, target: &str, ask: Option<(&str, &str)>) -> Value {
    let cfg = Config::load();
    let mut items = Vec::new();
    if let Some((what, whose)) = ask {
        let label = what.strip_prefix("key:").map(combo_label).or(what.strip_prefix("pad:").map(pad_label)).unwrap_or_default();
        items.push(json!({ "type": "text", "text": format!("{label}: {} «{whose}».", l.t("taken by", "уже занято —")) }));
        items.push(json!({ "type": "button", "id": format!("take:{what}"), "label": l.t("Give it here all the same?", "Всё равно назначить сюда?"), "text": l.t("Replace", "Заменить") }));
    }
    let (pads, chords) = (pads_of(&cfg, target), keys_of(&cfg, target));
    let words = |v: &[String]| if v.is_empty() { l.t("not set", "не назначено").to_owned() } else { v.join("  ·  ") };
    let hint = l.t("Press to set", "Нажмите, чтобы назначить");
    items.push(json!({ "type": "hotkey", "id": "pad", "label": l.t("Pad", "Геймпад"), "value": words(&pads), "hint": hint }));
    items.push(json!({ "type": "hotkey", "id": "key", "label": l.t("Keyboard", "Клавиатура"), "value": words(&chords), "hint": hint }));
    if let Some(id) = target.strip_prefix("run:") {
        let Some(s) = cfg.scripts.iter().find(|s| s.id.to_string() == id) else {
            return json!({ "title": l.t("Script", "Скрипт"), "items": [{ "type": "text", "text": l.t("Deleted.", "Удалён.") }] });
        };
        items.push(json!({ "type": "header", "text": l.t("What it runs", "Что запускается") }));
        items.push(json!({ "type": "input", "id": "name", "label": l.t("Name", "Название"), "value": s.name }));
        items.push(json!({ "type": "input", "id": "cmd", "label": l.t("Command", "Команда"), "value": s.cmd,
            "hint": l.t("As in a terminal: a program, a path to a script", "Как в терминале: программа или путь к скрипту") }));
        items.push(json!({ "type": "button", "id": "test", "label": l.t("Try it", "Проверить"), "text": l.t("Run", "Запустить"), "disabled": s.cmd.trim().is_empty() }));
        items.push(json!({ "type": "button", "id": "delete", "label": l.t("Delete the script", "Удалить скрипт"), "text": l.t("Delete", "Удалить"), "danger": true }));
    }
    let own_pad = PAD.iter().any(|(b, id, _)| on_button(&cfg, *b, id) == target) || ["paddle1", "paddle2"].iter().any(|p| paddle(&cfg, p) == target);
    if target == "terminal" {
        let all = terminals();
        let auto = format!("{} ({})", l.t("Automatic", "Автоматически"), all.first().unwrap_or(&"—"));
        let mut options = vec![json!({ "value": "", "label": auto })];
        options.extend(all.iter().map(|t| json!({ "value": t, "label": t })));
        items.push(json!({ "type": "choice", "id": "terminal", "label": l.t("Which one", "Какой"), "value": cfg.terminal, "options": options }));
    }
    let own_key = keys(&cfg).values().any(|t| t == target);
    if own_pad || own_key {
        items.push(json!({ "type": "header", "text": l.t("Take off", "Убрать") }));
    }
    if own_pad {
        items.push(json!({ "type": "button", "id": "clear_pad", "label": l.t("Pad", "Геймпад"), "text": l.t("Take off", "Убрать") }));
    }
    if own_key {
        items.push(json!({ "type": "button", "id": "clear_key", "label": l.t("Keyboard", "Клавиатура"), "text": l.t("Take off", "Убрать") }));
    }
    let built_in = built_in_pad(target);
    if built_in.iter().any(|id| cfg.pad_keys.contains_key(*id)) {
        let label = built_in.iter().map(|b| pad_label(b)).collect::<Vec<_>>().join(", ");
        items.push(json!({ "type": "button", "id": "default", "label": format!("{} {label}", l.t("As built in:", "Как было:")), "text": l.t("Bring back", "Вернуть") }));
    }
    if let Some(k) = key_set(&cfg, target).into_iter().next().filter(|k| keys(&cfg).get(*k).is_none_or(|t| t != target)) {
        items.push(json!({ "type": "button", "id": "default_key", "label": format!("{} {}", l.t("As built in:", "Как было:"), combo_label(k)), "text": l.t("Bring back", "Вернуть") }));
    }
    json!({ "title": name(&cfg, target), "items": items })
}

fn done(r: anyhow::Result<()>, then: impl FnOnce() -> Value) -> Value {
    match r {
        Ok(()) => then(),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

pub fn set(l: &Lang, page: &str, id: &str, v: &Value) -> Value {
    if matches!(id, "keys_desks" | "keys_send") {
        return done(config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))).and_then(|_| apply()), || json!({}));
    }
    if page == crate::swipes::HOLD {
        return done(crate::swipes::set_hold(id, v.as_str().unwrap_or_default()), || crate::swipes::hold_page(l));
    }
    let Some(target) = page.strip_prefix("hotkey:") else { return json!({}) };
    let text = v.as_str().unwrap_or_default();
    let cfg = Config::load();
    match id {
        "terminal" => done(config::set(id, toml_edit::value(text)), || target_page(l, target, None)),
        "name" | "cmd" => {
            let mut all = cfg.scripts;
            for s in all.iter_mut().filter(|s| Some(s.id.to_string().as_str()) == target.strip_prefix("run:")) {
                *(if id == "name" { &mut s.name } else { &mut s.cmd }) = text.trim().to_owned();
            }
            done(save_scripts(&all).and_then(|_| apply()), || target_page(l, target, None))
        }
        _ => match taken(&cfg, target, text) {
            Some(whose) => {
                let mut p = target_page(l, target, Some((text, &whose)));
                p["focus"] = json!(format!("take:{text}"));
                p
            }
            None => done(give(&cfg, target, text), || target_page(l, target, None)),
        },
    }
}

fn give(cfg: &Config, target: &str, what: &str) -> anyhow::Result<()> {
    match (what.strip_prefix("pad:"), what.strip_prefix("key:")) {
        (Some(id), _) => give_pad(cfg, target, id),
        (_, Some(c)) => give_key(cfg, target, Some(c)),
        _ => Ok(()),
    }
}

pub fn press(l: &Lang, page: &str, id: &str) -> Value {
    let cfg = Config::load();
    if id == "add_script" {
        let mut all = cfg.scripts;
        let n = all.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        all.push(Script { id: n, ..Default::default() });
        return done(save_scripts(&all), || json!({ "open": format!("hotkey:run:{n}") }));
    }
    if id == "set_on" && let Some(set) = page.strip_prefix(SET) {
        return done(take_set(&cfg, set), || set_page(l, set));
    }
    let Some(target) = page.strip_prefix("hotkey:") else { return json!({}) };
    let again = || target_page(l, target, None);
    match id {
        "clear_key" => done(give_key(&cfg, target, None), again),
        "default_key" => done(give_key(&cfg, target, key_set(&cfg, target).first().copied()), again),
        "clear_pad" => done(clear_pad(&cfg, target), again),
        "default" => {
            let mut map = cfg.pad_keys.clone();
            built_in_pad(target).iter().for_each(|b| {
                map.remove(*b);
            });
            done(save_pad(&map), again)
        }
        "test" => match command(&cfg, target) {
            Some(c) => done(run(&c), || json!({ "toast": "Запущено" })),
            None => json!({ "error": "Команда пустая" }),
        },
        "delete" => {
            let r = give_key(&cfg, target, None).and_then(|_| clear_pad(&cfg, target)).and_then(|_| {
                let all: Vec<Script> = cfg.scripts.iter().filter(|s| format!("run:{}", s.id) != target).cloned().collect();
                save_scripts(&all)
            });
            done(r, || json!({ "back": true }))
        }
        _ => match id.strip_prefix("take:") {
            Some(what) => done(give(&cfg, target, what), again),
            None => json!({}),
        },
    }
}

fn clear_pad(cfg: &Config, target: &str) -> anyhow::Result<()> {
    for p in ["paddle1", "paddle2"] {
        if paddle(cfg, p) == target {
            config::set(p, toml_edit::value("none"))?;
        }
    }
    save_pad(&moved(cfg, target, None))
}

/// Through Hyprland: its environment, its rules for windows.
pub fn run(cmd: &str) -> anyhow::Result<()> {
    let a = request_blocking(&format!("dispatch hl.dsp.exec_cmd({})", lua_str(cmd)))?;
    anyhow::ensure!(a.trim() == "ok", "{}", a.trim());
    Ok(())
}

/// While a chord is being pressed for us Hyprland's own do nothing. It lets
/// go by itself, should we not.
pub fn catching(on: bool) {
    let lua = if on {
        "if not PS_CATCH then PS_CATCH = true; hl.define_submap(\"pad-shell-catch\", function() hl.bind(\"SUPER + CTRL + ALT + SHIFT + F12\", hl.dsp.submap(\"reset\")) end) end; \
         hl.dispatch(hl.dsp.submap(\"pad-shell-catch\")); \
         if PS_CATCH_T then PS_CATCH_T:set_enabled(false) end; \
         PS_CATCH_T = hl.timer(function() hl.dispatch(hl.dsp.submap(\"reset\")) end, { timeout = 15000, type = \"oneshot\" })"
    } else {
        "if PS_CATCH_T then PS_CATCH_T:set_enabled(false) end; hl.dispatch(hl.dsp.submap(\"reset\"))"
    };
    match request_blocking(&format!("eval {lua}")) {
        Ok(a) if a.trim() == "ok" => {}
        Ok(a) => log::warn!("hotkeys: {}", a.trim()),
        Err(e) => log::warn!("hotkeys: {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_a_glance() {
        let b = |m: u64, k: &str, d: &str| json!({ "submap": "", "modmask": m, "key": k, "description": d, "dispatcher": "HL.Dispatcher(exec_cmd)" });
        let all = json!([
            b(64, "SUPER_L", "pad-shell: start"), b(64, "Q", "pad-shell: close"), b(0, "XF86AudioPlay", "pad-shell: play"),
            b(64, "left", "pad-shell: focus_left"), b(64, "right", "pad-shell: focus_right"), b(64, "up", "pad-shell: focus_up"), b(64, "down", "pad-shell: focus_down"),
            b(64, "1", "pad-shell: desk:1"), b(64, "9", "pad-shell: desk:9"), b(64, "C", "user: Editor"),
        ]);
        let s = sections(&Config::default(), &all);
        let row = |t: &str, w: &str| s.iter().find(|x| x.title == t).and_then(|x| x.rows.iter().find(|r| r.1 == w)).map(|r| r.0.join("+"));
        assert_eq!(row("Окна", "Закрыть окно").as_deref(), Some("Super+Q"));
        assert_eq!(row("Окна", "К окну в эту сторону").as_deref(), Some("Super+← ↑ ↓ →"));
        assert_eq!(row("Рабочие столы", "На рабочий стол").as_deref(), Some("Super+1 – 9"));
        assert_eq!(row("Ваши: user/keys.lua", "Editor").as_deref(), Some("Super+C"));
        assert_eq!(s.iter().map(|x| x.rows.len()).sum::<usize>(), 5);
    }

    #[test]
    fn combos() {
        assert_eq!(combo(&[125, 56], 49).as_deref(), Ok("SUPER + ALT + N"));
        assert_eq!(combo(&[54, 126], 2).as_deref(), Ok("SUPER + SHIFT + 1"));
        assert_eq!(combo(&[], 67).as_deref(), Ok("F9"));
        assert!(combo(&[], 33).is_err() && combo(&[42], 33).is_err());
        assert!(combo(&[125], 999).is_err());
        assert_eq!(combo_label("SUPER + CTRL + Left"), "Super + Ctrl + ←");
        // Every name once.
        let mut names: Vec<_> = KEYS.iter().map(|k| k.1).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), KEYS.len());
    }

    #[test]
    fn a_button_has_one_thing_and_a_thing_moves() {
        let mut cfg = Config::default();
        assert_eq!(pads_of(&cfg, "fullscreen"), ["Xbox + A"]);
        // Onto a button of another's: that one has none then.
        cfg.pad_keys = moved(&cfg, "fullscreen", Some("y"));
        assert_eq!(pads_of(&cfg, "fullscreen"), ["Xbox + Y"]);
        assert!(pads_of(&cfg, "keyboard").is_empty());
        assert_eq!(taken(&cfg, "lock", "pad:y").as_deref(), Some("На весь экран"));
        assert_eq!(taken(&cfg, "lock", "pad:a"), None);
        let p = pad(&cfg);
        assert_eq!((p[&Btn::Y], p[&Btn::A]), (Some(Action::Fullscreen), None));
        // Back where it was: nothing to remember of that button.
        cfg.pad_keys = moved(&cfg, "fullscreen", Some("a"));
        assert!(!cfg.pad_keys.contains_key("a"));
        cfg.pad_keys = moved(&cfg, "run:1", Some("l3"));
        assert_eq!(pad(&cfg)[&Btn::L3], Some(Action::Open("run:1")));
    }

    #[test]
    fn chords_from_the_start() {
        let mut cfg = Config::default();
        assert_eq!(keys_of(&cfg, "close"), ["Super + Q"]);
        // Moved, the old chord is free; brought back, nothing to remember.
        cfg.hotkeys = rekeyed(&cfg, "close", Some("SUPER + F4"));
        assert_eq!(keys_of(&cfg, "close"), ["Super + F4"]);
        assert!(!keys(&cfg).contains_key("SUPER + Q"));
        cfg.hotkeys = rekeyed(&cfg, "screen_off", Some("SUPER + Q"));
        cfg.hotkeys = rekeyed(&cfg, "close", None);
        assert_eq!((keys_of(&cfg, "screen_off"), keys_of(&cfg, "close").len()), (vec!["Super + Q".to_owned()], 0));
        cfg.hotkeys = rekeyed(&cfg, "close", Some("SUPER + Q"));
        assert!(cfg.hotkeys.is_empty());
    }

    #[test]
    fn sets() {
        for s in &keysets::ALL {
            let all = keysets::chords(s.id);
            for (i, (k, t)) in all.iter().enumerate() {
                assert!(action(t).is_some(), "{}: {t}", s.id);
                let (mods, key) = k.rsplit_once(" + ").unwrap_or(("", k));
                assert!(key.starts_with("XF86") || KEYS.iter().any(|x| x.1.eq_ignore_ascii_case(key)), "{}: {k}", s.id);
                assert!(mods.split(" + ").all(|m| m.is_empty() || MODS.iter().any(|x| x.0 == m)), "{}: {k}", s.id);
                // Written as the settings write them, or giving one away misses it.
                let order: Vec<_> = MODS.iter().map(|m| m.0).filter(|m| mods.split(" + ").any(|x| x == *m)).collect();
                assert_eq!(order.join(" + "), mods, "{}: {k}", s.id);
                assert!(!all[..i].iter().any(|x| x.0.eq_ignore_ascii_case(k)), "{}: {k} twice", s.id);
            }
            // Nobody is left without these.
            for t in ["switcher", "close", "help", "settings", "panel", "power", "lock", "terminal", "maximize", "layout", "focus_left", "ws_next", "screenshot", "home"] {
                assert!(all.iter().any(|x| x.1 == t), "{}: no {t}", s.id);
            }
        }
        let mut cfg = Config::default();
        cfg.hotkeys = rekeyed(&cfg, "browser", Some("SUPER + Z"));
        let win = with_set(&cfg, "windows");
        assert_eq!((keys_of(&win, "close"), keys_of(&win, "browser")), (vec!["Alt + F4".to_owned()], vec!["Super + Z".to_owned()]));
        let row = changes(&cfg, "windows").into_iter().find(|c| c.0 == "Закрыть окно");
        assert_eq!(row, Some(("Закрыть окно".into(), "Super + Q".into(), "Alt + F4".into())));
        assert!(changes(&cfg, "").is_empty());
        // Four in one line now, two then.
        let left = changes(&cfg, "windows").into_iter().find(|c| c.0 == "Окно на место левее");
        assert_eq!(left.map(|c| (c.1, c.2)), Some(("Super + Shift + ← ↑ ↓ →".into(), "Super + ←".into())));
        let tiling = with_set(&win, "tiling");
        assert_eq!(told(&tiling).iter().find(|t| t.0 == "К окну в эту сторону").map(|t| t.1.as_str()), Some("Super + H J K L  ·  Super + ← ↑ ↓ →"));
        // There and back: as it was.
        assert_eq!(with_set(&tiling, "").hotkeys, cfg.hotkeys);
    }

    #[test]
    fn every_action_is_found_by_its_id() {
        for a in ACTS {
            assert_eq!(action(a.0), Some(a.4));
            assert_eq!(act_id(a.4), Some(a.0));
        }
        assert_eq!(action("menu"), Some(Action::Menu));
        assert_eq!(action("none"), None);
    }

    #[test]
    fn binds_of_others() {
        let b = json!([
            { "submap": "", "modmask": 64, "key": "Q", "description": "", "dispatcher": "HL.Dispatcher(exec_cmd)" },
            { "submap": "", "modmask": 65, "key": "1", "description": "", "dispatcher": "HL.Dispatcher(move)" },
            { "submap": "", "modmask": 64, "key": "N", "description": "pad-shell: panel", "dispatcher": "HL.Dispatcher(exec_cmd)" },
            { "submap": "", "modmask": 64, "key": "mouse:272", "description": "", "dispatcher": "HL.Dispatcher(drag)" },
            { "submap": "x", "modmask": 64, "key": "A", "description": "", "dispatcher": "HL.Dispatcher(drag)" },
        ]);
        let f = foreign(&b, false);
        assert_eq!(f.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["SUPER + Q", "SUPER + SHIFT + 1"]);
    }

    #[test]
    fn the_lua() {
        let mut cfg = Config::default();
        cfg.scripts = vec![Script { id: 1, name: "x".into(), cmd: "echo \"hi\"".into() }, Script { id: 2, ..Default::default() }];
        for (k, t) in [("SUPER + 2", "panel"), ("SUPER + G", "run:1"), ("SUPER + H", "run:2")] {
            cfg.hotkeys.insert(k.into(), t.into());
        }
        let t = lua(&cfg, "/bin/ps", &["SUPER + G".into()], &["SUPER + 1".into()]);
        assert!(t.contains("free(\"SUPER + G\")"));
        assert!(t.contains("add(\"SUPER + G\", \"run:1\", hl.dsp.exec_cmd(\"echo \\\"hi\\\"\"))"));
        assert!(t.contains("add(\"SUPER + 2\", \"panel\", hl.dsp.exec_cmd(\"/bin/ps do panel\"))"));
        // Theirs stays theirs, ours is the desk's no more, an empty one is none.
        assert!(!t.contains("\"desk:1\"") && !t.contains("\"desk:2\"") && t.contains("\"desk:3\"") && !t.contains("run:2"));
        assert!(t.contains("add(\"SUPER + ALT + 1\", \"send:1\", hl.dsp.window.move({ workspace = 1, follow = false }))"));
    }
}
