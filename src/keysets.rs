//! Whole sets of the keyboard's chords to choose from (Hotkeys → Set of
//! keys). The user's own chords lie over the set and outlive its change.

use std::collections::BTreeMap;

type Chords = &'static [(&'static str, &'static str)];

pub struct Set {
    pub id: &'static str,
    pub en: &'static str,
    pub ru: &'static str,
    pub hint_en: &'static str,
    pub hint_ru: &'static str,
    /// With a digit: the window to that workspace.
    pub send: &'static str,
    keys: Chords,
}

/// In every set.
const COMMON: Chords = &[
    ("SUPER + Tab", "switcher"),
    ("SUPER + SPACE", "layout"),
    ("SUPER + grave", "help"),
    ("SUPER + ALT + P", "profile"),
    ("SUPER + ALT + R", "record"),
    ("SUPER + ALT + C", "canvas_mode"),
    ("Print", "screenshot"),
    ("ALT + Tab", "last_window"),
    ("SUPER + ALT + left", "resize_left"),
    ("SUPER + ALT + right", "resize_right"),
    ("SUPER + ALT + up", "resize_up"),
    ("SUPER + ALT + down", "resize_down"),
    ("SUPER + CTRL + left", "ws_prev"),
    ("SUPER + CTRL + right", "ws_next"),
    ("SUPER + CTRL + SHIFT + left", "move_prev"),
    ("SUPER + CTRL + SHIFT + right", "move_next"),
    ("XF86AudioPlay", "play"),
    ("XF86AudioNext", "track_next"),
    ("XF86AudioPrev", "track_prev"),
    ("XF86AudioMicMute", "mic"),
    ("XF86MonBrightnessUp", "light_up"),
    ("XF86MonBrightnessDown", "light_down"),
];

/// Where the whole desktop is the shell's: a config of the user's own has
/// these its own way.
const DESKTOP: Chords = &[("XF86AudioRaiseVolume", "volume_up"), ("XF86AudioLowerVolume", "volume_down")];
/// The same, of our first set only: the others are asked for by the user.
const DESKTOP_OWN: Chords = 
    &[("SUPER + E", "files"), ("SUPER + V", "float"), ("SUPER + F", "fullscreen"), ("SUPER + D", "show_desktop")];

const ARROWS: Chords = &[
    ("SUPER + left", "focus_left"),
    ("SUPER + right", "focus_right"),
    ("SUPER + up", "focus_up"),
    ("SUPER + down", "focus_down"),
    ("SUPER + SHIFT + left", "move_left"),
    ("SUPER + SHIFT + right", "move_right"),
    ("SUPER + SHIFT + up", "move_up"),
    ("SUPER + SHIFT + down", "move_down"),
];

const OWN: Chords = &[
    ("SUPER + A", "panel"),
    ("SUPER + N", "notes"),
    ("SUPER + B", "dock"),
    ("SUPER + H", "home"),
    ("SUPER + I", "settings"),
    ("SUPER + X", "power"),
    ("SUPER + L", "lock"),
    ("SUPER + Q", "close"),
    ("SUPER + M", "maximize"),
    ("SUPER + O", "other_monitor"),
    ("SUPER + SHIFT + O", "send_monitor"),
    ("SUPER + ALT + T", "terminal"),
    ("SUPER + W", "browser"),
    ("SUPER + S", "hidden"),
    ("SUPER + ALT + S", "hide"),
    ("SUPER + G", "hud"),
];

const WINDOWS: Chords = &[
    ("ALT + F4", "close"),
    ("SUPER + D", "show_desktop"),
    ("SUPER + E", "files"),
    ("SUPER + I", "settings"),
    ("SUPER + L", "lock"),
    ("SUPER + A", "panel"),
    ("SUPER + N", "notes"),
    ("SUPER + S", "start"),
    ("SUPER + R", "start"),
    ("SUPER + X", "power"),
    ("SUPER + G", "hud"),
    ("SUPER + T", "dock"),
    ("SUPER + SHIFT + S", "screenshot"),
    ("CTRL + SHIFT + Escape", "load"),
    ("SUPER + left", "move_left"),
    ("SUPER + right", "move_right"),
    ("SUPER + up", "maximize"),
    ("SUPER + down", "hide"),
    ("SUPER + SHIFT + left", "send_monitor"),
    ("SUPER + SHIFT + right", "send_monitor"),
    ("SUPER + CTRL + ALT + left", "focus_left"),
    ("SUPER + CTRL + ALT + right", "focus_right"),
    ("SUPER + CTRL + ALT + up", "focus_up"),
    ("SUPER + CTRL + ALT + down", "focus_down"),
    ("SUPER + O", "other_monitor"),
    ("SUPER + H", "home"),
    ("SUPER + F", "fullscreen"),
    ("SUPER + ALT + F", "float"),
    ("SUPER + ALT + S", "hidden"),
    ("SUPER + ALT + T", "terminal"),
    ("SUPER + W", "browser"),
];

