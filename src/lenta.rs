//! The shell's settings: pages in JSON, as lenta's modules have them (see
//! its docs/modules.md), drawn by the control panel (src/panel.rs).
//!
//! In lenta itself the shell has only a tab on a game's page (src/native.rs):
//! lenta runs `pad-shell lenta-module` once per question, a JSON line in, a
//! JSON answer out. The shell puts the module in lenta's folder on start.

use crate::config::{self, BarSide, Config};
use crate::{bar, radial, tune};
use crate::hypr::Hypr;
use anyhow::Result;
use serde_json::{Value, json};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// The module's id: its folder name in lenta's modules folder.
const ID: &str = "pad-shell";

fn modules_dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    data.join("lenta/modules")
}

/// Put the module where lenta finds it: module.json and a link to this
/// program (lenta looks for `exec` in the module's folder first, and the
/// shell's folder may not be on the PATH lenta's host commands get).
pub fn install() {
    let dir = modules_dir().join(ID);
    let manifest = json!({
        "id": ID,
        "name": { "en": "Shell", "ru": "Шелл" },
        "description": { "en": "How a game runs under the shell: a tab on its page. The shell's settings are in its own panel", "ru": "Как игра идёт под шеллом: вкладка на её странице. Настройки шелла — в его собственной панели" },
        "version": env!("CARGO_PKG_VERSION"),
        "exec": ["./pad-shell", "lenta-module"],
        "icon": "settings",
        "pages": false,
        "show": "menu",
        "game": crate::native::hook()
    });
    let text = serde_json::to_string_pretty(&manifest).unwrap_or_default() + "\n";
    let res = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("module.json");
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            std::fs::write(&path, &text)?;
        }
        let link = dir.join("pad-shell");
        let exe = std::env::current_exe()?;
        if std::fs::read_link(&link).ok().as_deref() != Some(exe.as_path()) {
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&exe, &link)?;
        }
        Ok(())
    })();
    if let Err(e) = res {
        log::warn!("lenta module in {}: {e}", dir.display());
    }
}

pub struct Lang(pub bool);

impl Lang {
    pub fn t<'a>(&self, en: &'a str, ru: &'a str) -> &'a str {
        if self.0 { ru } else { en }
    }
}

/// One question from lenta, one answer.
pub async fn serve() -> Result<()> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let req: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
    let lang = req["lang"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| std::env::var("LENTA_LANG").ok())
        .unwrap_or_default();
    let l = Lang(lang == "ru");
    let page = req["page"].as_str().unwrap_or("main");
    let mut h = Hypr::new();
    let id = req["id"].as_str().unwrap_or_default();
    let op = req["op"].as_str().unwrap_or("page");
    let mut answer = match op {
        "set" if page == crate::native::PAGE => crate::native::set(&l, id, &req["value"], &req["game"]),
        "set" if page == crate::frames::PAGE => crate::frames::set(&l, id, &req["value"]),
        "set" if page == "power" || page == tune::CORES => tune::set(&l, id, &req["value"]),
        "press" if page == "power" || page == tune::CORES => tune::press(&l, id),
        "press" if page == "system" && id == "intro" => match crate::actions::tell("intro") {
            Ok(()) => json!({}),
            Err(e) => json!({ "error": format!("{e:#}") }),
        },
        "press" if page == crate::off::PAGE => crate::off::press(&l, id),
        "press" if page == crate::off::SHELLS && id.starts_with("shell:") => crate::off::press(&l, id),
        "press" if page == crate::native::PAGE => crate::native::press(&l, id, &req["game"]),
        "press" if page == "code" => code_press(&l, id),
        "press" if page == "prints" => match crate::actions::tell(id) {
            Ok(()) => json!({}),
            Err(e) => json!({ "error": format!("{e:#}") }),
        },
        // Lenta's own window: the shell opens it over that.
        "press" if id == bar::EDIT_PC || id == bar::EDIT_GAME => match crate::actions::tell(id) {
            Ok(()) => page_named(&mut h, &l, page).await,
            Err(e) => json!({ "error": format!("{e:#}") }),
        },
        "press" if id == "dash_swap" || id == "dash_keep" => {
            let res = if id == "dash_swap" { dash_swap() } else { Ok(()) };
            let _ = std::fs::remove_file(dash_wish());
            match res {
                Ok(()) => page_named(&mut h, &l, page).await,
                Err(e) => json!({ "error": format!("{e:#}") }),
            }
        }
        "press" if page == "notes_set" && id == "sample" => notes_sample(&l),
        "set" if crate::hud::ours(page) => crate::hud::set(&l, page, id, &req["value"]),
        "press" if crate::hud::ours(page) => crate::hud::press(&l, page, id),
        "set" if page == "notes_set" && matches!(id, "notes_steam" | "steam_guard") => {
            match crate::steamnotes::set(&l, id, req["value"].as_bool().unwrap_or(false)) {
                Ok(()) => notes_page(&l),
                Err(e) => json!({ "error": format!("{e:#}") }),
            }
        }
        "set" if page == crate::storage::PAGE => crate::storage::set(&l, id, &req["value"]),
        "press" if page == crate::storage::PAGE => crate::storage::press(&l, id),
        "set" if page == crate::wall::PAGE => crate::wall::set(&l, id, &req["value"]),
        "press" if page == crate::wall::PAGE => crate::wall::press(&l, id),
        "set" if crate::remap::ours(page) => crate::remap::set(&l, page, id, &req["value"]),
        "press" if crate::remap::ours(page) => crate::remap::press(&l, page, id),
        "set" if crate::presets::ours(page) => crate::presets::set(&l, page, id, &req["value"]),
        "press" if crate::presets::ours(page) => crate::presets::press(page, id),
        "set" if crate::hotkeys::ours(page) => crate::hotkeys::set(&l, page, id, &req["value"]),
        "set" if page == crate::swipes::PAGE => crate::swipes::set(&l, id, &req["value"]),
        "press" if crate::autostart::ours(page) => crate::autostart::press(&l, page, id),
        "set" if page == crate::record::PAGE => crate::record::set(&l, id, &req["value"]),
        "press" if page == crate::updates::PAGE => crate::updates::press(&l, id),
        "set" if page == crate::updates::PAGE => crate::updates::set(id, &req["value"]),
        "press" if page == crate::weather::PAGE => crate::weather::press(&l, id),
        "set" if page == crate::weather::PAGE => crate::weather::set(&l, id, &req["value"]),
        "press" if page == crate::backup::PAGE => crate::backup::press(id),
        "set" if page == crate::defaults::PAGE => crate::defaults::set(id, &req["value"]),
        "press" if id.starts_with("mouse_hold_learn") => match crate::swipes::learn(id.ends_with(":games")) {
            Ok(()) if page == crate::swipes::HOLD => crate::swipes::hold_page(&l),
            Ok(()) => input_page(&l),
            Err(e) => json!({ "error": format!("{e:#}") }),
        },
        "press" if crate::hotkeys::ours(page) => crate::hotkeys::press(&l, page, id),
        "set" => match crate::lenta_net::set(&l, page, id, &req["value"]) {
            Some(a) => a,
            None => set(&mut h, &l, id, &req["value"]).await,
        },
        "press" => crate::lenta_net::press(&l, page, id).unwrap_or_else(|| json!({})),
        _ if page == crate::native::PAGE => crate::native::page(&l, &req["game"]),
        _ => page_named(&mut h, &l, page).await,
    };
    theirs(&l, &mut answer);
    // Every page brings the panel along: its values change. Not a game's tab.
    if page != crate::native::PAGE
        && (op == "page" || answer.get("items").is_some())
        && let Some(o) = answer.as_object_mut()
    {
        o.insert("nav".into(), nav(&l));
    }
    println!("{}", serde_json::to_string(&answer)?);
    Ok(())
}

/// Settings and the options of Hyprland they are for.
const OPTIONS: [(&str, &str); 15] = [
    ("pc_gaps_in", "general.gaps_in"),
    ("pc_gaps_out", "general.gaps_out"),
    ("pc_border", "general.border_size"),
    ("pc_resize", "general.resize_on_border"),
    ("theme_round", "decoration.rounding"),
    ("pc_glow", "decoration.shadow"),
    ("pc_inactive", "decoration.inactive_opacity"),
    ("pc_dim", "decoration.dim_inactive"),
    ("anim", "animations.enabled"),
    ("mouse_speed_hl", "input.sensitivity"),
    ("mouse_natural", "input.natural_scroll"),
    ("touchpad_natural", "input.touchpad.natural_scroll"),
    ("numlock", "input.numlock_by_default"),
    ("key_delay", "input.repeat_delay"),
    ("key_rate", "input.repeat_rate"),
];

/// Settings an option in the user's files has the last word on: said so.
fn theirs(l: &Lang, page: &mut Value) {
    for i in page["items"].as_array_mut().into_iter().flatten() {
        let Some(id) = i["id"].as_str() else { continue };
        let monitor = id.split_once(':').filter(|(k, _)| matches!(*k, "hz" | "scale_pc" | "scale_game"));
        let file = match monitor {
            Some((_, m)) => crate::parts::set_by(&format!("monitor.desc:{m}")).or_else(|| crate::parts::set_by(&format!("monitor.{m}"))),
            None => OPTIONS.iter().find(|o| o.0 == id).and_then(|o| crate::parts::set_by(o.1)),
        };
        if let Some(file) = file {
            i["hint"] = format!("{} pad-shell/user/{file}", l.t("Set in your own file, which goes first:", "Задано в вашем файле, действует он:")).into();
        }
    }
}

/// A page by its name.
async fn page_named(h: &mut Hypr, l: &Lang, page: &str) -> Value {
    match page {
        "find" => find_index(h, l).await,
            "power" => tune::page(l),
            tune::CORES => tune::cores_page(l),
            "system" => system_page(h, l).await,
            "code" => code_page(l).await,
            "prints" => prints_page(l).await,
            "finger" => finger_page(l),
            "finger_look" => finger_look_page(l),
            "finger_set" => finger_set_page(l),
            "finger_low" => finger_low_page(l),
            "finger_mouse" => finger_mouse_page(l),
            "desk" => desk_page(l),
            "osk_langs" => osk_langs_page(l),
            "osk_place" => osk_place_page(l),
            "bar_game" => bar_side_page(l, true),
            "bar_pc" => bar_side_page(l, false),
            "bar_over" => bar_over_page(l),
            crate::off::SHELLS => crate::off::shells_page(l),
            "radial" => radial_page(l),
            "windows" => windows_page(l),
            crate::weather::PAGE => crate::weather::page(l),
            "start" => start_page(l),
            "panel_look" => panel_look_page(l),
            "paddles" => paddles_page(l),
            "bar" => bar_page(l),
            crate::dash::PAGE => dash_page(l),
            "theme" => {
                let mut t = theme_page(l);
                if let Some(a) = t["items"].as_array_mut() {
                    let at = scale_items(h, l).await;
                    a.splice(0..0, at);
                }
                t
            }
            "notes_set" => notes_page(l),
            crate::wall::PAGE => crate::wall::page(l),
            "screen" => screen_page(l),
            crate::frames::PAGE => crate::frames::page(l),
            crate::off::PAGE => crate::off::page(l),
            crate::saver::PAGE => crate::saver::page(l),
            crate::fans::PAGE => crate::fans::page(l),
            crate::lights::PAGE => crate::lights::page(l),
            crate::sfx::PAGE => crate::sfx::page(l),
            crate::record::PAGE => crate::record::page(l),
            p if crate::hud::ours(p) => crate::hud::page(l, p),
            "keyboard" => keyboard_page(l),
            "input" => input_page(l),
            crate::swipes::PAGE => crate::swipes::page(l),
            crate::storage::PAGE => crate::storage::page(l),
            p if crate::remap::ours(p) => crate::remap::page(l, p),
            p if crate::presets::ours(p) => crate::presets::page(l, p),
            p if crate::hotkeys::ours(p) => crate::hotkeys::page(l, p),
            p if crate::autostart::ours(p) => crate::autostart::page(l, p),
            crate::defaults::PAGE => crate::defaults::page(l),
            crate::backup::PAGE => crate::backup::page(l),
            crate::updates::PAGE => crate::updates::page(l),
            crate::updates::LOG => crate::updates::log_page(l),
            p => match crate::lenta_net::page(l, p) {
                Some(a) => a,
                // "main" too: the list of sections is all it is asked for.
                None => finger_page(l),
            },
        
    }
}

/// Pages reached from a section's page, and the section.
const SUBPAGES: [(&str, &str); 26] = [
    (crate::swipes::PAGE, "input"),
    ("hotkey_sets", crate::hotkeys::PAGE),
    (tune::CORES, "power"),
    (crate::updates::LOG, crate::updates::PAGE),
    (crate::presets::PAGE, "finger"),
    ("desk", "finger"),
    ("finger_set", "finger"),
    ("finger_look", "finger"),
    ("finger_low", "finger"),
    ("radial", "finger"),
    ("finger_mouse", "finger"),
    ("osk_langs", "keyboard"),
    ("prints", "code"),
    ("osk_place", "keyboard"),
    ("bar_game", "bar"),
    ("bar_pc", "bar"),
    ("bar_over", "bar"),
    ("hotkeys:shell", crate::hotkeys::PAGE),
    ("hotkeys:windows", crate::hotkeys::PAGE),
    ("hotkeys:desks", crate::hotkeys::PAGE),
    ("hotkeys:apps", crate::hotkeys::PAGE),
    ("hotkeys:scripts", crate::hotkeys::PAGE),
    ("buttons:presets", crate::remap::PAGE),
    ("buttons:gyro", crate::remap::PAGE),
    ("buttons:ring", crate::remap::PAGE),
    ("buttons:apps", crate::remap::PAGE),
];

/// Every line of every page, for the panel's search: where it is, its
/// words, its key there (as `settings::lines` makes them).
async fn find_index(h: &mut Hypr, l: &Lang) -> Value {
    let nav = nav(l);
    let mut pages: Vec<(String, String)> = nav.as_array().into_iter().flatten().filter_map(|p| p["page"].as_str()).map(|p| (p.to_owned(), p.to_owned())).collect();
    pages.extend(SUBPAGES.iter().map(|(p, of)| (p.to_string(), of.to_string())));
    let mut out = Vec::new();
    for (page, section) in pages {
        // These list what is around, not settings.
        if matches!(page.as_str(), "wifi" | "bluetooth") {
            continue;
        }
        let v = Box::pin(page_named(h, l, &page)).await;
        let title = v["title"].as_str().unwrap_or_default().to_owned();
        let mut head = String::new();
        for (n, i) in v["items"].as_array().into_iter().flatten().enumerate() {
            let t = i["type"].as_str().unwrap_or_default();
            if t == "header" {
                head = i["text"].as_str().unwrap_or_default().to_owned();
                continue;
            }
            let label = i["label"].as_str().unwrap_or_default();
            // Not what only lenta shows: a pad's buttons by name would drown the rest.
            if matches!(t, "text" | "board") || label.is_empty() || i["instead"] == true {
                continue;
            }
            let id = i["id"].as_str().unwrap_or_default();
            let key = match t {
                "link" => format!("link:{}", i["page"].as_str().unwrap_or_default()),
                _ if id.is_empty() => format!("#{n}"),
                _ => id.to_owned(),
            };
            if i["look"] == "pictures" {
                continue;
            }
            let words = i["options"].as_array().into_iter().flatten().filter_map(|o| o["label"].as_str()).collect::<Vec<_>>().join(" ");
            out.push(json!({ "page": page, "section": section, "title": title, "head": head, "label": label,
                             "hint": i["hint"].as_str().unwrap_or_default(), "words": words, "key": key }));
        }
    }
    json!({ "title": "", "find": out })
}

fn nav(l: &Lang) -> Value {
    let (wifi, bt) = crate::lenta_net::nav_values(l);
    let fans = crate::fans::here();
    let lights = crate::lights::find().is_some();
    let (pad, touch) = (crate::devices::pad(), crate::devices::touchscreen());
    let (net, device, control, look, system) = (
        l.t("Connections", "Подключения"),
        l.t("Device", "Устройство"),
        l.t("Control", "Управление"),
        l.t("Look", "Внешний вид"),
        l.t("System", "Система"),
    );
    let all = [
        // Up top in the panel, before the groups.
        Some(json!({ "page": "power", "label": l.t("Performance", "Производительность"), "icon": "sliders", "value": tune::nav_value(l) })),
        Some(json!({ "page": "off", "label": l.t("Power", "Питание"), "icon": "about" })),
        Some(json!({ "page": "wifi", "label": "Wi-Fi", "icon": "wifi", "value": wifi, "group": net })),
        Some(json!({ "page": "bluetooth", "label": "Bluetooth", "icon": "bluetooth", "value": bt, "group": net })),
        Some(json!({ "page": "screen", "label": l.t("Screen", "Экран"), "icon": "sliders", "group": device })),
        Some(json!({ "page": "saver", "label": l.t("Saver", "Экономия"), "icon": "sliders", "value": crate::saver::nav_value(l), "group": device })),
        fans.then(|| json!({ "page": crate::fans::PAGE, "label": l.t("Cooling", "Охлаждение"), "icon": "settings", "value": crate::fans::nav_value(l), "group": device })),
        lights.then(|| json!({ "page": crate::lights::PAGE, "label": l.t("Lights", "Подсветка"), "icon": "settings", "group": device })),
        pad.then(|| json!({ "page": crate::remap::PAGE, "label": l.t("Gamepad in games", "Геймпад в играх"), "icon": "play", "group": control })),
        (pad || touch).then(|| json!({ "page": "finger", "label": l.t("Sticks and touch", "Стики и касания"), "icon": "play", "group": control })),
        Some(json!({ "page": crate::hotkeys::PAGE, "label": l.t("Hotkeys", "Горячие клавиши"), "icon": "play", "group": control })),
        crate::devices::paddles().then(|| json!({ "page": "paddles", "label": l.t("Paddles", "Лепестки"), "icon": "play", "group": control })),
        Some(json!({ "page": "keyboard", "label": l.t("Keyboard", "Клавиатура"), "icon": "settings", "group": control })),
        Some(json!({ "page": "input", "label": l.t("Mouse, touchpad and keys", "Мышь, тачпад и клавиши"), "icon": "settings", "group": control })),
        Some(json!({ "page": "theme", "label": l.t("Theme", "Тема"), "icon": "sliders", "group": look })),
        Some(json!({ "page": crate::wall::PAGE, "label": l.t("Wallpaper", "Обои"), "icon": "sliders", "value": crate::wall::nav_value(l), "group": look })),
        Some(json!({ "page": "bar", "label": l.t("Dock bar", "Док-панель"), "icon": "sliders", "group": look })),
        Some(json!({ "page": crate::dash::PAGE, "label": l.t("Apps dock", "Док приложений"), "icon": "sliders", "group": look })),
        Some(json!({ "page": "start", "label": l.t("Apps menu", "Меню приложений"), "icon": "sliders", "group": look })),
        Some(json!({ "page": "panel_look", "label": l.t("Control panel", "Панель управления"), "icon": "sliders", "group": look })),
        Some(json!({ "page": "hud", "label": l.t("Over games", "Поверх игр"), "icon": "sliders", "group": look,
                     "value": if Config::load().hud { l.t("on", "вкл") } else { "" } })),
        Some(json!({ "page": crate::weather::PAGE, "label": l.t("Weather", "Погода"), "icon": "about", "group": look, "value": crate::weather::nav_value(l) })),
        Some(json!({ "page": "notes_set", "label": l.t("Notifications", "Уведомления"), "icon": "about", "group": look })),
        Some(json!({ "page": "sound", "label": l.t("Sounds", "Звуки"), "icon": "settings", "group": look })),
        Some(json!({ "page": "windows", "label": l.t("Windows", "Окна"), "icon": "sliders", "group": system })),
        Some(json!({ "page": crate::record::PAGE, "label": l.t("Screen recording", "Запись экрана"), "icon": "play", "group": system })),
        Some(json!({ "page": crate::defaults::PAGE, "label": l.t("Default programs", "Приложения по умолчанию"), "icon": "settings", "group": system })),
        Some(json!({ "page": crate::autostart::PAGE, "label": l.t("Autostart", "Автозапуск"), "icon": "play", "group": system,
                     "value": match Config::load().autostart.len() { 0 => String::new(), n => n.to_string() } })),
        Some(json!({ "page": crate::storage::PAGE, "label": l.t("Memory and disk", "Память и диск"), "icon": "settings", "group": system })),
        crate::off::has_shells().then(|| json!({ "page": crate::off::SHELLS, "label": l.t("Shells", "Оболочки"), "icon": "sliders", "group": system })),
        crate::updates::here().then(|| json!({ "page": crate::updates::PAGE, "label": l.t("Updates", "Обновления"), "icon": "about", "group": system, "value": crate::updates::nav_value(l) })),
        Some(json!({ "page": crate::backup::PAGE, "label": l.t("Backup", "Резервная копия"), "icon": "settings", "group": system })),
        Some(json!({ "page": "code", "label": l.t("Security", "Безопасность"), "icon": "about", "group": system })),
        Some(json!({ "page": "system", "label": l.t("About", "Об устройстве"), "icon": "about", "group": system })),
    ];
    Value::Array(all.into_iter().flatten().collect())
}

/// The focused monitor as Hyprland reports it.
async fn monitor(h: &mut Hypr) -> Option<Value> {
    let mons = h.json("monitors").await.ok()?;
    mons.as_array()?
        .iter()
        .find(|m| m["focused"].as_bool() == Some(true))
        .or_else(|| mons.as_array()?.first())
        .cloned()
}

/// The size of a part of the shell (config::SIZED): the screen's, or its own.
fn sized(l: &Lang, cfg: &Config, part: &str, (min, max): (u32, u32), off: bool) -> [Value; 2] {
    let same = cfg.as_screen(part);
    [
        json!({ "type": "toggle", "id": format!("as_screen:{part}"), "label": l.t("Size as the screen's", "Масштаб как у экрана"), "value": same, "disabled": off,
                "hint": l.t("Set in \"Screen\", for each its own. Off: a size of its own", "Задаётся в разделе «Экран», для каждого свой. Выключено — отдельный размер") }),
        json!({ "type": "slider", "id": part, "label": l.t("Own size", "Свой размер"), "disabled": off || same,
                "value": (cfg.own_size_of(part) * 100.0).round(), "min": min, "max": max, "step": 10, "unit": "%" }),
    ]
}

/// The shell's size on this screen: at the top of the theme.
async fn scale_items(h: &mut Hypr, l: &Lang) -> Vec<Value> {
    let cfg = Config::load();
    let Some(m) = monitor(h).await.as_ref().and_then(crate::screen::read) else { return Vec::new() };
    vec![
        json!({ "type": "header", "text": l.t("Size", "Размер") }),
        json!({
            "type": "slider", "id": format!("{}:{}", if m.game { "menu_zoom_game" } else { "menu_zoom" }, m.id),
            "label": if m.game { l.t("Shell's size in the game profile", "Масштаб шелла в игровом профиле") } else { l.t("Shell's size in the PC profile", "Масштаб шелла в профиле ПК") },
            "value": (m.menu_zoom(&cfg) * 100.0).round(), "min": 50, "max": 200, "step": 5, "unit": "%",
            "hint": l.t("On this screen; the other profile's and screens' are in \"Screen\"", "На этом экране. Для другого профиля и других экранов — в разделе «Экран»")
        }),
        json!({
            "type": "info",
            "label": l.t("Scale here", "Масштаб здесь"),
            "value": format!("{:.2}× ({}: {:.2}×)", m.menu(&cfg), l.t("for the screen", "под экран"), m.menu(&Config::default())),
        }),
    ]
}

fn touch_items(l: &Lang, cfg: &Config) -> [Value; 3] {
    [
        json!({
            "type": "toggle", "id": "gestures",
            "label": l.t("Swipes from the edges", "Жесты от краёв"),
            "value": cfg.gestures,
            "hint": l.t("Up from the bottom: launcher, up and hold: apps, down from the top: quick settings. Over games, twice.",
                        "Снизу вверх — лаунчер, вверх и задержать — приложения, сверху вниз — быстрые настройки. Поверх игр — дважды.")
        }),
        json!({
            "type": "toggle", "id": "gestures_mouse",
            "label": l.t("By the mouse too", "Жесты и мышью"),
            "value": cfg.gestures_mouse,
            "disabled": !cfg.gestures,
            "hint": l.t("Hold the left button at the very edge and pull into the screen", "Нажмите левую кнопку у самого края и тяните внутрь экрана")
        }),
        json!({
            "type": "slider", "id": "gesture_edge",
            "label": l.t("Edge width", "Ширина края"),
            "value": cfg.gesture_edge.round(), "min": 2, "max": 40, "step": 1, "unit": l.t(" px", " пикс"),
            "disabled": !cfg.gestures,
            "hint": l.t("Touches and clicks there go to the shell, not the app", "Касания и клики там достаются шеллу, а не приложению")
        }),
    ]
}

/// The windows' profiles (the PC one's own settings to come here).
fn windows_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let pc = crate::profile::current() == "pc";
    let (gi, go) = gaps();
    let mut items = vec![json!({
        "type": "choice", "id": "profile",
        "label": l.t("Profile", "Профиль"),
        "value": crate::profile::current(),
        "options": [
            { "value": "game", "label": l.t("Game: one app per screen", "Игровой: приложение на весь экран") },
            { "value": "pc", "label": l.t("PC: tiling", "ПК: плитка") },
        ],
        "hint": l.t("Of the screen this is on: each has its own. Also Xbox + View", "Для экрана, где открыты настройки: у каждого свой. Также Xbox + View")
    })];
    items.extend([
        json!({ "type": "toggle", "id": "pc_canvas", "label": l.t("Endless canvas (PC, a trial)", "Бесконечный холст (ПК, проба)"), "value": cfg.pc_canvas,
                "hint": l.t("Each workspace goes on in all directions, windows of any size lie on it. Four fingers move over it, pinched they show its map; a window's edge makes it bigger or smaller, Super + arrows go from window to window, with Shift they carry one along",
                            "Каждый стол продолжается во все стороны, окна на нём любого размера. Четыре пальца двигают экран, щипок показывает карту, за край окна меняется размер, Super + стрелки ведут от окна к окну, с Shift переносят окно") }),
        json!({ "type": "choice", "id": "pc_canvas_sticky", "label": l.t("Windows on the canvas", "Окна на холсте"),
                "value": if cfg.pc_canvas_sticky { "sticky" } else { "free" },
                "options": [
                    { "value": "free", "label": l.t("Free: each stays where it was put", "Свободно: каждое там, где положили") },
                    { "value": "sticky", "label": l.t("Sticky: they keep together", "Прилипала: держатся вместе") },
                ],
                "hint": l.t("Sticky: windows gather round their middle, a new one goes by the one it was opened from, the others make way. Also Super + Alt + C, or M on the map",
                            "Прилипала: окна собираются вокруг общей середины, новое встаёт рядом с тем, из которого открыто, остальные расступаются. Также Super + Alt + C или M на карте") }),
        json!({ "type": "choice", "id": "pc_canvas_shape", "label": l.t("Gathered they make", "Собираются в"), "value": config::shape(&cfg.pc_canvas_shape).0,
                "options": config::SHAPES.iter().map(|s| json!({ "value": s.0, "label": l.t(s.1, s.2) })).collect::<Vec<_>>(),
                "hint": l.t("The shape sticky windows gather in", "Фигура, в которую выстраиваются окна в «Прилипале»") }),
        json!({ "type": "header", "text": l.t("Workspaces of the PC profile", "Рабочие столы в профиле ПК") }),
        json!({ "type": "toggle", "id": "desks_tidy", "label": l.t("Remove empty ones", "Удалять пустые столы"), "value": cfg.desks_tidy,
                "hint": l.t("An empty one goes when you leave it, those after it move up. Off: each keeps its number",
                            "Пустой стол исчезает, когда вы с него уходите, следующие сдвигаются на его место. Выключено — номера не меняются") }),
        json!({ "type": "toggle", "id": "desks_keep_last", "label": l.t("Keep the last one", "Сохранять крайний правый"), "value": cfg.desks_keep_last,
                "hint": l.t("The rightmost stays though nothing is open there", "Самый правый стол остаётся, даже если на нём ничего нет") }),
        json!({ "type": "choice", "id": "bar_spaces_style", "label": l.t("On the dock", "Вид на доке"), "value": cfg.bar_spaces_style,
                "options": crate::desks::STYLES.iter().map(|(id, en, ru)| json!({ "value": id, "label": l.t(en, ru) })).collect::<Vec<_>>() }),
        json!({ "type": "slider", "id": "bar_spaces_size", "label": l.t("Their size on the dock", "Размер на доке"),
                "value": (cfg.bar_spaces_size * 100.0).round(), "min": 50, "max": 200, "step": 10, "unit": "%" }),
        thumbs(l, "desk_thumbs", &cfg.desk_thumbs, false, ("A workspace's thumbnail", "Миниатюра стола"),
               l.t("Under the pointer on the dock: what is open there; a click goes there", "При наведении на стол на доке: что на нём открыто. Нажатие ведёт туда")),
        json!({ "type": "header", "text": l.t("Windows of the PC profile", "Окна в профиле ПК") }),
        json!({ "type": "toggle", "id": "pc_close_launcher",
                "label": l.t("Close the launcher", "Закрывать лаунчер"), "value": cfg.pc_close_launcher,
                "hint": l.t("It opens again in the game profile", "Он откроется снова в игровом профиле") }),
        json!({ "type": "toggle", "id": "pc_resize",
                "label": l.t("Drag the windows' joints", "Тянуть границы окон"), "value": cfg.pc_resize,
                "hint": l.t("With the mouse, a finger or the virtual finger: the windows beside it grow or shrink",
                            "Мышью, пальцем или виртуальным пальцем: окна по сторонам меняют размер") }),
        json!({ "type": "slider", "id": "pc_gaps_in", "label": l.t("Between windows", "Отступ между окнами"),
                "value": gi * 2, "min": 0, "max": 40, "step": 2, "unit": l.t(" px", " пикс") }),
        json!({ "type": "slider", "id": "pc_gaps_out", "label": l.t("To the screen's edges", "Отступ до краёв экрана"),
                "value": go, "min": 0, "max": 40, "step": 1, "unit": l.t(" px", " пикс") }),
        json!({ "type": "slider", "id": "pc_border", "label": l.t("Frame", "Рамка окна"),
                "value": cfg.pc_border, "min": 0, "max": 5, "step": 1, "unit": l.t(" px", " пикс"),
                "hint": l.t("In the accent's colour round the window in focus", "Цвета акцента вокруг окна в фокусе") }),
        json!({ "type": "toggle", "id": "pc_glow", "label": l.t("Glow round the windows", "Ореол вокруг окон"), "value": cfg.pc_glow,
                "hint": l.t("Brighter round the window in focus", "Ярче вокруг окна в фокусе") }),
        json!({ "type": "slider", "id": "pc_glow_size", "label": l.t("Its size", "Размер ореола"), "disabled": !cfg.pc_glow,
                "value": cfg.pc_glow_size, "min": 2, "max": 40, "step": 1, "unit": l.t(" px", " пикс") }),
        json!({ "type": "slider", "id": "pc_glow_strength", "label": l.t("Its strength", "Яркость ореола"), "disabled": !cfg.pc_glow,
                "value": (cfg.pc_glow_strength * 100.0).round(), "min": 5, "max": 100, "step": 5, "unit": "%" }),
        json!({ "type": "choice", "id": "pc_glow_color", "label": l.t("Its colour", "Цвет ореола"), "disabled": !cfg.pc_glow,
                "value": cfg.pc_glow_color, "options": [
                    { "value": "accent", "label": l.t("The accent", "Акцент") },
                    { "value": "dark", "label": l.t("Dark, a shadow", "Тёмный, как тень") },
                ] }),
        json!({ "type": "slider", "id": "pc_inactive", "label": l.t("Windows out of focus show", "Непрозрачность неактивных окон"),
                "value": (cfg.pc_inactive * 100.0).round(), "min": 50, "max": 100, "step": 5, "unit": "%" }),
        json!({ "type": "slider", "id": "pc_dim", "label": l.t("Windows out of focus darker", "Затемнение неактивных окон"),
                "value": (cfg.pc_dim * 100.0).round(), "min": 0, "max": 60, "step": 5, "unit": "%",
                "hint": l.t("Only while some screen is in the PC profile: games are left as they are", "Только пока какой-то экран в профиле ПК: игры не трогаются") }),
        json!({ "type": "toggle", "id": "anim", "label": l.t("Animations", "Анимации"), "value": cfg.anim,
                "hint": l.t("Windows and workspaces move and fade; off, everything is at once", "Окна и столы плавно двигаются и появляются; без них всё сразу") }),
        json!({ "type": "slider", "id": "switcher_blur", "label": l.t("Blur behind the app switcher", "Размытие фона переключателя"),
                "value": (cfg.switcher_blur * 100.0).round(), "min": 0, "max": 100, "step": 10, "unit": "%" }),
        json!({ "type": "choice", "id": "switcher_live", "label": l.t("Live windows in the app switcher", "Живые окна в переключателе"),
                "value": cfg.switcher_live.to_string(), "options": [
                    { "value": "0", "label": l.t("No", "Нет") },
                    { "value": "30", "label": l.t("30 a second", "30 к/с") },
                    { "value": "60", "label": l.t("60 a second", "60 к/с") },
                ],
                "hint": l.t("Videos go on in the small pictures; takes more of the graphics card and the battery",
                            "Видео идёт и на миниатюрах; сильнее нагружает видеокарту и батарею") }),
        json!({ "type": "choice", "id": "pc_shot", "label": l.t("Screenshots", "Скриншоты"),
                "value": if crate::actions::kadr().is_some() { cfg.pc_shot.as_str() } else { "own" },
                "disabled": crate::actions::kadr().is_none(),
                "hint": if crate::actions::kadr().is_some() {
                    l.t("From the pad with the sticks left to games: always the whole screen at once", "С пада, пока стики у игр, — всегда сразу весь экран")
                } else {
                    l.t("kadr is not installed", "Программа kadr не установлена")
                },
                "options": [
                    { "value": "kadr", "label": l.t("kadr: an area, notes on it", "kadr: область и пометки") },
                    { "value": "own", "label": l.t("The whole screen at once", "Сразу весь экран") },
                ] }),
    ]);
    if !pc {
        items.push(json!({ "type": "text", "text": l.t(
            "These work in the PC profile.", "Это работает в профиле ПК.") }));
    }
    json!({ "title": l.t("Windows", "Окна"), "items": items })
}