const TILING: Chords = &[
    ("SUPER + H", "focus_left"),
    ("SUPER + L", "focus_right"),
    ("SUPER + K", "focus_up"),
    ("SUPER + J", "focus_down"),
    ("SUPER + SHIFT + H", "move_left"),
    ("SUPER + SHIFT + L", "move_right"),
    ("SUPER + SHIFT + K", "move_up"),
    ("SUPER + SHIFT + J", "move_down"),
    ("SUPER + CTRL + H", "resize_left"),
    ("SUPER + CTRL + L", "resize_right"),
    ("SUPER + CTRL + K", "resize_up"),
    ("SUPER + CTRL + J", "resize_down"),
    ("SUPER + Return", "terminal"),
    ("SUPER + D", "start"),
    ("SUPER + Q", "close"),
    ("SUPER + SHIFT + Q", "close"),
    ("SUPER + F", "fullscreen"),
    ("SUPER + M", "maximize"),
    ("SUPER + V", "float"),
    ("SUPER + bracketleft", "ws_prev"),
    ("SUPER + bracketright", "ws_next"),
    ("SUPER + SHIFT + bracketleft", "move_prev"),
    ("SUPER + SHIFT + bracketright", "move_next"),
    ("SUPER + S", "hidden"),
    ("SUPER + SHIFT + S", "hide"),
    ("SUPER + O", "other_monitor"),
    ("SUPER + SHIFT + O", "send_monitor"),
    ("SUPER + A", "panel"),
    ("SUPER + N", "notes"),
    ("SUPER + B", "dock"),
    ("SUPER + I", "settings"),
    ("SUPER + X", "power"),
    ("SUPER + ALT + L", "lock"),
    ("SUPER + ALT + H", "home"),
    ("SUPER + E", "files"),
    ("SUPER + W", "browser"),
    ("SUPER + G", "hud"),
];

const LEFT: Chords = &[
    ("SUPER + Q", "close"),
    ("SUPER + W", "maximize"),
    ("SUPER + E", "files"),
    ("SUPER + R", "dock"),
    ("SUPER + T", "terminal"),
    ("SUPER + A", "ws_prev"),
    ("SUPER + D", "ws_next"),
    ("SUPER + SHIFT + A", "move_prev"),
    ("SUPER + SHIFT + D", "move_next"),
    ("SUPER + S", "hidden"),
    ("SUPER + SHIFT + S", "hide"),
    ("SUPER + F", "fullscreen"),
    ("SUPER + V", "float"),
    ("SUPER + G", "home"),
    ("SUPER + SHIFT + G", "hud"),
    ("SUPER + Z", "other_monitor"),
    ("SUPER + SHIFT + Z", "send_monitor"),
    ("SUPER + X", "notes"),
    ("SUPER + C", "panel"),
    ("SUPER + SHIFT + C", "screenshot"),
    ("SUPER + SHIFT + R", "settings"),
    ("SUPER + B", "browser"),
    ("SUPER + SHIFT + F", "show_desktop"),
    ("SUPER + Escape", "lock"),
    ("SUPER + SHIFT + Escape", "power"),
    ("SUPER + ALT + A", "focus_left"),
    ("SUPER + ALT + D", "focus_right"),
    ("SUPER + ALT + W", "focus_up"),
    ("SUPER + ALT + S", "focus_down"),
    ("SUPER + CTRL + A", "move_left"),
    ("SUPER + CTRL + D", "move_right"),
    ("SUPER + CTRL + W", "move_up"),
    ("SUPER + CTRL + S", "move_down"),
];

#[rustfmt::skip]
pub const ALL: [Set; 4] = [
    Set { id: "", en: "Pad-shell's", ru: "Наш", hint_en: "The one from the start", hint_ru: "Тот, что стоит с начала", send: "SUPER + ALT", keys: OWN },
    Set { id: "windows", en: "As in Windows", ru: "Как в Windows", hint_en: "Alt + F4 closes, Super + D shows the desktop, Super + Shift + S takes a shot",
          hint_ru: "Alt + F4 закрывает, Super + D показывает стол, Super + Shift + S делает снимок", send: "SUPER + ALT", keys: WINDOWS },
    Set { id: "tiling", en: "Tiling", ru: "Тайлинг", hint_en: "Windows by H J K L, Super + Enter is the terminal, Super + Shift + a digit sends the window",
          hint_ru: "Окна по H J K L, Super + Enter открывает терминал, Super + Shift + цифра отправляет окно", send: "SUPER + SHIFT", keys: TILING },
    Set { id: "left", en: "Left hand", ru: "Левая рука", hint_en: "All that is used often lies beside Super: the right hand stays on the mouse",
          hint_ru: "Всё частое рядом с Super: правая рука остаётся на мыши", send: "SUPER + SHIFT", keys: LEFT },
];

/// By its id; a strange one is the first.
pub fn of(id: &str) -> &'static Set {
    const ALL_: &[Set] = &ALL;
    ALL_.iter().find(|s| s.id == id).unwrap_or(&ALL_[0])
}

/// All its chords and what they do.
pub fn chords(id: &str) -> Vec<(&'static str, &'static str)> {
    let set = of(id);
    let desktop = crate::parts::desktop();
    let mut out = set.keys.to_vec();
    if matches!(set.id, "" | "tiling" | "left") {
        out.extend(ARROWS);
    }
    if desktop {
        out.extend(DESKTOP);
        if set.id.is_empty() {
            out.extend(DESKTOP_OWN);
        }
    }
    out.extend(COMMON);
    out
}

/// The user's own chords ("none": the set's one taken off) after the set
/// under them changes. An action they gave a chord of their own, or none,
/// does not get the new set's.
pub fn switched(own: &BTreeMap<String, String>, old: &[(&str, &str)], new: &[(&str, &str)]) -> BTreeMap<String, String> {
    let gone = |t: &str| {
        let mut of = old.iter().filter(|o| o.1 == t).peekable();
        of.peek().is_some() && of.all(|o| own.contains_key(o.0))
    };
    let mut out: BTreeMap<String, String> = own.iter().filter(|(_, t)| *t != "none").map(|(k, t)| (k.clone(), t.clone())).collect();
    for (k, _) in new.iter().filter(|n| gone(n.1)) {
        out.entry((*k).to_owned()).or_insert_with(|| "none".into());
    }
    out
}