/// The PC profile's gaps as they are: between windows (Hyprland's
/// `gaps_in`, half the space seen) and to the edges.
pub fn gaps() -> (i64, i64) {
    let cfg = Config::load();
    let of = |key: &str| -> i64 {
        let j: Option<Value> = crate::hypr::request_blocking(&format!("j/getoption general:{key}"))
            .ok()
            .and_then(|r| serde_json::from_str(&r).ok());
        j.as_ref().and_then(gap_of).unwrap_or(0)
    };
    let pick = |own: i64, key: &str| if own >= 0 { own } else { of(key) };
    (pick(cfg.pc_gaps_in, "gaps_in"), pick(cfg.pc_gaps_out, "gaps_out"))
}

/// One side of a gap as `j/getoption` gives it: four sides as "5 5 5 5".
fn gap_of(j: &Value) -> Option<i64> {
    let sides = j["css"].as_str().or(j["custom"].as_str());
    sides.and_then(|c| c.split_whitespace().next()?.parse().ok()).or(j["int"].as_i64())
}

async fn set(h: &mut Hypr, l: &Lang, id: &str, v: &Value) -> Value {
    let res: Result<()> = match id {
        id if id.starts_with("as_screen:") => {
            let part = &id["as_screen:".len()..];
            let split = if part.starts_with("bar_size") { bar_split() } else { Ok(()) };
            split.and_then(|()| config::set_as_screen(part, v.as_bool() != Some(false)))
        }
        "gesture_edge" => config::set("gesture_edge", toml_edit::value(v.as_f64().unwrap_or(6.0).round())),
        "gestures" | "gestures_mouse" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        id if id == "osk_width" || id.starts_with("osk_width:") => {
            let of = id.strip_prefix("osk_width:").unwrap_or_default();
            match crate::screen::named(of) {
                Some(m) => {
                    let [_, x, y] = m.osk(&Config::load());
                    m.set_osk([v.as_f64().unwrap_or(70.0).round() as f32 / 100.0, x, y])
                }
                None => Ok(()),
            }
        }
        id if id.starts_with("menu_zoom:") || id.starts_with("menu_zoom_game:") => {
            let (key, mon) = id.split_once(':').unwrap_or_default();
            config::set_menu_zoom(key == "menu_zoom_game", mon, v.as_f64().unwrap_or(100.0) / 100.0)
        }
        "osk_theme" => {
            let r = config::set("osk_theme", toml_edit::value(v.as_str().unwrap_or("dark")));
            crate::theme::apply_hypr();
            r
        }
        "osk_blur" => {
            let r = config::set(id, toml_edit::value(v.as_bool().unwrap_or(false)));
            crate::theme::apply_hypr();
            r
        }
        "osk_snap" => config::set("osk_snap", toml_edit::value(v.as_str().unwrap_or("grid"))),
        "osk_grid" => config::set("osk_grid", toml_edit::value(v.as_i64().or(v.as_f64().map(|f| f as i64)).unwrap_or(3))),
        "osk_grid_rows" => config::set("osk_grid_rows", toml_edit::value(v.as_i64().or(v.as_f64().map(|f| f as i64)).unwrap_or(3))),
        "osk_auto" => config::set("osk_auto", toml_edit::value(v.as_bool().unwrap_or(true))),
        "osk_auto_keys" => config::set("osk_auto_keys", toml_edit::value(v.as_bool().unwrap_or(true))),
        "osk_hints" => config::set("osk_hints", toml_edit::value(v.as_bool().unwrap_or(true))),
        id if id.starts_with("osk_lang_") => {
            let code = &id["osk_lang_".len()..];
            let mut langs = Config::load().osk_layouts;
            langs.retain(|c| c != code);
            if v.as_bool() == Some(true) {
                langs.push(code.to_owned());
            }
            // Keep their order as on the page, and at least one.
            langs.sort_by_key(|c| crate::osk::keys::CODES.iter().position(|x| x == c).unwrap_or(99));
            if langs.is_empty() {
                return json!({ "error": l.t("At least one layout stays", "Хотя бы одна раскладка остаётся") });
            }
            let mut arr = toml_edit::Array::new();
            for c in langs {
                arr.push(c);
            }
            config::set("osk_layouts", toml_edit::value(arr))
        }
        "stick_right" | "stick_left" => config::set(id, toml_edit::value(v.as_str().unwrap_or("none"))),
        "finger_style" | "finger_color" => config::set(id, toml_edit::value(v.as_str().unwrap_or_default())),
        "desk_left" | "desk_right" => config::set(id, toml_edit::value(v.as_str().unwrap_or("none"))),
        "bar" | "panel_as_dock" => {
            let r = config::set(id, toml_edit::value(v.as_bool().unwrap_or(true)));
            crate::theme::apply_hypr();
            r
        }
        id if id.starts_with("scale_game:") || id.starts_with("scale_pc:") => {
            let (key, mon) = id.split_once(':').unwrap_or_default();
            config::set_scale(key == "scale_pc", mon, v.as_str().and_then(|s| s.parse().ok()))
        }
        "notes_toast" | "notes_full" => config::set(id, toml_edit::value(v.as_str().unwrap_or("all"))),
        "notes_stack" | "notes_by_app" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        "notes_game_pos" | "notes_pc_pos" => config::set(id, toml_edit::value(v.as_str().unwrap_or("top"))),
        "notes_game_size" | "notes_pc_size" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0).round() / 100.0)),
        "notes_time" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(5.0).round())),
        "dnd" | "dnd_full" | "dnd_night" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(false))),
        "dnd_from" | "dnd_to" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(0.0).round().clamp(0.0, 23.0) as i64)),
        "saver" => crate::saver::set(v.as_bool() == Some(true)).map_err(Into::into),
        id if id.starts_with("fan_") => crate::fans::set(id, v, l),
        "saver_below" => config::set(id, toml_edit::value(v.as_i64().unwrap_or(0))),
        "saver_level" | "lights_level" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(25.0).round() / 100.0)),
        "saver_tdp" | "saver_light" | "saver_hz" | "saver_blur" | "saver_lights" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        "lights" | "lights_color" | "vrr" => config::set(id, toml_edit::value(v.as_str().unwrap_or_default())),
        "night" | "night_auto" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(false))),
        "night_from" | "night_to" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(0.0).round().clamp(0.0, 23.0) as i64)),
        "night_temp" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(4000.0).round().clamp(2000.0, 6500.0) as i64)),
        "own_screen_off" | "hdr" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(false))),
        id if id.starts_with("place:") => config::set_place(&id["place:".len()..], v.as_str().unwrap_or("right")),
        id if id.starts_with("profile_on:") => {
            let p = if v.as_str() == Some("pc") { "pc" } else { "game" };
            h.eval(&format!("padshell.set_profile(\"{p}\", {})", crate::hypr::lua_str(&id["profile_on:".len()..]))).await
        }
        id if id.starts_with("hz:") => config::set_hz(&id[3..], v.as_str().and_then(|s| s.parse().ok())),
        "sounds" | "sound_keys" | "sound_notes" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        "sound_pack" => config::set(id, toml_edit::value(v.as_str().unwrap_or_default())),
        "sound_volume" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(50.0).round() / 100.0)),
        "power_button" => config::set(id, toml_edit::value(v.as_str().unwrap_or("sleep"))),
        "idle_screen" | "idle_sleep" => config::set(id, toml_edit::value(v.as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0))),
        "lock_wall" | "lock_live" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(false))),
        "lock_blur" => config::set(id, toml_edit::value((v.as_f64().unwrap_or(50.0) / 100.0).clamp(0.0, 1.0))),
        "lock_after" => config::set(id, toml_edit::value(v.as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0))),
        id if id == "shell_default" || id.starts_with("shell_free:") || id.starts_with("shell_shown:") => crate::off::set_shell(id, v),
        "panel_side" => set_side(id, v.as_str().unwrap_or("right")),
        "dash_side" => set_side(id, v.as_str().unwrap_or("bottom")),
        "bar_zone_left" | "bar_zone_mid" | "bar_zone_right" => config::set(id, toml_edit::value(v.as_str().filter(|v| bar::ZONES.iter().any(|z| z.0 == *v)).unwrap_or("none"))),
        "bar_edge" => config::set(id, toml_edit::value(v.as_str().unwrap_or("top"))),
        "bar_tdp" => config::set(id, toml_edit::value(v.as_str().unwrap_or("limit"))),
        "clock_12" | "clock_secs" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(false))),
        "clock_date" => config::set(id, toml_edit::value(v.as_str().unwrap_or("none"))),
        "bar_size" | "bar_size_pc" => bar_split().and_then(|()| config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0) / 100.0))),
        "dash_pc" | "dash_game" | "dash_hides" | "dash_apps" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(false))),
        "dash_thumbs" | "desk_thumbs" | "dash_style" | "dash_corners" | "dash_align" | "pc_center" | "start_profile" => config::set(id, toml_edit::value(v.as_str().unwrap_or_default())),
        "dash_size" | "dash_grow" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0) / 100.0)),
        "bar_pad" | "bar_pad_pc" | "edge_round" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(0.0))),
        "bar_corners" | "panel_corners" => config::set(id, toml_edit::value(v.as_str().unwrap_or("square"))),
        "bar_glass" | "panel_glass" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0) / 100.0)),
        "bar_blur" | "panel_blur" => {
            let r = config::set(id, toml_edit::value(v.as_bool().unwrap_or(false)));
            crate::theme::apply_hypr();
            r
        }
        "bar_spaces_size" | "card_zoom" | "panel_size" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0) / 100.0)),
        "start_style" => {
            let r = config::set(id, toml_edit::value(v.as_str().unwrap_or("win11")));
            crate::theme::apply_hypr();
            r
        }
        "start_size" | "start_height" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0).round() / 100.0)),
        "start_corners" | "notes_corners" | "list_corners" => config::set(id, toml_edit::value(v.as_str().unwrap_or("bar"))),
        "start_shape" | "notes_shape" | "list_shape" => {
            let r = config::set(id, toml_edit::value(v.as_str().unwrap_or("bubble")));
            crate::theme::apply_hypr();
            r
        }
        "start_top" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(8.0).round() as i64)),
        "switcher_blur" => config::set(id, toml_edit::value((v.as_f64().unwrap_or(0.0) / 100.0).clamp(0.0, 1.0))),
        "switcher_live" => config::set(id, toml_edit::value(v.as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0))),
        "bar_spaces_style" => config::set(id, toml_edit::value(v.as_str().unwrap_or("dots"))),
        "pc_shot" => config::set(id, toml_edit::value(v.as_str().unwrap_or("kadr"))),
        "mouse_speed_hl" => {
            let r = config::set(id, toml_edit::value((v.as_f64().unwrap_or(0.0).clamp(-100.0, 100.0)).round() / 100.0));
            crate::theme::apply_hypr();
            r
        }
        "mouse_natural" | "touchpad_natural" | "touchpad_tap" | "numlock" => {
            let r = config::set(id, toml_edit::value(v.as_bool().unwrap_or(false)));
            crate::theme::apply_hypr();
            r
        }
        "mouse_hold" => crate::swipes::set_hold(id, v.as_str().unwrap_or_default()),
        "key_delay" | "key_rate" => {
            let (lo, hi) = if id == "key_delay" { (150.0, 1000.0) } else { (5.0, 60.0) };
            let r = config::set(id, toml_edit::value(v.as_f64().unwrap_or(lo).round().clamp(lo, hi) as i64));
            crate::theme::apply_hypr();
            r
        }
        "cursor_theme" | "cursor_size" => {
            let r = if id == "cursor_theme" {
                config::set(id, toml_edit::value(v.as_str().unwrap_or("")))
            } else {
                config::set(id, toml_edit::value(v.as_f64().unwrap_or(24.0).round().clamp(16.0, 64.0) as i64))
            };
            crate::pointer::apply(&Config::load());
            r
        }
        "pc_border" => {
            let r = config::set(id, toml_edit::value(v.as_f64().unwrap_or(1.0).round().clamp(0.0, 5.0) as i64));
            crate::theme::apply_hypr();
            r
        }
        "pc_glow" => {
            let r = config::set(id, toml_edit::value(v.as_bool().unwrap_or(true)));
            crate::theme::apply_hypr();
            r
        }
        "pc_glow_size" => {
            let r = config::set(id, toml_edit::value(v.as_f64().unwrap_or(9.0).round().clamp(2.0, 40.0) as i64));
            crate::theme::apply_hypr();
            r
        }
        "pc_glow_strength" => {
            let r = config::set(id, toml_edit::value(v.as_f64().unwrap_or(44.0).clamp(5.0, 100.0) / 100.0));
            crate::theme::apply_hypr();
            r
        }
        "pc_glow_color" => {
            let r = config::set(id, toml_edit::value(if v.as_str() == Some("dark") { "dark" } else { "accent" }));
            crate::theme::apply_hypr();
            r
        }
        "pc_inactive" | "pc_dim" => {
            let (lo, hi) = if id == "pc_dim" { (0.0, 60.0) } else { (50.0, 100.0) };
            let r = config::set(id, toml_edit::value(v.as_f64().unwrap_or(hi).clamp(lo, hi) / 100.0));
            crate::theme::apply_hypr();
            r
        }
        "pc_close_launcher" | "level_card" | "desks_tidy" | "desks_keep_last" | "pc_canvas" | "pc_resize" | "layout_per_window" | "anim" => {
            let r = config::set(id, toml_edit::value(v.as_bool().unwrap_or(true)));
            crate::theme::apply_hypr();
            r
        }
        "pc_canvas_sticky" => {
            let r = config::set(id, toml_edit::value(v.as_str() == Some("sticky")));
            crate::theme::apply_hypr();
            r
        }
        "pc_canvas_shape" => {
            let r = config::set(id, toml_edit::value(config::shape(v.as_str().unwrap_or_default()).0));
            crate::theme::apply_hypr();
            r
        }
        "pc_gaps_in" | "pc_gaps_out" => {
            let n = v.as_f64().unwrap_or(0.0).round().clamp(0.0, 40.0) as i64;
            let r = config::set(id, toml_edit::value(if id == "pc_gaps_in" { n / 2 } else { n }));
            crate::theme::apply_hypr();
            r
        }
        "theme_accent" => {
            let r = config::set(id, toml_edit::value(v.as_str().unwrap_or("blue")));
            crate::theme::apply_hypr();
            r
        }
        "theme_round" => {
            let r = config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0) / 100.0));
            crate::theme::apply_hypr();
            r
        }
        "theme_space" | "theme_glass" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(100.0) / 100.0)),
        "theme_margin" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(0.0))),
        "bar_style" => config::set(id, toml_edit::value(v.as_str().unwrap_or("solid"))),
        "panel_style" => config::set(id, toml_edit::value(v.as_str().unwrap_or("sheet"))),
        "theme_blur" | "theme_backdrop_blur" => {
            let r = config::set(id, toml_edit::value(v.as_bool().unwrap_or(false)));
            crate::theme::apply_hypr();
            r
        }
        id if id.starts_with("bar_island_") => {
            let what = &id["bar_island_".len()..];
            let mut now = Config::load().bar_islands;
            now.retain(|i| i != what);
            if v.as_bool().unwrap_or(false) {
                now.push(what.to_owned());
            }
            let ordered: toml_edit::Array = bar::ITEMS.iter().map(|a| a.0).filter(|a| now.iter().any(|i| i == a)).collect();
            config::set("bar_islands", toml_edit::value(ordered))
        }
        "paddle1" | "paddle2" => config::set(id, toml_edit::value(v.as_str().unwrap_or("none"))),
        "finger_trigger" => config::set(id, toml_edit::value(v.as_str().unwrap_or("lens"))),
        id if id.starts_with("radial_") => {
            let what = &id["radial_".len()..];
            let mut now = Config::load()
                .radial_items
                .unwrap_or_else(|| radial::DEFAULT.iter().map(|s| s.to_string()).collect());
            now.retain(|i| i != what);
            if v.as_bool().unwrap_or(false) {
                now.push(what.to_owned());
            }
            // In the list's order.
            let ordered: toml_edit::Array =
                radial::ACTIONS.iter().map(|a| a.0).filter(|a| now.iter().any(|i| i == a)).collect();
            config::set("radial_items", toml_edit::value(ordered))
        }
        "finger_outline" | "finger_shadow" | "finger_glow" | "lens" => config::set(id, toml_edit::value(v.as_bool().unwrap_or_default())),
        "finger_opacity" => config::set(id, toml_edit::value((v.as_f64().unwrap_or(100.0) / 100.0 * 100.0).round() / 100.0)),
        "lens_zoom" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(200.0) / 100.0)),
        "lens_size" => config::set(id, toml_edit::value(v.as_f64().unwrap_or(240.0).round())),
        "mouse_speed" => config::set("mouse_speed", toml_edit::value(v.as_f64().unwrap_or(1500.0).round())),
        "scroll_speed" => config::set("scroll_speed", toml_edit::value(v.as_f64().unwrap_or(15.0).round())),
        "finger_speed" => config::set("finger_speed", toml_edit::value(v.as_f64().unwrap_or(1200.0).round())),
        "finger_curve" => config::set("finger_curve", toml_edit::value((v.as_f64().unwrap_or(20.0)).round() / 10.0)),
        id if id.starts_with("pad_click") => crate::remap::set_clicks(id, v).unwrap_or(Ok(())),
        "finger_press" => config::set("finger_press", toml_edit::value(v.as_f64().unwrap_or(50.0).round())),
        "finger_size" => config::set("finger_size", toml_edit::value(v.as_f64().unwrap_or(100.0).round() / 100.0)),
        "profile" => {
            let p = if v.as_str() == Some("pc") { "pc" } else { "game" };
            h.eval(&format!("padshell.set_profile(\"{p}\")")).await
        }
        _ => Ok(()),
    };
    match res {
        // lenta asks for the page again.
        Ok(()) => json!({}),
        Err(e) => json!({ "error": format!("{}: {e:#}", l.t("Not saved", "Не сохранено")) }),
    }
}

/// One of Hyprland's options as `j/getoption` gives it.
fn hl_option(key: &str) -> Value {
    crate::hypr::request_blocking(&format!("j/getoption {key}")).ok().and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default()
}

/// Mice, touchpads and keyboards plugged in: ours where set, else as now.
fn input_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let num = |k: &str| hl_option(k).as_object().and_then(|o| o.get("float").or(o.get("int")).and_then(Value::as_f64)).unwrap_or(0.0);
    let flag = |k: &str| {
        let j = hl_option(k);
        j["bool"].as_bool().or_else(|| j["int"].as_i64().map(|n| n != 0)).unwrap_or(false)
    };
    let speed = cfg.mouse_speed_hl.unwrap_or_else(|| num("input:sensitivity"));
    let mut items = json!([
        { "type": "text", "text": l.t(
            "For those plugged in. Until changed here they are as hyprland.lua sets them. The sticks' mouse keeps its own speed.",
            "Для подключённых устройств. Пока не изменены здесь, действует hyprland.lua. Мышь на стиках сохраняет свою скорость.") },
        { "type": "header", "text": l.t("Mouse", "Мышь") },
        { "type": "slider", "id": "mouse_speed_hl", "label": l.t("Pointer speed", "Скорость указателя"), "value": (speed * 100.0).round(), "min": -100, "max": 100, "step": 10, "unit": "%" },
        { "type": "toggle", "id": "mouse_natural", "label": l.t("Natural scrolling", "Естественная прокрутка"), "value": cfg.mouse_natural.unwrap_or_else(|| flag("input:natural_scroll")),
          "hint": l.t("The content follows the fingers, as on a phone", "Содержимое едет за пальцами, как на телефоне") },
        { "type": "header", "text": l.t("Touchpad", "Тачпад") },
        { "type": "toggle", "id": "touchpad_natural", "label": l.t("Natural scrolling", "Естественная прокрутка"), "value": cfg.touchpad_natural.unwrap_or_else(|| flag("input:touchpad:natural_scroll")) },
        { "type": "toggle", "id": "touchpad_tap", "label": l.t("Tap to click", "Нажатие касанием"), "value": cfg.touchpad_tap.unwrap_or_else(|| flag("input:touchpad:tap-to-click")) },
        { "type": "header", "text": l.t("Keyboard", "Клавиатура") },
        { "type": "toggle", "id": "numlock", "label": l.t("Num Lock on by itself", "Включать Num Lock автоматически"), "value": cfg.numlock.unwrap_or_else(|| flag("input:numlock_by_default")),
          "hint": l.t("At login and on each keyboard plugged in", "При входе и на каждой подключённой клавиатуре") },
        { "type": "header", "text": l.t("Keys held", "Удержание клавиш") },
        { "type": "slider", "id": "key_delay", "label": l.t("Repeat after", "Повтор через"), "value": cfg.key_delay.unwrap_or_else(|| num("input:repeat_delay") as i64),
          "min": 150, "max": 1000, "step": 50, "unit": l.t(" ms", " мс") },
        { "type": "slider", "id": "key_rate", "label": l.t("Repeats a second", "Повторов в секунду"), "value": cfg.key_rate.unwrap_or_else(|| num("input:repeat_rate") as i64),
          "min": 5, "max": 60, "step": 5, "unit": "" },
    ]);
    if let Some(all) = items.as_array_mut()
        && let Some(at) = all.iter().position(|i| i["id"] == "touchpad_tap").filter(|_| crate::swipes::touchpad())
    {
        all.insert(at + 1, json!({ "type": "link", "page": crate::swipes::PAGE, "label": l.t("Gestures", "Жесты"),
            "hint": l.t("Three and four fingers: workspaces, windows, the shell", "Три и четыре пальца: столы, окна, шелл"),
            "value": if crate::swipes::on(&cfg) { l.t("on", "вкл") } else { "" } }));
    }
    let mut page = json!({ "title": l.t("Mouse, touchpad and keys", "Мышь, тачпад и клавиши") });
    if let Some(all) = items.as_array_mut()
        && let Some(at) = all.iter().position(|i| i["id"] == "mouse_natural")
    {
        let mut held = crate::swipes::held_items(l, &cfg);
        held.push(json!({ "type": "link", "page": crate::swipes::HOLD, "label": l.t("In games", "В играх"), "value": "",
            "hint": l.t("Another button there, or none", "Там другая кнопка или никакой") }));
        // Till it is pressed.
        if crate::swipes::learning(&held) {
            page["refresh"] = 700.into();
        }
        all.splice(at + 1..at + 1, held);
    }
    page["items"] = items;
    page
}

fn keyboard_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let mut items = vec![
        json!({ "type": "text", "text": l.t(
            "Xbox + Y shows and hides the keyboard. It types into the window in front. Move it by its top bar, size it by the corner, or press L3 and use the stick (LB/RB for size).",
            "Xbox + Y показывает и прячет клавиатуру. Она печатает в окно на переднем плане. Двигать — за верхнюю полоску, размер — за уголок, или L3 и стик (LB/RB — размер).") }),
        json!({
            "type": "toggle", "id": "osk_auto",
            "label": l.t("Show by itself", "Показывать сама"),
            "value": cfg.osk_auto,
            "hint": l.t("When a text field takes the focus; hidden by hand, it waits till you leave the field",
                        "Когда в фокусе текстовое поле; если скрыть вручную, ждёт, пока фокус не уйдёт из поля")
        }),
        json!({
            "type": "toggle", "id": "osk_auto_keys",
            "label": l.t("Not with a keyboard", "Не при физической клавиатуре"),
            "value": cfg.osk_auto_keys, "disabled": !cfg.osk_auto,
            "hint": if crate::devices::keyboard() {
                l.t("One is connected now. Xbox + Y still shows it", "Сейчас она подключена. Xbox + Y всё равно покажет экранную")
            } else {
                l.t("None is connected now. Xbox + Y always shows it", "Сейчас её нет. Xbox + Y показывает экранную всегда")
            }
        }),
        json!({
            "type": "slider", "id": "osk_width",
            "label": l.t("Width", "Ширина"),
            "value": (crate::screen::named("").map_or(cfg.osk_width, |m| m.osk(&cfg)[0]) * 100.0).round(), "min": 30, "max": 100, "step": 5, "unit": "%",
            "hint": l.t("Of the screen's width; each screen has its own", "От ширины экрана; у каждого экрана своя")
        }),
        json!({
            "type": "choice", "id": "osk_theme",
            "label": l.t("Look", "Тема"),
            "value": cfg.osk_theme,
            "options": [
                { "value": "dark", "label": l.t("Dark", "Тёмная") },
                { "value": "light", "label": l.t("Light", "Светлая") },
                { "value": "glass", "label": l.t("Glass", "Стекло") },
                { "value": "black", "label": l.t("Black", "Чёрная") },
            ]
        }),
        json!({ "type": "toggle", "id": "osk_blur", "label": l.t("Blur", "Размытие"), "value": cfg.osk_blurred(), "disabled": cfg.osk_theme == "black",
                "hint": if cfg.osk_theme == "black" {
                    l.t("Nothing shows through the black one", "Сквозь чёрную тему ничего не видно")
                } else {
                    l.t("What is behind the keyboard shows through it, blurred", "Сквозь клавиатуру видно размытый фон")
                } }),
        json!({ "type": "toggle", "id": "osk_hints", "label": l.t("Pad buttons on the keys", "Кнопки пада на клавишах"), "value": cfg.osk_hints }),
    ];
    let on: Vec<&str> = OSK_LANGS.iter().zip(crate::osk::keys::CODES).filter(|(_, c)| cfg.osk_layouts.iter().any(|x| x == c)).map(|(n, _)| l.t(n.0, n.1)).collect();
    items.push(json!({ "type": "link", "page": "osk_langs", "label": l.t("Layouts", "Раскладки"), "hint": l.t("View switches them", "Переключает View"), "value": on.join(", ") }));
    let snap = match cfg.osk_snap.as_str() {
        "grid" => format!("{} {}×{}", l.t("sectors", "сектора"), cfg.osk_grid, cfg.osk_grid_rows),
        "edges" => l.t("edges and middle", "края и центр").to_owned(),
        _ => l.t("nowhere", "никуда").to_owned(),
    };
    items.push(json!({ "type": "link", "page": "osk_place", "label": l.t("Where it sticks", "Куда прилипает"), "value": snap }));
    items.push(json!({ "type": "header", "text": l.t("Layout", "Раскладка") }));
    items.push(json!({
        "type": "toggle", "id": "layout_per_window",
        "label": l.t("Its own in each window", "Своя в каждом окне"),
        "value": cfg.layout_per_window,
        "hint": l.t("A window keeps the layout it was left with; a new one opens with the first. On all keyboards at once",
                    "Окно помнит раскладку, с которой его оставили; новое открывается с первой. Сразу на всех клавиатурах")
    }));
    json!({ "title": l.t("Keyboard", "Клавиатура"), "items": items })
}

/// Where the keyboard comes to rest.
fn osk_place_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let items = vec![
        json!({
            "type": "choice", "id": "osk_snap",
            "label": l.t("Sticks to", "Прилипает"),
            "value": cfg.osk_snap,
            "options": [
                { "value": "grid", "label": l.t("Screen sectors", "К секторам экрана") },
                { "value": "edges", "label": l.t("Edges and middle", "К краям и центру") },
                { "value": "off", "label": l.t("Nowhere", "Никуда") },
            ],
            "hint": l.t("Where it comes to rest when let go", "Куда встаёт, когда её отпустили")
        }),
        json!({
            "type": "slider", "id": "osk_grid",
            "label": l.t("Sectors across", "Секторов по горизонтали"),
            "value": cfg.osk_grid, "min": 1, "max": 6, "step": 1,
            "disabled": cfg.osk_snap != "grid",
            "hint": l.t("3: left, middle, right; 1: always in the middle", "3 — слева, по центру, справа; 1 — всегда по центру")
        }),
        json!({
            "type": "slider", "id": "osk_grid_rows",
            "label": l.t("Sectors up", "Секторов по вертикали"),
            "value": cfg.osk_grid_rows, "min": 1, "max": 6, "step": 1,
            "disabled": cfg.osk_snap != "grid",
            "hint": l.t("3: bottom, middle, top; 1: always at the bottom", "3 — снизу, посередине, сверху; 1 — всегда снизу")
        }),
    ];
    json!({ "title": l.t("Where the keyboard sticks", "Куда прилипает клавиатура"), "items": items })
}

/// Beside `osk::keys::CODES`.
const OSK_LANGS: [(&str, &str); 12] = [
    ("English", "Английская"),
    ("Russian", "Русская"),
    ("Ukrainian", "Украинская"),
    ("German", "Немецкая"),
    ("French", "Французская"),
    ("Spanish", "Испанская"),
    ("Korean", "Корейская"),
    ("Japanese (kana)", "Японская (кана)"),
    ("Polish", "Польская"),
    ("Kazakh", "Казахская"),
    ("Uzbek", "Узбекская"),
    ("Hindi", "Хинди"),
];

fn osk_langs_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let mut items = vec![json!({ "type": "text", "text": l.t("View switches between those turned on.", "View переключает между включёнными.") })];
    for (i, code) in crate::osk::keys::CODES.iter().enumerate() {
        items.push(json!({
            "type": "toggle", "id": format!("osk_lang_{code}"),
            "label": l.t(OSK_LANGS[i].0, OSK_LANGS[i].1),
            "value": cfg.osk_layouts.iter().any(|c| c == code),
        }));
    }
    json!({ "title": l.t("Keyboard layouts", "Раскладки клавиатуры"), "items": items })
}

/// The monitors drawn as they stand, in mm: each beside the first one.
fn stand(all: &[((f64, f64), &str)]) -> Vec<[f64; 4]> {
    const GAP: f64 = 12.0;
    let Some(&((bw, bh), _)) = all.first() else { return Vec::new() };
    let (mut right, mut left, mut up, mut down) = (bw + GAP, -GAP, -GAP, bh + GAP);
    all.iter()
        .enumerate()
        .map(|(i, &((w, h), side))| {
            let (x, y) = match side {
                _ if i == 0 => (0.0, 0.0),
                "left" => {
                    left -= w + GAP;
                    (left + GAP, (bh - h) / 2.0)
                }
                "above" => {
                    up -= h + GAP;
                    ((bw - w) / 2.0, up + GAP)
                }
                "below" => {
                    down += h + GAP;
                    ((bw - w) / 2.0, down - h - GAP)
                }
                _ => {
                    right += w + GAP;
                    (right - w - GAP, (bh - h) / 2.0)
                }
            };
            [x, y, w, h]
        })
        .collect()
}

fn screen_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let pct = |s: f64| format!("{} %", (s * 100.0).round());
    let mut mons = crate::screen::monitors();
    let first = crate::screen::first_of(&mons).map(|m| m.name.clone());
    mons.sort_by_key(|m| (Some(&m.name) != first.as_ref(), !m.built_in()));
    let off = crate::screen::own_off();
    let own_name = l.t("Built-in screen", "Встроенный экран");
    let name = |m: &crate::screen::Mon| if m.built_in() { own_name.to_owned() } else { m.title.clone() };
    // The picture: which is which, as big as they are.
    let mut shapes: Vec<((f64, f64), &str)> = Vec::new();
    let mut options = Vec::new();
    if let Some((id, mm)) = &off {
        shapes.push((if mm.0 > 0.0 { *mm } else { (150.0, 90.0) }, ""));
        options.push(json!({ "value": id, "label": own_name, "note": l.t("off", "выключен"), "off": true }));
    }
    for m in &mons {
        let side = match (&off, mons.first()) {
            (Some(_), _) => cfg.place.get(&m.id).map_or("right", String::as_str),
            (None, Some(b)) if b.name != m.name => m.side(b),
            _ => "",
        };
        shapes.push((m.glass(), side));
        options.push(json!({ "value": m.id, "label": name(m), "note": format!("{}×{}", m.px.0, m.px.1) }));
    }
    for (o, r) in options.iter_mut().zip(stand(&shapes)) {
        o["box"] = json!(r);
    }
    let now = mons.iter().find(|m| m.focused).or(mons.first()).map(|m| m.id.clone()).unwrap_or_default();
    let mut items = vec![json!({ "type": "screens", "id": "screens", "value": now, "options": options })];
    let own_item = |id: &str| json!({ "type": "toggle", "id": "own_screen_off", "for": id,
        "label": l.t("Off with another screen", "Выключать при внешнем мониторе"), "value": cfg.own_screen_off,
        "hint": l.t("It comes back when the cable is pulled out", "Включится сам, когда монитор отключат") });
    let mut n = 0;
    let mut number = |name: &str| {
        n += 1;
        format!("{n} · {name}")
    };
    if let Some((id, _)) = &off {
        items.push(json!({ "type": "header", "for": id, "text": number(own_name) }));
        items.push(json!({ "type": "text", "for": id, "text": l.t("Off: another screen is plugged in.", "Выключен: подключён внешний монитор.") }));
        items.push(own_item(id));
    }
    for (k, m) in mons.iter().enumerate() {
        let mut own = vec![json!({ "type": "header", "text": number(&name(m)) })];
        let size = m.diag().map(|d| format!(", {d:.0} {}", l.t("in", "дюйм."))).unwrap_or_default();
        own.push(json!({ "type": "info", "label": m.name, "value": format!("{}×{}{size}, {:.0} {}", m.px.0, m.px.1, m.hz, l.t("Hz", "Гц")) }));
        own.push(json!({ "type": "choice", "id": format!("profile_on:{}", m.name), "label": l.t("Profile", "Профиль"), "value": crate::profile::of(&m.id), "options": [
            { "value": "game", "label": l.t("Game", "Игровой") },
            { "value": "pc", "label": l.t("PC", "ПК") },
        ] }));
        if m.built_in() {
            own.push(own_item(&m.id));
        }
        if k > 0 && off.is_none() {
            let to = match mons[0].built_in() {
                true => l.t("From the built-in screen", "Относительно встроенного экрана"),
                false => l.t("From the first screen", "Относительно первого экрана"),
            };
            own.push(json!({ "type": "choice", "id": format!("place:{}", m.id), "label": l.t("Where it stands", "Где стоит"), "value": m.side(&mons[0]), "options": [
                { "value": "left", "label": l.t("Left", "Слева") },
                { "value": "right", "label": l.t("Right", "Справа") },
                { "value": "above", "label": l.t("Above", "Сверху") },
                { "value": "below", "label": l.t("Below", "Снизу") },
            ], "hint": to }));
        }
        if m.rates.len() > 1 {
            let mut options = vec![json!({ "value": "", "label": l.t("As Hyprland has it", "Как настроено в Hyprland") })];
            options.extend(m.rates.iter().map(|r| json!({ "value": format!("{r:.2}"), "label": format!("{r:.0} {}", l.t("Hz", "Гц")) })));
            let value = cfg.hz.get(&m.id).and_then(|h| m.rates.iter().find(|r| (*r - h).abs() < 0.6)).map_or(String::new(), |r| format!("{r:.2}"));
            own.push(json!({ "type": "choice", "id": format!("hz:{}", m.id), "label": l.t("Refresh rate", "Частота"), "value": value, "options": options,
                "hint": if crate::saver::on() && cfg.saver_hz && m.built_in() { l.t("The saver holds 60 Hz now", "Сейчас экономия держит 60 Гц") } else { "" } }));
        }
        for (key, pc, label) in [
            ("scale_game", false, l.t("Scale in the game profile", "Масштаб в игровом профиле")),
            ("scale_pc", true, l.t("Scale in the PC profile", "Масштаб в профиле ПК")),
        ] {
            let mut options = vec![json!({ "value": "auto", "label": format!("{} ({})", l.t("Auto", "Авто"), pct(m.auto())) })];
            options.extend(m.choices().into_iter().map(|s| json!({ "value": format!("{s:.4}"), "label": pct(s) })));
            let value = m.chosen(&cfg, pc).map_or("auto".into(), |_| format!("{:.4}", m.wanted(&cfg, pc)));
            own.push(json!({ "type": "choice", "id": format!("{key}:{}", m.id), "label": label, "value": value, "options": options }));
        }
        for (key, game, label, hint) in [
            ("menu_zoom_game", true, l.t("Shell's size in the game profile", "Масштаб шелла в игровом профиле"),
             l.t("Until you change it, it follows the PC profile's, bigger on a monitor", "Пока не изменишь сам, идёт за масштабом ПК, на мониторе — крупнее него")),
            ("menu_zoom", false, l.t("Shell's size in the PC profile", "Масштаб шелла в профиле ПК"),
             l.t("The docks, menus, notifications: all but what has its own size. What is open now, when opened again", "Доки, меню, уведомления — всё, у чего не задан свой размер. Открытое сейчас изменится при новом открытии")),
        ] {
            own.push(json!({ "type": "slider", "id": format!("{key}:{}", m.id), "label": label,
                "value": (m.menu_zoom_in(&cfg, game) * 100.0).round(), "min": 50, "max": 200, "step": 5, "unit": "%", "hint": hint }));
        }
        own.push(json!({ "type": "slider", "id": format!("osk_width:{}", m.name), "label": l.t("Screen keyboard", "Экранная клавиатура"),
            "value": (m.osk(&cfg)[0] * 100.0).round(), "min": 30, "max": 100, "step": 5, "unit": "%",
            "hint": l.t("Of the screen's width", "От ширины экрана") }));
        for mut i in own {
            i["for"] = json!(m.id);
            items.push(i);
        }
    }
    items.push(json!({ "type": "header", "text": l.t("Night light", "Ночной свет") }));
    items.push(json!({ "type": "text", "text": l.t("The screens warmer: less blue light in the evening.", "Экраны теплее: меньше синего света вечером.") }));
    items.push(json!({ "type": "toggle", "id": "night", "label": l.t("Now", "Сейчас"), "value": cfg.night }));
    items.push(json!({ "type": "toggle", "id": "night_auto", "label": l.t("By the clock", "По расписанию"), "value": cfg.night_auto }));
    items.push(json!({ "type": "slider", "id": "night_from", "label": l.t("From", "С"), "value": cfg.night_from, "min": 0, "max": 23, "step": 1, "unit": ":00", "disabled": !cfg.night_auto }));
    items.push(json!({ "type": "slider", "id": "night_to", "label": l.t("Till", "До"), "value": cfg.night_to, "min": 0, "max": 23, "step": 1, "unit": ":00", "disabled": !cfg.night_auto }));
    items.push(json!({ "type": "slider", "id": "night_temp", "label": l.t("Warmth", "Теплота"), "value": cfg.night_temp, "min": 2500, "max": 6000, "step": 100, "unit": " K",
        "hint": l.t("Lower is warmer", "Чем меньше, тем теплее") }));
    items.push(json!({ "type": "header", "text": l.t("All screens", "Все экраны") }));
    items.push(json!({ "type": "choice", "id": "start_profile", "label": l.t("Profile at login", "Профиль при входе"), "value": cfg.start_profile, "options": [
        { "value": "auto", "label": l.t("Auto", "Авто") },
        { "value": "last", "label": l.t("As it was", "Как был") },
        { "value": "game", "label": l.t("Game", "Игровой") },
        { "value": "pc", "label": l.t("PC", "ПК") },
    ], "hint": l.t("Auto: the PC one when no gamepad is there, else as it was", "Авто: без геймпада — ПК, с ним — как был") }));
    items.push(json!({ "type": "choice", "id": "vrr", "label": l.t("Changing refresh rate (VRR)", "Переменная частота (VRR)"), "value": cfg.vrr, "options": [
        { "value": "", "label": l.t("As Hyprland has it", "Как настроено в Hyprland") },
        { "value": "off", "label": l.t("Off", "Выключена") },
        { "value": "full", "label": l.t("In full screen", "В полноэкранных играх") },
        { "value": "on", "label": l.t("Always", "Всегда") },
    ], "hint": l.t("The screen waits for the game's frames: smoother below the full rate", "Экран подстраивается под кадры игры: плавнее, когда она не вытягивает полную частоту") }));
    items.push(json!({ "type": "toggle", "id": "hdr", "label": l.t("HDR for programs", "HDR для программ"), "value": cfg.hdr.unwrap_or_else(|| crate::screen::auto_hdr() > 0),
        "hint": l.t("Full-screen games and videos may take the monitor to HDR. Off: it stays as it is, HDR is shown in usual colours",
                    "Полноэкранные игры и видео могут переводить монитор в HDR. Выключено — монитор не переключается, HDR показывается в обычных цветах") }));
    items.push(json!({ "type": "text", "text": l.t(
        "The scale is of programs; the shell and lenta keep their own size. Steam and other X11 programs learn it when they start: restart them after a change.",
        "Масштаб меняет размер программ, у шелла и Lenta он свой. Steam и другие программы X11 узнают его при запуске: после смены их надо перезапустить.") }));
    json!({ "title": l.t("Screen", "Экран"), "items": items })
}

fn notes_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let place = |id: &str, v: &str| json!({ "type": "choice", "id": id, "label": l.t("Place", "Положение"), "value": v, "options": [
        { "value": "top-left", "label": l.t("Top left", "Сверху слева") },
        { "value": "top", "label": l.t("Top", "Сверху по центру") },
        { "value": "top-right", "label": l.t("Top right", "Сверху справа") },
        { "value": "bottom-left", "label": l.t("Bottom left", "Снизу слева") },
        { "value": "bottom", "label": l.t("Bottom", "Снизу по центру") },
        { "value": "bottom-right", "label": l.t("Bottom right", "Снизу справа") },
    ] });
    let [game_as, game_size] = sized(l, &cfg, "notes_game_size", (50, 160), false);
    let [pc_as, pc_size] = sized(l, &cfg, "notes_pc_size", (50, 160), false);
    let which = || json!([
        { "value": "all", "label": l.t("All", "Все") },
        { "value": "important", "label": l.t("Important only", "Только важные") },
        { "value": "none", "label": l.t("None", "Никакие") },
    ]);
    use crate::steamnotes as sn;
    let guarded = sn::guarded();
    let steam = if !sn::here() {
        l.t("Needs the Steam helper: the pad-shell installer adds it", "Нужен помощник для Steam: его ставит установщик pad-shell")
    } else if !guarded {
        l.t("Turns the guard of port 8080 on too, which asks for the password", "Включит и защиту порта 8080, для неё нужен пароль")
    } else if cfg.notes_steam && !sn::port_open() {
        l.t("Start Steam anew for it to work", "Чтобы заработало, перезапустите Steam")
    } else {
        l.t("In place of its own; achievements, chat, battery and updates are important", "Вместо его плашек; достижения, чат, батарея и обновления считаются важными")
    };
    let guard = if cfg.steam_guard && sn::here() && !guarded {
        l.t("It is not up: turn it off and on again", "Сейчас не работает: выключите и включите снова")
    } else if cfg.steam_guard {
        l.t("Only the shell gets to Steam through it. Programs here cannot open a server of their own on 8080, other devices can",
            "Через него к Steam подключается только оболочка. Свой сервер на 8080 с этого устройства не открыть, с других можно")
    } else {
        l.t("The port is free for other programs; Steam's notifications need the guard",
            "Порт свободен для других программ; для уведомлений Steam защита нужна")
    };
    let [look, corners, round] = shape(l, "notes", &cfg.notes_shape, &cfg.notes_corners, &cfg,
        l.t("One sheet that grows out of the edge in place of separate cards", "Один лист, растущий из края, вместо отдельных карточек"), true);
    json!({ "title": l.t("Notifications", "Уведомления"), "items": [
        { "type": "text", "text": l.t(
            "New ones come up for a moment and then wait in the control panel.",
            "Новые ненадолго всплывают, а потом ждут в панели управления.") },
        { "type": "choice", "id": "notes_toast", "label": l.t("Come up", "Всплывают"), "value": cfg.notes_toast, "options": which() },
        { "type": "choice", "id": "notes_full", "label": l.t("Over full-screen games", "Поверх полноэкранных игр"), "value": cfg.notes_full, "options": which(),
          "hint": l.t("The rest are kept quietly", "Остальные тихо копятся в панели") },
        { "type": "slider", "id": "notes_time", "label": l.t("For", "Держатся"), "value": cfg.notes_time.round(), "min": 2, "max": 15, "step": 1, "unit": l.t("s", "с"),
          "hint": l.t("Important ones three times longer", "Важные втрое дольше") },
        { "type": "toggle", "id": "notes_stack", "label": l.t("In a stack", "Складывать в стопку"), "value": cfg.notes_stack,
          "hint": l.t("A tap or the mouse spreads it, a swipe puts all of it away", "Касание или мышь раскладывает, смахивание убирает всю") },
        { "type": "toggle", "id": "notes_by_app", "label": l.t("One card a program", "Одна карточка на программу"), "value": cfg.notes_by_app,
          "hint": l.t("A new one takes the place of the last, with how many there are", "Новое встаёт на место прошлого, со счётчиком") },
        { "type": "toggle", "id": "notes_steam", "label": l.t("Steam's too", "Показывать уведомления Steam"), "value": cfg.notes_steam, "hint": steam },
        { "type": "header", "text": l.t("Do not disturb", "Не беспокоить") },
        { "type": "text", "text": l.t(
            "They are kept in the list without coming up or sounding; important ones still come.",
            "Уведомления копятся в списке, не всплывая и без звука; важные всё равно приходят.") },
        { "type": "toggle", "id": "dnd", "label": l.t("Now", "Сейчас"), "value": cfg.dnd,
          "hint": l.t("Also in the notifications' list", "Есть и в списке уведомлений") },
        { "type": "toggle", "id": "dnd_full", "label": l.t("Over full-screen games", "Поверх полноэкранных игр"), "value": cfg.dnd_full },
        { "type": "toggle", "id": "dnd_night", "label": l.t("At night", "Ночью"), "value": cfg.dnd_night },
        { "type": "slider", "id": "dnd_from", "label": l.t("From", "С"), "value": cfg.dnd_from, "min": 0, "max": 23, "step": 1, "unit": ":00", "disabled": !cfg.dnd_night },
        { "type": "slider", "id": "dnd_to", "label": l.t("Till", "До"), "value": cfg.dnd_to, "min": 0, "max": 23, "step": 1, "unit": ":00", "disabled": !cfg.dnd_night },
        { "type": "toggle", "id": "steam_guard", "label": l.t("Guard of port 8080", "Защита порта 8080"), "value": cfg.steam_guard, "hint": guard },
        look, corners, round,
        { "type": "header", "text": l.t("In the game profile", "В игровом профиле") },
        place("notes_game_pos", &cfg.notes_game_pos), game_as, game_size,
        { "type": "header", "text": l.t("In the PC profile", "В профиле ПК") },
        place("notes_pc_pos", &cfg.notes_pc_pos), pc_as, pc_size,
        { "type": "button", "id": "sample", "label": l.t("How it looks", "Как это выглядит"), "text": l.t("Show one", "Показать пример"),
          "hint": l.t("In the profile on now; several make a stack", "В текущем профиле; несколько подряд лягут стопкой") },
    ] })
}

/// A made-up notification, sent as any program would.
fn notes_sample(l: &Lang) -> Value {
    let (title, body) = (l.t("A sample", "Пример"), l.t("This is how notifications look now", "Так сейчас выглядят уведомления"));
    let (ok, e) = crate::lenta_net::act(
        "busctl",
        &[
            "--user", "call", "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications",
            "Notify", "susssasa{sv}i", "pad-shell", "0", "", title, body, "0", "2", "transient", "b", "true", "x-pad-shell-sample", "b", "true", "--", "-1",
        ],
        5,
    );
    if ok { json!({}) } else { json!({ "error": e }) }
}

/// The profiles' docks, the same till now, each with settings of its own:
/// a change to one is not to show on the other.
fn bar_split() -> anyhow::Result<()> {
    let cfg = Config::load();
    if cfg.bar_size_pc.is_none() {
        config::set("bar_size_pc", toml_edit::value((cfg.bar_size as f64 * 100.0).round() / 100.0))?;
    }
    let game = cfg.bar_side(true);
    let list = |v: &[String]| toml_edit::value(v.iter().map(String::as_str).collect::<toml_edit::Array>());
    if cfg.bar_items_game.is_none() {
        config::set("bar_items_game", list(&game.items))?;
    }
    if cfg.bar_order_game.is_none() {
        config::set("bar_order_game", list(&game.order))?;
    }
    if cfg.bar_place_game.is_none() {
        let table: toml_edit::InlineTable = game.places.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(v.as_str()))).collect();
        config::set("bar_place_game", toml_edit::value(table))?;
    }
    if cfg.bar_parts_game.is_none() {
        config::set("bar_parts_game", toml_edit::value(game.count() as i64))?;
    }
    if cfg.bar_align_game.is_none() {
        config::set("bar_align_game", list(&game.aligns))?;
    }
    Ok(())
}

/// The dock of this profile with its items placed so (`dockedit`).
pub fn bar_save(game: bool, side: &BarSide) -> anyhow::Result<()> {
    bar_split()?;
    // The other's as they are: those that showed by themselves, being new,
    // are there to stay.
    let other = Config::load().bar_side(!game);
    let list = |v: &[String]| toml_edit::value(v.iter().map(String::as_str).collect::<toml_edit::Array>());
    let key = |k: &str, game: bool| if game { format!("{k}_game") } else { k.to_owned() };
    let table: toml_edit::InlineTable = side.places.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(v.as_str()))).collect();
    config::set_all([
        (key("bar_items", !game), list(&other.items)),
        (key("bar_items", game), list(&side.items)),
        (key("bar_order", game), list(&side.order)),
        (key("bar_place", game), toml_edit::value(table)),
        (key("bar_parts", game), toml_edit::value(side.count() as i64)),
        (key("bar_align", game), list(&side.aligns)),
        ("bar_seen".to_owned(), toml_edit::value(bar::ITEMS.iter().map(|i| i.0).collect::<toml_edit::Array>())),
    ])
}

fn theme_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let accents: Vec<Value> = crate::theme::ACCENTS.iter().map(|(id, en, ru, _)| json!({ "value": id, "label": l.t(en, ru) })).collect();
    let pct = |v: f32| (v * 100.0).round();
    let mut cursors = vec![json!({ "value": "", "label": l.t("As the system has it", "Как в системе") })];
    cursors.extend(crate::pointer::themes().into_iter().map(|(id, name)| json!({ "value": id, "label": name })));
    json!({ "title": l.t("Theme", "Тема"), "items": [
        { "type": "header", "text": l.t("Colour", "Цвет") },
        { "type": "choice", "look": "tiles", "id": "theme_accent", "value": cfg.theme_accent, "options": accents },
        { "type": "header", "text": l.t("Shape", "Форма") },
        { "type": "slider", "id": "theme_round", "label": l.t("Corners", "Скругление"), "value": pct(cfg.theme_round), "min": 0, "max": 200, "step": 10, "unit": "%",
          "hint": l.t("Windows' corners in the PC profile follow it", "Углы окон в профиле ПК следуют ему") },
        { "type": "slider", "id": "theme_space", "label": l.t("Room", "Отступы"), "value": pct(cfg.theme_space), "min": 60, "max": 160, "step": 10, "unit": "%",
          "hint": l.t("Inside panels and between their parts; a window shows it once opened again", "Внутри панелей и между их частями; окно примет их, когда откроется снова") },
        { "type": "slider", "id": "theme_margin", "label": l.t("Off the edges", "Отступ от краёв"), "value": cfg.theme_margin.round(), "min": 0, "max": 40, "step": 2, "unit": l.t("pt", "пт"),
          "hint": l.t("A bubble dock and a bubble control panel float off the screen's edges", "Док и панель управления в виде бабла отходят от краёв экрана") },
        { "type": "header", "text": l.t("Background", "Фон") },
        { "type": "slider", "id": "theme_glass", "label": l.t("Panels cover", "Плотность панелей"), "value": pct(cfg.theme_glass), "min": 30, "max": 100, "step": 5, "unit": "%",
          "hint": l.t("Less: what is under them shows through", "Меньше — сквозь них видно то, что под ними") },
        { "type": "toggle", "id": "theme_blur", "label": l.t("Blur under panels", "Размытие под панелями"), "value": cfg.theme_blur,
          "hint": l.t("The dock, the control panel, notifications; costs a little power", "Док, панель управления, уведомления; немного расходует энергию") },
        { "type": "toggle", "id": "theme_backdrop_blur", "label": l.t("Blur the screen behind the control panel", "Размывать экран за панелью управления"), "value": cfg.theme_backdrop_blur },
        { "type": "header", "text": l.t("Pointer", "Курсор") },
        { "type": "choice", "id": "cursor_theme", "label": l.t("Look", "Вид"), "value": cfg.cursor_theme, "options": cursors,
          "hint": l.t("Open programs take it once opened again", "Открытые программы примут его после перезапуска") },
        { "type": "slider", "id": "cursor_size", "label": l.t("Size", "Размер"), "value": if cfg.cursor_size > 0 { cfg.cursor_size } else { 24 },
          "min": 16, "max": 64, "step": 4, "unit": l.t(" px", " пикс") },
    ] })
}

/// The control panel's look and side.
fn panel_look_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let mut items = Vec::new();
    items.push(json!({ "type": "choice", "id": "panel_style", "label": l.t("Shape", "Вид"), "value": cfg.panel_style,
        "hint": l.t("A bubble keeps off the edges and takes the corners and margins of the theme", "Бабл отходит от краёв и берёт скругление и отступы темы"),
        "options": [
            { "value": "sheet", "label": l.t("The whole side", "Панель") },
            { "value": "bubble", "label": l.t("Bubble", "Бабл") },
        ] }));
    items.extend(corners(l, "panel_corners", &cfg.panel_corners, cfg.edge_round, true,
        l.t("Where the sheet meets the screen's edges, and the list of sections in the window", "У панели на стыке с краями экрана, в окне — у списка разделов")));
    items.push(json!({ "type": "choice", "id": "panel_side", "label": l.t("Comes from", "Выезжает"), "value": cfg.panel_side,
        "hint": if crate::devices::ally() {
            l.t("The right ASUS button, Xbox + Menu or a swipe down from the top", "Правая кнопка ASUS, Xbox + Menu или свайп сверху вниз").to_owned()
        } else {
            crate::hotkeys::hint(l, l.t("Super + A or Xbox + Menu", "Super + A или Xbox + Menu"), "Super + A", "panel")
        },
        "options": [
            { "value": "right", "label": l.t("The right", "Справа") },
            { "value": "left", "label": l.t("The left", "Слева") },
        ] }));
    items.extend(dash_offer(l, true));
    items.extend(sized(l, &cfg, "panel_size", (50, 160), false));
    let like = cfg.panel_like_dock();
    items.push(json!({ "type": "header", "text": l.t("Background", "Фон") }));
    items.push(json!({ "type": "toggle", "id": "panel_as_dock", "label": l.t("As the dock's", "Как у дока"), "value": cfg.panel_as_dock, "disabled": !cfg.bar,
        "hint": l.t("One background for both: no seam where they meet", "Один фон на двоих: на стыке нет границы") }));
    let glass = if like { cfg.bar_glass } else { cfg.panel_glass }.unwrap_or(cfg.theme_glass);
    items.push(json!({ "type": "slider", "id": "panel_glass", "label": l.t("Covers", "Плотность"), "disabled": like,
        "value": (glass * 100.0).round(), "min": 30, "max": 100, "step": 5, "unit": "%" }));
    items.push(json!({ "type": "toggle", "id": "panel_blur", "label": l.t("Blur", "Размытие"), "disabled": like, "value": cfg.blurs().1 }));
    json!({ "title": l.t("Control panel", "Панель управления"), "items": items })
}

/// How something that comes up stands, and its corners when it sticks.
fn shape(l: &Lang, what: &str, now: &str, round: &str, cfg: &Config, hint: &str, on: bool) -> [Value; 3] {
    let bare = !on || now != "stick";
    [
        json!({ "type": "choice", "id": format!("{what}_shape"), "label": l.t("Shape", "Вид"), "value": now, "hint": hint, "disabled": !on,
            "options": [
                { "value": "bubble", "label": l.t("Bubble", "Бабл") },
                { "value": "stick", "label": l.t("Sticks to the edges", "Прилипает к краям") },
            ] }),
        json!({ "type": "choice", "id": format!("{what}_corners"), "label": l.t("Corners", "Углы"), "value": round, "disabled": bare,
            "options": [
                { "value": "bar", "label": l.t("The dock bar's", "Как у док-панели") },
                { "value": "square", "label": l.t("Square", "Прямые") },
                { "value": "in", "label": l.t("Rounded in", "Скруглены внутрь") },
                { "value": "out", "label": l.t("Rounded out", "Скруглены наружу") },
            ] }),
        json!({ "type": "slider", "id": "edge_round", "label": l.t("Corners' radius", "Радиус углов"), "value": cfg.edge_round.round(),
            "disabled": bare || (if round == "bar" { &cfg.bar_corners } else { round }) == "square",
            "min": 4, "max": 40, "step": 2, "unit": l.t("pt", "пт"), "hint": l.t("One for all that meets the edges", "Общий для всего, что стоит у краёв") }),
    ]
}

/// The menu of the Super key.
fn start_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let whole = cfg.start_style == "ubuntu";
    let [same, size] = sized(l, &cfg, "start_size", (60, 150), false);
    let mut items = vec![
        json!({ "type": "choice", "id": "start_style", "label": l.t("Look", "Оформление"),
                "value": cfg.start_style,
                "hint": l.t("The Super key or the dock's button", "Клавиша Super или кнопка в доке"),
                "options": crate::start::STYLES.iter().map(|(v, n)| json!({ "value": v, "label": n })).collect::<Vec<_>>() }),
        same,
        size,
        json!({ "type": "slider", "id": "start_height", "label": l.t("Height, at most", "Высота, не больше"), "value": (cfg.start_height * 100.0).round(),
                "disabled": whole, "min": 40, "max": 100, "step": 5, "unit": "%", "hint": l.t("Of the room between the docks", "От места между доками") }),
    ];
    items.extend(shape(l, "start", &cfg.start_shape, &cfg.start_corners, &cfg,
        if whole { l.t("This look takes the whole screen", "Это оформление занимает весь экран") } else { l.t("One with the dock bar and the side it is at", "Одно целое с док-панелью и краем экрана") }, !whole));
    items.push(json!({ "type": "slider", "id": "start_top", "label": l.t("Most used in it", "Часто используемых в нём"),
                "value": cfg.start_top, "min": 4, "max": 18, "step": 1 }));
    // Its own button is the Ally's.
    items.extend(crate::devices::ally().then(|| [
        json!({ "type": "choice", "id": "pc_center", "label": l.t("The left ASUS button (Command Center)", "Левая кнопка ASUS (Command Center)"), "value": cfg.pc_center,
                "hint": l.t("In the PC profile; in the game one it does nothing", "В профиле ПК; в игровом она свободна"),
                "options": [
                    { "value": "start", "label": l.t("Apps menu", "Меню приложений") },
                    { "value": "none", "label": l.t("Nothing", "Ничего") },
                ] }),
    ]).into_iter().flatten());
    json!({ "title": l.t("Apps menu", "Меню приложений"), "items": items })
}

fn bar_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let mut items = vec![
        json!({ "type": "toggle", "id": "bar", "label": l.t("Dock bar", "Док-панель"), "value": cfg.bar,
                "hint": l.t("Big in the game profile, small in the PC one; windows keep clear of it",
                            "Крупная в игровом профиле, маленькая в ПК; окна её не заслоняют") }),
        json!({ "type": "choice", "id": "bar_edge", "label": l.t("Edge", "Край"), "value": cfg.bar_edge, "disabled": !cfg.bar,
                "options": [
                    { "value": "top", "label": l.t("Top", "Сверху") },
                    { "value": "bottom", "label": l.t("Bottom", "Снизу") },
                ] }),
        json!({ "type": "choice", "id": "bar_style", "label": l.t("Shape", "Вид"), "value": cfg.bar_style, "disabled": !cfg.bar,
                "hint": l.t("A bubble keeps off the edges and takes the corners and margins of the theme", "Бабл отходит от краёв и берёт скругление и отступы темы"),
                "options": [
                    { "value": "solid", "label": l.t("Edge to edge", "Сплошная") },
                    { "value": "bubble", "label": l.t("Bubble", "Бабл") },
                ] }),
    ];
    items.extend(corners(l, "bar_corners", &cfg.bar_corners, cfg.edge_round, cfg.bar && cfg.bar_style != "bubble",
        l.t("Where it meets the screen's edges; a bubble has the theme's", "На стыке с краями экрана; у бабла они от темы")));
    items.push(json!({ "type": "header", "text": l.t("Background", "Фон") }));
    items.push(json!({ "type": "slider", "id": "bar_glass", "label": l.t("Covers", "Плотность"), "disabled": !cfg.bar,
        "value": (cfg.bar_glass.unwrap_or(cfg.theme_glass) * 100.0).round(), "min": 30, "max": 100, "step": 5, "unit": "%",
        "hint": l.t("Less: the wallpaper shows through", "Меньше — сквозь док видно обои") }));
    items.push(json!({ "type": "toggle", "id": "bar_blur", "label": l.t("Blur", "Размытие"), "value": cfg.bar_blur.unwrap_or(cfg.theme_blur), "disabled": !cfg.bar,
        "hint": l.t("Shows better on a thinner background", "Заметнее при меньшей плотности") }));
    items.push(json!({ "type": "header", "text": l.t("Size and items", "Размер и элементы") }));
    let shown = |of: &[String]| bar::ITEMS.iter().filter(|i| of.iter().any(|x| x == i.0)).count();
    for (game, page, en, ru) in [(true, "bar_game", "Game profile", "Игровой профиль"), (false, "bar_pc", "PC profile", "Профиль ПК")] {
        let s = cfg.bar_side(game);
        items.push(json!({ "type": "link", "page": page, "label": l.t(en, ru), "value": if cfg.as_screen(if game { "bar_size" } else { "bar_size_pc" }) { shown(&s.items).to_string() } else { format!("{:.0}% · {}", s.size * 100.0, shown(&s.items)) },
            "hint": l.t("The dock's size there, its items and their places", "Размер дока в нём, элементы и их места") }));
    }
    items.push(json!({ "type": "link", "page": "bar_over", "label": l.t("Over full-screen apps and games", "Поверх полноэкранных приложений и игр"), "value": shown(&cfg.bar_islands).to_string(),
        "hint": l.t("Islands in place of the bar", "Островки вместо панели") }));
    items.push(json!({ "type": "header", "text": l.t("Wheel and drag on it", "Прокрутка и перетягивание на доке") }));
    items.push(json!({ "type": "text", "text": l.t("The wheel, two fingers on a touchpad, or a drag along the dock", "Колесо, два пальца на тачпаде или перетягивание вдоль дока") }));
    let zones: Vec<_> = bar::ZONES.iter().map(|z| json!({ "value": z.0, "label": l.t(z.1, z.2) })).collect();
    for (id, en, ru, v) in [("bar_zone_left", "Left third", "Левая треть", &cfg.bar_zone_left), ("bar_zone_mid", "Middle", "Середина", &cfg.bar_zone_mid), ("bar_zone_right", "Right third", "Правая треть", &cfg.bar_zone_right)] {
        items.push(json!({ "type": "choice", "id": id, "label": l.t(en, ru), "value": v, "options": zones, "disabled": !cfg.bar }));
    }
    items.push(json!({ "type": "toggle", "id": "level_card", "label": l.t("A card for volume and brightness", "Карточка громкости и яркости"), "value": cfg.level_card,
        "hint": l.t("When they change past the control panel: here, by keys, by another program", "Когда их меняют не из панели: на доке, клавишами, другой программой") }));
    items.push(json!({ "type": "header", "text": l.t("Its menus: the tray, notifications and cards", "Меню лотка, уведомления и карточки") }));
    items.extend(sized(l, &cfg, "card_zoom", (50, 250), false));
    items.extend(shape(l, "list", &cfg.list_shape, &cfg.list_corners, &cfg, l.t("One with the dock bar they come from", "Одно целое с док-панелью, из которой выходят"), cfg.bar));
    json!({ "title": l.t("Dock bar", "Док-панель"), "items": items })
}

/// The apps dock was asked for on the control panel's side, or the other way
/// round: the page then offers to change their places.
fn dash_wish() -> std::path::PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(crate::profile::state_dir, Into::into);
    dir.join("pad-shell-dash-wish")
}

/// The dock to the panel's side, the panel across from it.
fn dash_swap() -> Result<()> {
    let panel = if Config::load().panel_side == "left" { "left" } else { "right" };
    config::set("dash_side", toml_edit::value(panel))?;
    config::set("panel_side", toml_edit::value(if panel == "left" { "right" } else { "left" }))
}

/// The side of either of them: set, unless the other one is there.
fn set_side(id: &str, to: &str) -> Result<()> {
    let cfg = Config::load();
    let _ = std::fs::remove_file(dash_wish());
    let there = if id == "dash_side" { to == cfg.panel_side } else { to == cfg.dash_edge() && (cfg.dash_pc || cfg.dash_game) };
    if there {
        std::fs::write(dash_wish(), to)?;
        return Ok(());
    }
    config::set(id, toml_edit::value(to))
}

/// The offer, for a few minutes after it was asked for.
fn dash_offer(l: &Lang, panel: bool) -> Vec<Value> {
    let fresh = std::fs::metadata(dash_wish()).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() < 180));
    if !fresh {
        return Vec::new();
    }
    let left = Config::load().panel_side == "left";
    let (words, hint) = match (panel, left) {
        (false, true) => (("The control panel is on the left", "Слева стоит панель управления"), ("The dock goes left, the panel right", "Док встанет слева, панель — справа")),
        (false, false) => (("The control panel is on the right", "Справа стоит панель управления"), ("The dock goes right, the panel left", "Док встанет справа, панель — слева")),
        (true, true) => (("The apps dock is on the right", "Справа стоит док приложений"), ("The panel goes right, the dock left", "Панель встанет справа, док — слева")),
        (true, false) => (("The apps dock is on the left", "Слева стоит док приложений"), ("The panel goes left, the dock right", "Панель встанет слева, док — справа")),
    };
    vec![
        json!({ "type": "button", "id": "dash_swap", "label": l.t(words.0, words.1), "hint": l.t(hint.0, hint.1), "text": l.t("Change places", "Поменять местами") }),
        json!({ "type": "button", "id": "dash_keep", "label": l.t("Or leave them", "Или ничего не менять"), "text": l.t("Leave", "Оставить") }),
    ]
}

/// The dock of programs on a side of the screen.
/// Pictures of windows in one of the places that have them.
fn thumbs(l: &Lang, id: &str, now: &str, off: bool, name: (&str, &str), hint: &str) -> Value {
    json!({ "type": "choice", "id": id, "label": l.t(name.0, name.1), "value": now, "disabled": off, "hint": hint,
            "options": crate::thumbs::MODES.iter().map(|(id, en, ru)| json!({ "value": id, "label": l.t(en, ru) })).collect::<Vec<_>>() })
}

fn dash_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let off = !cfg.dash_pc && !cfg.dash_game;
    let pct = |v: f32| (v * 100.0).round();
    let side = cfg.dash_edge();
    let flat = side == "top" || side == "bottom";
    let [same, size] = sized(l, &cfg, "dash_size", (50, 200), off);
    let mut items = vec![
        json!({ "type": "toggle", "id": "dash_pc", "label": l.t("In the PC profile", "В профиле ПК"), "value": cfg.dash_pc,
                "hint": l.t("Pinned and running programs along an edge of the screen", "Закреплённые и запущенные приложения у края экрана") }),
        json!({ "type": "toggle", "id": "dash_game", "label": l.t("In the game profile", "В игровом профиле"), "value": cfg.dash_game,
                "hint": l.t("Full-screen games cover it", "Полноэкранные игры его закрывают") }),
        json!({ "type": "choice", "id": "dash_side", "label": l.t("Side", "Сторона"), "value": side, "disabled": off,
                "options": [
                    { "value": "bottom", "label": l.t("Bottom", "Снизу") },
                    { "value": "left", "label": l.t("Left", "Слева") },
                    { "value": "right", "label": l.t("Right", "Справа") },
                    { "value": "top", "label": l.t("Top", "Сверху") },
                ] }),
        json!({ "type": "choice", "id": "dash_style", "label": l.t("Shape", "Вид"), "value": cfg.dash_style, "disabled": off,
                "options": [
                    { "value": "bubble", "label": l.t("Bubble", "Бабл") },
                    { "value": "compact", "label": l.t("Compact", "Компактный") },
                    { "value": "solid", "label": l.t("Edge to edge", "Во всю ширину") },
                ], "hint": l.t("Compact stands on the edge and grows with its icons", "Компактный стоит на краю и расширяется вместе с иконками") }),
        json!({ "type": "choice", "id": "dash_corners", "label": l.t("Corners", "Углы"), "value": cfg.dash_corners, "disabled": off || cfg.dash_style == "bubble",
                "hint": l.t("Where it meets the screen's edges and the control panel", "На стыке с краями экрана и панелью управления"),
                "options": [
                    { "value": "bar", "label": l.t("The dock bar's", "Как у док-панели") },
                    { "value": "square", "label": l.t("Square", "Прямые") },
                    { "value": "in", "label": l.t("Rounded in", "Скруглены внутрь") },
                    { "value": "out", "label": l.t("Rounded out", "Скруглены наружу") },
                ] }),
        json!({ "type": "slider", "id": "edge_round", "label": l.t("Corners' radius", "Радиус углов"), "value": cfg.edge_round.round(),
                "disabled": off || cfg.dash_style == "bubble" || (if cfg.dash_corners == "bar" { &cfg.bar_corners } else { &cfg.dash_corners }) == "square",
                "min": 4, "max": 40, "step": 2, "unit": l.t("pt", "пт"), "hint": l.t("One for all that meets the edges", "Общий для всего, что стоит у краёв") }),
        json!({ "type": "choice", "id": "dash_align", "label": l.t("Icons", "Иконки"), "value": cfg.dash_align, "disabled": off,
                "options": [
                    { "value": "left", "label": if flat { l.t("Left", "Слева") } else { l.t("At the top", "Сверху") } },
                    { "value": "center", "label": l.t("Middle", "По центру") },
                    { "value": "right", "label": if flat { l.t("Right", "Справа") } else { l.t("At the bottom", "Снизу") } },
                ] }),
        same,
        size,
        json!({ "type": "slider", "id": "dash_grow", "label": l.t("Icons grow", "Увеличение иконок"), "disabled": off,
                "value": pct(cfg.dash_grow), "min": 100, "max": 220, "step": 10, "unit": "%",
                "hint": l.t("Under the pointer or a finger; 100% is off", "Под курсором или пальцем; 100% — выключено") }),
        json!({ "type": "toggle", "id": "dash_hides", "label": l.t("Hide while there are windows", "Прятать, когда есть окна"), "value": cfg.dash_hides, "disabled": off,
                "hint": l.t("The pointer or a tap at the screen's edge brings it back", "Вернётся, если подвести курсор к краю или коснуться его") }),
        json!({ "type": "toggle", "id": "dash_apps", "label": l.t("Apps menu button", "Кнопка меню приложений"), "value": cfg.dash_apps, "disabled": off }),
        thumbs(l, "dash_thumbs", &cfg.dash_thumbs, off, ("Windows' thumbnails", "Миниатюры окон"),
               l.t("Under the pointer: a click goes to the window, the cross closes it", "При наведении на иконку. Нажатие ведёт к окну, крестик его закрывает")),
        json!({ "type": "text", "text": l.t(
            "The right button or a long touch on an icon: its windows, pin, close. Pinned ones can be dragged about. The background is the dock bar's.",
            "Правая кнопка или долгое касание по иконке: её окна, закрепить, закрыть. Закреплённые можно перетаскивать. Фон — как у док-панели.") }),
    ];
    items.splice(3..3, dash_offer(l, false));
    json!({ "title": l.t("Apps dock", "Док приложений"), "items": items })
}

/// How a bar or a sheet meets the screen's edges; the radius is one for all.
fn corners(l: &Lang, id: &str, now: &str, round: f32, on: bool, hint: &str) -> [Value; 2] {
    [
        json!({ "type": "choice", "id": id, "label": l.t("Corners", "Углы"), "value": now, "disabled": !on,
            "hint": hint,
            "options": [
                { "value": "square", "label": l.t("Square", "Прямые") },
                { "value": "in", "label": l.t("Rounded in", "Скруглены внутрь") },
                { "value": "out", "label": l.t("Rounded out", "Скруглены наружу") },
            ] }),
        json!({ "type": "slider", "id": "edge_round", "label": l.t("Corners' radius", "Радиус углов"), "value": round.round(), "disabled": !on || now == "square",
            "min": 4, "max": 40, "step": 2, "unit": l.t("pt", "пт"), "hint": l.t("One for all that meets the edges", "Общий для всего, что стоит у краёв") }),
    ]
}

/// The dock in one of the profiles: its size and items, each with its place.
fn bar_side_page(l: &Lang, game: bool) -> Value {
    let cfg = Config::load();
    let side = cfg.bar_side(game);
    let (size, pad, edit) = if game { ("bar_size", "bar_pad", bar::EDIT_GAME) } else { ("bar_size_pc", "bar_pad_pc", bar::EDIT_PC) };
    let [same, own] = sized(l, &cfg, size, (50, 200), !cfg.bar);
    let mut items = vec![
        same,
        own,
        json!({ "type": "slider", "id": pad, "label": l.t("Room above and below", "Отступы сверху и снизу"), "disabled": !cfg.bar,
                "value": side.pad.round(), "min": 0, "max": 12, "step": 1, "unit": l.t("pt", "пт"),
                "hint": l.t("Between its items and its edges", "От содержимого до краёв дока") }),
        json!({ "type": "header", "text": l.t("Items", "Элементы") }),
    ];
    items.push(json!({ "type": "button", "id": edit, "label": l.t("Place them on the dock", "Расставить на доке"), "text": l.t("Open", "Открыть"), "disabled": !cfg.bar,
        "hint": l.t("What shows, where, and how many parts the dock is divided into", "Что показывать и где, и на сколько частей поделён док") }));
    for (id, en, ru) in bar::ITEMS.iter().filter(|i| side.shows(i.0)) {
        if matches!(*id, "clock" | "tdp") {
            items.push(json!({ "type": "header", "text": l.t(en, ru) }));
        }
        if *id == "clock" {
            items.push(json!({ "type": "choice", "id": "clock_date", "label": l.t("Beside the time", "Рядом со временем"), "value": cfg.clock_date, "disabled": !cfg.bar,
                "options": [
                    { "value": "none", "label": l.t("Nothing", "Ничего") },
                    { "value": "weekday", "label": l.t("The weekday", "День недели") },
                    { "value": "date", "label": l.t("The date", "Дата") },
                    { "value": "full", "label": l.t("Weekday and date", "День недели и дата") },
                ] }));
            items.push(json!({ "type": "toggle", "id": "clock_12", "label": l.t("12 hours (AM/PM)", "12 часов (AM/PM)"), "value": cfg.clock_12, "disabled": !cfg.bar }));
            items.push(json!({ "type": "toggle", "id": "clock_secs", "label": l.t("Seconds", "Секунды"), "value": cfg.clock_secs, "disabled": !cfg.bar }));
        }
        if *id == "tdp" {
            items.push(json!({ "type": "choice", "id": "bar_tdp", "label": l.t("TDP shows", "TDP показывает"), "value": cfg.bar_tdp, "disabled": !cfg.bar,
                "hint": l.t("The chip's watts; the screen and the rest are on top", "Ватты процессора с графикой, без экрана и остального"),
                "options": [
                    { "value": "limit", "label": l.t("The limit", "Лимит") },
                    { "value": "draw", "label": l.t("What it takes now", "Потребление") },
                    { "value": "both", "label": l.t("Both: taken / limit", "Потребление / лимит") },
                ] }));
        }
    }
    json!({ "title": if game { l.t("Dock: game profile", "Док в игровом профиле") } else { l.t("Dock: PC profile", "Док в профиле ПК") }, "items": items })
}

/// What is left of the dock over a full-screen app.
fn bar_over_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let mut items = Vec::new();
    items.push(json!({ "type": "text", "text": l.t(
        "There the bar gives way to islands: the items chosen here, each on its own, just to look at: touches go to the app under them.",
        "Там вместо панели — островки: выбранные здесь элементы, каждый отдельно. На них можно только смотреть: нажатия уходят приложению под ними.") }));
    for (id, en, ru) in bar::ITEMS {
        items.push(json!({ "type": "toggle", "id": format!("bar_island_{id}"), "label": l.t(en, ru),
                           "value": cfg.bar_islands.iter().any(|i| i == id), "disabled": !cfg.bar }));
    }
    json!({ "title": l.t("Over full-screen apps", "Поверх полноэкранных"), "items": items })
}

fn paddles_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let options = json!([
        { "value": "desk", "label": l.t("PC layout on/off", "Режим ПК вкл/выкл") },
        { "value": "previous", "label": l.t("The app before", "Предыдущее приложение") },
        { "value": "menu", "label": l.t("App switcher", "Переключатель приложений") },
        { "value": "home", "label": l.t("Launcher", "Лаунчер") },
        { "value": "keyboard", "label": l.t("Keyboard", "Клавиатура") },
        { "value": "screenshot", "label": l.t("Screenshot", "Скриншот") },
        { "value": "record", "label": l.t("Screen recording", "Запись экрана") },
        { "value": "none", "label": l.t("Nothing", "Ничего") },
    ]);
    // Given something else on the hotkeys page: that too.
    let with = |now: &str| {
        let mut o = options.as_array().cloned().unwrap_or_default();
        if !o.iter().any(|x| x["value"] == now) {
            o.push(json!({ "value": now, "label": crate::hotkeys::name(&cfg, now) }));
        }
        o
    };
    let items = vec![
        json!({ "type": "choice", "id": "paddle1", "label": l.t("Left paddle", "Левый лепесток"), "value": cfg.paddle1, "options": with(&cfg.paddle1) }),
        json!({ "type": "choice", "id": "paddle2", "label": l.t("Right paddle", "Правый лепесток"), "value": cfg.paddle2, "options": with(&cfg.paddle2) }),
        json!({ "type": "text", "text": l.t("Any other action, a program or a script: in \"Hotkeys\".", "Любое другое действие, приложение или скрипт — в «Горячих клавишах».") }),
    ];
    json!({ "title": l.t("Paddles", "Лепестки"), "items": items })
}

/// The pad as keyboard and mouse.
fn desk_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let sticks = |bumper: &str| {
        json!([
            { "value": "mouse", "label": l.t("Pointer", "Курсор") },
            { "value": "scroll", "label": l.t("Scroll", "Прокрутка") },
            { "value": "finger", "label": format!("{} ({bumper} {})", l.t("Finger", "Палец"), l.t("touches", "касается")) },
            { "value": "none", "label": l.t("Nothing", "Ничего") },
        ])
    };
    let items = vec![
        json!({ "type": "choice", "id": "desk_left", "label": l.t("Left stick", "Левый стик"), "value": cfg.desk_left, "options": sticks("LB") }),
        json!({ "type": "choice", "id": "desk_right", "label": l.t("Right stick", "Правый стик"), "value": cfg.desk_right, "options": sticks("RB") }),
        json!({ "type": "text", "text": l.t(
            "The pad as keyboard and mouse, as on the Steam Deck; games get nothing from it meanwhile, Xbox chords still work. Sticks: as set above (a finger's bumper touches instead of its key, its lower trigger does what it does for fingers). RT: left click (hold to drag), LT: right click (unless their stick is a finger), R3: middle click. D-pad: arrows. A: Enter, B: Esc, X: Backspace, Y: Space. LB/RB: back/forward (Alt + arrows). View: Tab, Menu: context menu.",
            "Геймпад как клавиатура и мышь, как на Steam Deck; игры в это время его не получают, сочетания с Xbox работают. Стики — как выбрано выше (у пальца верхний курок касается вместо своей клавиши, а нижний делает то же, что у пальца: лупа или меню). RT — левый клик (удержание — перетаскивание), LT — правый клик (если их стик не палец), R3 — средний. Крестовина — стрелки. A — Enter, B — Esc, X — Backspace, Y — пробел. LB/RB — назад/вперёд (Alt + стрелки). View — Tab, Menu — контекстное меню.") }),
    ];
    json!({ "title": l.t("PC layout", "Режим ПК"), "items": items })
}

/// How the sticks' fingers look.
fn finger_look_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let items = vec![
        json!({
            "type": "choice", "id": "finger_style", "label": l.t("Shape", "Форма"), "value": cfg.finger_style,
            "options": [
                { "value": "ring", "label": l.t("Ring", "Кольцо") },
                { "value": "dot", "label": l.t("Dot", "Точка") },
                { "value": "target", "label": l.t("Ring and dot", "Кольцо с точкой") },
                { "value": "cross", "label": l.t("Crosshair", "Прицел") },
                { "value": "halo", "label": l.t("Soft spot", "Мягкое пятно") },
            ]
        }),
        json!({
            "type": "choice", "id": "finger_color", "label": l.t("Colour", "Цвет"), "value": cfg.finger_color,
            "hint": l.t("The left stick's finger is a little warmer", "Палец левого стика чуть теплее"),
            "options": [
                { "value": "white", "label": l.t("White", "Белый") },
                { "value": "blue", "label": l.t("Blue", "Синий") },
                { "value": "green", "label": l.t("Green", "Зелёный") },
                { "value": "yellow", "label": l.t("Yellow", "Жёлтый") },
                { "value": "pink", "label": l.t("Pink", "Розовый") },
                { "value": "red", "label": l.t("Red", "Красный") },
            ]
        }),
        json!({ "type": "toggle", "id": "finger_outline", "label": l.t("Dark edge", "Тёмная обводка"), "value": cfg.finger_outline,
                "hint": l.t("Shows on light pictures", "Видно на светлом") }),
        json!({ "type": "toggle", "id": "finger_shadow", "label": l.t("Shadow", "Тень"), "value": cfg.finger_shadow }),
        json!({ "type": "toggle", "id": "finger_glow", "label": l.t("Glow", "Свечение"), "value": cfg.finger_glow }),
        json!({
            "type": "slider", "id": "finger_opacity", "label": l.t("Opacity", "Непрозрачность"),
            "value": (cfg.finger_opacity * 100.0).round(), "min": 30, "max": 100, "step": 5, "unit": "%"
        }),
    ];
    json!({ "title": l.t("Circle look", "Вид кружков"), "items": items })
}

/// What the radial menu offers.
fn radial_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let on = cfg.finger_trigger.as_deref() == Some("menu");
    let mut items = Vec::new();
    if !on {
        items.push(json!({ "type": "text", "text": l.t(
            "It opens on the lower trigger: choose the radial menu for it on the \"Lower trigger\" page.",
            "Открывается нижним курком: выбери для него радиальное меню на странице «Нижний курок».") }));
    }
    let items_now = cfg.radial_items.clone().unwrap_or_else(|| radial::DEFAULT.iter().map(|s| s.to_string()).collect());
    for (id, en, ru) in radial::ACTIONS {
        items.push(json!({
            "type": "toggle", "id": format!("radial_{id}"), "label": l.t(en, ru),
            "value": items_now.iter().any(|i| i == id), "disabled": !on
        }));
    }
    json!({ "title": l.t("Radial menu", "Радиальное меню"), "items": items })
}

fn finger_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let (right, left) = cfg.stick_modes();
    let modes = |side_bumper: &str| {
        json!([
            { "value": "none", "label": l.t("Nothing: left to games", "Ничего: остаётся играм") },
            { "value": "finger", "label": format!("{} ({side_bumper} {})", l.t("Finger", "Палец"), l.t("touches", "касается")) },
            { "value": "mouse", "label": format!("{} ({side_bumper} {})", l.t("Mouse", "Мышь"), l.t("clicks", "кликает")) },
            { "value": "scroll", "label": l.t("Scroll", "Прокрутка") },
        ])
    };
    let mut items: Vec<Value> = vec![
        json!({ "type": "text", "text": l.t(
            "Xbox + R3 turns stick modes on and off. Finger: a circle, the bumper on its side touches (tap, hold, drag; two fingers with both sticks). Mouse: the pointer, the bumper clicks, pressing the stick is the right button. Scroll: a wheel both ways. Nothing: the stick stays the game's.",
            "Xbox + R3 включает и выключает режимы стиков. Палец — кружок, верхний курок с той же стороны касается (тап, удержание, перетаскивание; с двумя стиками — два пальца). Мышь — курсор, верхний курок кликает, нажатие стика — правая кнопка. Прокрутка — колёсико в обе стороны. Ничего — стик остаётся у игры.") }),
        json!({ "type": "choice", "id": "stick_left", "label": l.t("Left stick", "Левый стик"), "value": left, "options": modes("LB") }),
        json!({ "type": "choice", "id": "stick_right", "label": l.t("Right stick", "Правый стик"), "value": right, "options": modes("RB") }),
        json!({ "type": "link", "page": crate::presets::PAGE, "label": l.t("Presets", "Пресеты"), "value": l.t("Xbox + L3: the next one", "Xbox + L3 — следующий") }),
        json!({ "type": "link", "page": "desk", "label": l.t("PC layout", "Режим ПК"), "value": "", "hint": l.t("The pad as keyboard and mouse", "Геймпад как клавиатура и мышь") }),
        json!({ "type": "header", "text": l.t("How they work", "Как они работают") }),
        json!({ "type": "link", "page": "finger_set", "label": l.t("Finger", "Палец"), "value": "", "hint": l.t("Speed, the circle, trackpads", "Скорость, кружок, трекпады") }),
        json!({ "type": "link", "page": "finger_low", "label": l.t("Lower trigger", "Нижний курок"), "value": match trigger(&cfg) {
            "lens" => l.t("Magnifier", "Лупа"),
            "menu" => l.t("Radial menu", "Радиальное меню"),
            _ => l.t("Nothing", "Ничего"),
        } }),
        json!({ "type": "link", "page": "finger_mouse", "label": l.t("Mouse and scroll", "Мышь и прокрутка"), "value": "", "hint": l.t("Speeds and precision", "Скорость и точность") }),
    ];
    // What isn't there is left out (with neither, all is shown).
    let (pad, touch) = (crate::devices::pad(), crate::devices::touchscreen());
    if touch && !pad {
        items.clear();
    }
    // The mouse does the edges' swipes too: they are always here.
    if !items.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("Screen edges", "Края экрана") }));
    }
    items.extend(touch_items(l, &cfg));
    json!({ "title": l.t("Sticks and touch", "Стики и касания"), "items": items })
}

/// What a finger's lower trigger does.
fn trigger(cfg: &Config) -> &str {
    cfg.finger_trigger.as_deref().unwrap_or(if cfg.lens { "lens" } else { "none" })
}

fn finger_set_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let mut items = vec![
        json!({ "type": "text", "text": l.t(
            "A Steam Controller's trackpads are fingers by themselves, with these settings: slide to move, press on the trackpad to touch. A DualSense's touchpad too, each half a finger. They can be a mouse or a wheel instead, on the desktop too: Gamepad in games. Where Steam rules the pad, they are Steam's.",
            "Трекпады Steam Controller — пальцы сами по себе, с этими же настройками: веди, чтобы двигать, надави на трекпад, чтобы коснуться. Тачпад DualSense тоже: каждая половина — свой палец. Их можно сделать мышью или прокруткой, это действует и на рабочем столе: «Геймпад в играх». Где геймпадом управляет Steam, трекпады остаются ему.") }),
        json!({
            "type": "slider", "id": "finger_speed",
            "label": l.t("Speed", "Скорость"),
            "value": cfg.finger_speed.round(), "min": 300, "max": 4000, "step": 100,
            "unit": l.t(" px/s", " пикс/с"),
            "hint": l.t("Stick pushed all the way", "Стик отклонён до упора")
        }),
        json!({
            "type": "slider", "id": "finger_size",
            "label": l.t("Circle size", "Размер кружка"),
            "value": (cfg.finger_size * 100.0).round(), "min": 50, "max": 250, "step": 10, "unit": "%"
        }),
        json!({
            "type": "slider", "id": "finger_press",
            "label": l.t("Press on a trackpad", "Сила нажатия на трекпад"),
            "value": cfg.finger_press.round(), "min": 20, "max": 100, "step": 5, "unit": "%",
            "hint": l.t("Less: a lighter press touches. 100: till it clicks", "Меньше — касание от лёгкого нажатия. 100 — до щелчка")
        }),
        json!({ "type": "link", "page": "finger_look", "label": l.t("Circle look", "Вид кружков"), "value": "" }),
    ];
    items.extend(crate::remap::clicks_items(l, true));
    json!({ "title": l.t("Finger", "Палец"), "items": items })
}

fn finger_low_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let trigger = trigger(&cfg);
    let items = vec![
        json!({
            "type": "choice", "id": "finger_trigger", "label": l.t("Lower trigger", "Нижний курок"), "value": trigger,
            "hint": l.t("RT for the right stick's finger, LT for the left's", "RT — у пальца правого стика, LT — у левого"),
            "options": [
                { "value": "lens", "label": l.t("Magnifier: the window under the finger, bigger", "Лупа: окно под пальцем крупнее") },
                { "value": "menu", "label": l.t("Radial menu: the stick points, letting go does it", "Радиальное меню: стик выбирает, отпустить — сделать") },
                { "value": "none", "label": l.t("Nothing: left to games", "Ничего: остаётся играм") },
            ]
        }),
        json!({
            "type": "slider", "id": "lens_zoom", "label": l.t("Magnifier: magnification", "Лупа: увеличение"), "disabled": trigger != "lens",
            "value": (cfg.lens_zoom * 100.0).round(), "min": 150, "max": 500, "step": 25, "unit": "%"
        }),
        json!({
            "type": "slider", "id": "lens_size", "label": l.t("Magnifier: size", "Лупа: размер"), "disabled": trigger != "lens",
            "value": cfg.lens_size.round(), "min": 120, "max": 500, "step": 10, "unit": l.t(" px", " пикс")
        }),
        json!({ "type": "link", "page": "radial", "label": l.t("Radial menu", "Радиальное меню"), "value": "" }),
    ];
    json!({ "title": l.t("Lower trigger", "Нижний курок"), "items": items })
}

fn finger_mouse_page(l: &Lang) -> Value {
    let cfg = Config::load();
    let items = vec![
        json!({
            "type": "slider", "id": "mouse_speed",
            "label": l.t("Pointer speed", "Скорость курсора"),
            "value": cfg.mouse_speed.round(), "min": 300, "max": 5000, "step": 100,
            "unit": l.t(" px/s", " пикс/с")
        }),
        json!({
            "type": "slider", "id": "scroll_speed",
            "label": l.t("Scroll speed", "Скорость прокрутки"),
            "value": cfg.scroll_speed.round(), "min": 2, "max": 60, "step": 1,
            "unit": l.t(" steps/s", " щелчков/с")
        }),
        json!({
            "type": "slider", "id": "finger_curve",
            "label": l.t("Precision near the middle", "Точность у центра"),
            "value": (cfg.finger_curve * 10.0).round(), "min": 10, "max": 35, "step": 1,
            "hint": l.t("For all modes. 10: even; higher: slower near the middle", "Для всех режимов. 10 — ровно; больше — медленнее у центра")
        }),
    ];
    json!({ "title": l.t("Mouse and scroll", "Мышь и прокрутка"), "items": items })
}

fn read(p: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn gib(kib: u64) -> String {
    format!("{:.1}", kib as f64 / 1024.0 / 1024.0)
}

fn meminfo() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let get = |k: &str| {
        text.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
    };
    Some((get("MemTotal:")?, get("MemAvailable:")?))
}

fn cpu() -> Option<String> {
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let model = text.lines().find(|l| l.starts_with("model name"))?.split_once(':')?.1.trim().to_owned();
    let threads = text.lines().filter(|l| l.starts_with("processor")).count();
    Some(format!("{model} · {threads}"))
}

fn gpu() -> Option<String> {
    let out = std::process::Command::new("lspci").arg("-mm").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("VGA") || l.contains("Display") || l.contains("3D"))?;
    // "00:02.0" "VGA compatible controller" "Vendor" "Device" …
    let f: Vec<&str> = line.split('"').filter(|s| !s.trim().is_empty()).collect();
    let dev = f.get(3)?;
    let dev = dev.split(['[', ']']).nth(1).unwrap_or(dev);
    Some(dev.trim().to_owned())
}

fn disk() -> Option<(u64, u64)> {
    let path = std::ffi::CString::new("/").ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let bs = s.f_frsize as u64;
    Some((s.f_blocks as u64 * bs / 1024, s.f_bavail as u64 * bs / 1024))
}

fn battery(l: &Lang) -> Option<String> {
    let dir = std::fs::read_dir("/sys/class/power_supply").ok()?.flatten().map(|e| e.path()).find(|p| {
        read(p.join("type")).as_deref() == Some("Battery")
    })?;
    let cap = read(dir.join("capacity"))?;
    let status = match read(dir.join("status")).as_deref() {
        Some("Charging") => l.t("charging", "заряжается"),
        Some("Discharging") => l.t("on battery", "от батареи"),
        Some("Full") => l.t("full", "полная"),
        Some("Not charging") => l.t("plugged in", "от сети"),
        _ => "",
    };
    // Watts now, when the battery says.
    let watts = read(dir.join("power_now"))
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|w| *w > 0.0)
        .map(|w| format!(", {:.1} W", w / 1e6))
        .unwrap_or_default();
    Some(format!("{cap}% · {status}{watts}"))
}

/// The processor's temperature: k10temp / coretemp / zenpower.
fn cpu_temp() -> Option<String> {
    for e in std::fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let p = e.path();
        if matches!(read(p.join("name")).as_deref(), Some("k10temp" | "coretemp" | "zenpower"))
            && let Some(t) = read(p.join("temp1_input")).and_then(|v| v.parse::<f64>().ok())
        {
            return Some(format!("{:.0} °C", t / 1000.0));
        }
    }
    None
}

fn uptime(l: &Lang) -> Option<String> {
    let s: f64 = read("/proc/uptime")?.split_whitespace().next()?.parse().ok()?;
    let m = (s / 60.0) as u64;
    Some(if m >= 60 {
        format!("{} {} {} {}", m / 60, l.t("h", "ч"), m % 60, l.t("min", "мин"))
    } else {
        format!("{m} {}", l.t("min", "мин"))
    })
}

fn ip() -> Option<String> {
    let out = std::process::Command::new("ip").args(["-4", "-o", "addr", "show", "scope", "global"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v: Vec<String> = text
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            Some(format!("{} ({})", f.get(3)?.split('/').next()?, f.get(1)?))
        })
        .collect();
    (!v.is_empty()).then(|| v.join(", "))
}

/// Our virtual pad and the real one behind it, from the input devices.
fn pads(l: &Lang) -> String {
    let text = std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default();
    // Asked by Lenta's process, which reads none: by the names then.
    let made = ["Microsoft X-Box 360 pad", "Microsoft X-Box One S pad"];
    let virt = text.split("\n\n").any(|d| d.contains("/devices/virtual/") && made.iter().any(|m| d.contains(&format!("Name=\"{m}\""))));
    let own = text.split("\n\n").filter(|d| !d.contains("/devices/virtual/")).filter_map(|d| d.lines().find_map(|l| l.strip_prefix("N: Name="))).map(|n| n.trim_matches('"'));
    let real = own.clone().find(|n| n.contains("Gamepad") || n.contains("Controller") || n.contains("X-Box"));
    let real = crate::pad::real_name().or_else(|| real.map(str::to_owned)).unwrap_or_else(|| l.t("none", "нет").into());
    if virt {
        format!("{real} → Xbox 360")
    } else {
        format!("{real} ({})", l.t("no virtual pad", "нет виртуального пада"))
    }
}

/// The gamepad code for sudo. Changing it asks for the password.
async fn code_page(l: &Lang) -> Value {
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "A code pressed on the gamepad can answer sudo instead of the password. The password stays: without a gamepad, over ssh, or after 5 wrong codes.",
        "Код, нажатый на геймпаде, может отвечать sudo вместо пароля. Сам пароль остаётся: без геймпада, по ssh и после 5 неверных кодов.") })];
    let button = |id: &str, label: &str, hint: &str, text: &str| json!({ "type": "button", "id": id, "label": label, "hint": hint, "text": text });
    let ask = l.t("The password will be asked", "Спросит обычный пароль");
    match crate::code::status() {
        None => items.push(json!({ "type": "text", "text": l.t("The code service isn't installed.", "Служба кода не установлена.") })),
        Some((false, _)) => items.push(button("enroll", l.t("Set a code", "Задать код"), ask, l.t("Set", "Задать"))),
        Some((true, left)) => {
            let now = if left == 0 {
                l.t("Off: too many wrong ones", "Отключён: слишком много неверных").to_owned()
            } else {
                format!("{}: {left}", l.t("Works, tries left", "Работает, осталось попыток"))
            };
            items.push(json!({ "type": "info", "label": l.t("Code", "Код"), "value": now }));
            if left < 5 {
                items.push(button("unlock", l.t("Allow the tries again", "Вернуть все попытки"), ask, l.t("Allow", "Вернуть")));
            }
            items.push(button("enroll", l.t("Another code", "Другой код"), ask, l.t("Change", "Сменить")));
            items.push(button("remove", l.t("Password only", "Только пароль"), ask, l.t("Remove the code", "Убрать код")));
        }
    }
    items.insert(0, json!({ "type": "header", "text": l.t("Gamepad code for sudo", "Код геймпада для sudo") }));
    if let Some(have) = crate::prints::list().await {
        items.push(json!({ "type": "header", "text": l.t("Fingerprint", "Отпечаток") }));
        let value = if have.is_empty() { l.t("none yet", "пока нет").to_owned() } else { have.len().to_string() };
        items.push(json!({ "type": "link", "page": "prints", "label": l.t("Fingers", "Пальцы"), "value": value,
            "hint": l.t("Open the lock and answer the password windows", "Открывают блокировку и отвечают окнам пароля") }));
    }
    items.push(json!({ "type": "header", "text": l.t("Lock", "Блокировка") }));
    crate::off::lock_items(l, &mut items);
    crate::off::free_items(l, &mut items);
    json!({ "title": l.t("Security", "Безопасность"), "items": items, "refresh": 2000 })
}

/// The fingers in the reader. The shell teaches it a new one, in a window.
async fn prints_page(l: &Lang) -> Value {
    let title = l.t("Fingerprint", "Отпечаток");
    let Some(have) = crate::prints::list().await else {
        return json!({ "title": title, "items": [{ "type": "text", "text": l.t("No fingerprint reader found.", "Сканер отпечатков не найден.") }] });
    };
    let mut items = vec![json!({ "type": "text", "text": l.t(
        "A finger opens the lock screen and answers sudo and the system's password windows where the gamepad code is asked. The prints stay in the reader itself. The code and the password go on working.",
        "Палец открывает экран блокировки и отвечает sudo и системным окнам там, где спрашивают код с геймпада. Сами отпечатки хранятся в сканере. Код и пароль продолжают работать.") })];
    let ask = l.t("The code or the password will be asked", "Спросит код или пароль");
    for (n, (id, en, ru)) in crate::prints::FINGERS.iter().enumerate() {
        if n % 5 == 0 {
            items.push(json!({ "type": "header", "text": if n == 0 { l.t("Right hand", "Правая рука") } else { l.t("Left hand", "Левая рука") } }));
        }
        let there = have.iter().any(|h| h == id);
        let (act, text) = if there { ("drop", l.t("Delete", "Удалить")) } else { ("add", l.t("Add", "Записать")) };
        items.push(json!({ "type": "button", "id": format!("print-{act}-{n}"), "label": l.t(en, ru), "text": text,
            "hint": if there { l.t("Recorded", "Записан") } else { ask } }));
    }
    json!({ "title": title, "items": items, "refresh": 2000 })
}

fn code_press(l: &Lang, id: &str) -> Value {
    if !matches!(id, "enroll" | "remove" | "unlock") {
        return json!({});
    }
    // On its own: this process ends with the answer.
    let (ok, e) = crate::lenta_net::act("systemd-run", &["--user", "--collect", "--quiet", "pkexec", &crate::code::program(), id], 5);
    if ok { json!({}) } else { json!({ "error": format!("{}: {e}", l.t("Not started", "Не запустилось")) }) }
}

async fn system_page(h: &mut Hypr, l: &Lang) -> Value {
    let mut items = vec![json!({ "type": "button", "id": "intro", "label": l.t("Introduction to the shell", "Знакомство с оболочкой"), "text": l.t("Show", "Показать"),
        "hint": l.t("The main button, the finger on a stick, the two profiles, the look", "Главная кнопка, палец на стике, консоль и ПК, вид") })];
    let mut info = |label: &str, value: Option<String>| {
        if let Some(v) = value {
            items.push(json!({ "type": "info", "label": label, "value": v }));
        }
    };
    let vendor = read("/sys/class/dmi/id/sys_vendor");
    let product = read("/sys/class/dmi/id/product_name");
    info(
        l.t("Device", "Устройство"),
        match (vendor, product) {
            (Some(v), Some(p)) => Some(format!("{v} {p}")),
            (v, p) => v.or(p),
        },
    );
    let os = std::fs::read_to_string("/etc/os-release").ok().and_then(|t| {
        t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|v| v.trim_matches('"').to_owned())
    });
    info(l.t("System", "Система"), os);
    info(l.t("Kernel", "Ядро"), read("/proc/sys/kernel/osrelease"));
    let hv = h.json("version").await.ok().and_then(|v| v["tag"].as_str().map(str::to_owned));
    info("Hyprland", hv);
    info(l.t("Processor", "Процессор"), cpu());
    info(l.t("Temperature", "Температура"), cpu_temp());
    info(l.t("Graphics", "Видеокарта"), gpu());
    info(
        l.t("Memory", "Память"),
        meminfo().map(|(t, a)| format!("{} / {} {}", gib(t - a), gib(t), l.t("GiB", "ГиБ"))),
    );
    info(
        l.t("Disk", "Диск"),
        disk().map(|(t, a)| format!("{} {} {} {}", gib(a), l.t("GiB free of", "ГиБ свободно из"), gib(t), l.t("GiB", "ГиБ"))),
    );
    info(l.t("Battery", "Батарея"), battery(l));
    info(l.t("Network", "Сеть"), ip());
    info(l.t("Pad", "Геймпад"), Some(pads(l)));
    info(l.t("Up for", "Работает"), uptime(l));
    if let Some(m) = monitor(h).await {
        let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
        let diag = (f("physicalWidth").powi(2) + f("physicalHeight").powi(2)).sqrt() / 25.4;
        info(
            l.t("Screen", "Экран"),
            Some(format!(
                "{}×{} @ {:.0} {} · {:.1}\"",
                f("width"),
                f("height"),
                f("refreshRate"),
                l.t("Hz", "Гц"),
                diag
            )),
        );
    }
    json!({ "title": l.t("System", "Система"), "items": items, "refresh": 2000 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_as_hyprland_tells() {
        assert_eq!(gap_of(&json!({ "option": "general:gaps_in", "css": "4 4 4 4", "set": true })), Some(4));
        assert_eq!(gap_of(&json!({ "option": "general:gaps_out", "custom": "12 12 12 12" })), Some(12));
        assert_eq!(gap_of(&json!({ "option": "general:gaps_in", "int": 3 })), Some(3));
        assert_eq!(gap_of(&json!({ "error": "no such option" })), None);
    }
}
