//! What each shell action does in Hyprland.

use crate::sfx::{self, Sound};
use crate::chord::{Action, Dir};

/// How far a key moves the border between windows, px.
const RESIZE: i32 = 40;
use crate::hypr::Hypr;
use crate::switcher::{Card, Open, Win};
use anyhow::{Context, Result};

/// Window classes of the launcher (workspace 1, never closed by the shell).
/// Keep in step with `P.launcher` in hypr/pad-shell.lua.
pub const LAUNCHERS: &[&str] = &["io.github.sendement.Lenta", "lenta"];

pub fn is_launcher(class: &str) -> bool {
    LAUNCHERS.contains(&class)
}

/// Actions asked for from elsewhere than the pad (the dock, the command
/// line): they come in as the power button's do.
static ASK: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<Action>> = std::sync::OnceLock::new();

pub fn set_asker(to: tokio::sync::mpsc::UnboundedSender<Action>) {
    let _ = ASK.set(to);
}

/// Where `pad-shell do <action>` reaches the running shell.
fn socket() -> std::path::PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("pad-shell.sock")
}

/// Hear `pad-shell do …` (one word a connection).
pub fn listen() {
    use std::io::Read;
    let path = socket();
    let _ = std::fs::remove_file(&path);
    let l = match std::os::unix::net::UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => return log::warn!("{}: {e}", path.display()),
    };
    let _ = std::thread::Builder::new().name("ask".into()).spawn(move || {
        for c in l.incoming().flatten() {
            let mut word = String::new();
            let _ = c.take(256).read_to_string(&mut word);
            match crate::hotkeys::action(word.trim()) {
                Some(a) => ask(a),
                None => log::warn!("asked for {:?}: no such action", word.trim()),
            }
        }
    });
}

/// `pad-shell do <action>`.
pub fn tell(word: &str) -> anyhow::Result<()> {
    use std::io::Write;
    if crate::hotkeys::action(word).is_none() {
        anyhow::bail!("no such action: {word} (see the hotkeys page: start, panel, switcher, fullscreen…)");
    }
    std::os::unix::net::UnixStream::connect(socket())
        .context("the shell is not running")?
        .write_all(word.as_bytes())?;
    Ok(())
}

pub fn ask(a: Action) {
    if let Some(t) = ASK.get() {
        let _ = t.send(a);
    }
}

pub async fn run(h: &mut Hypr, a: Action) -> Result<()> {
    match a {
        // The password's window does it (the main loop has that).
        Action::Print(..) => Ok(()),
        Action::WsGo(ws) => {
            h.eval("padshell.hidden(false)").await?;
            sfx::play(Sound::Tab);
            h.dispatch(&format!("hl.dsp.focus({{ workspace = {ws} }})")).await
        }
        Action::WsNext => cycle(h, 1).await,
        Action::Home => {
            let _ = h.eval("padshell.ensure_launcher(true)").await;
            let _ = h.eval("padshell.hidden(false)").await;
            sfx::play(Sound::Tab);
            h.dispatch("hl.dsp.focus({ workspace = 1 })").await
        }
        Action::ShowDesktop => {
            // In the game profile it is the launcher's.
            if crate::profile::current() != "pc" {
                return Box::pin(run(h, Action::Home)).await;
            }
            let _ = h.eval("padshell.hidden(false)").await;
            let bare = h.json("activeworkspace").await?["windows"].as_i64() == Some(0);
            sfx::play(Sound::Tab);
            h.dispatch(&format!("hl.dsp.focus({{ workspace = \"{}\" }})", if bare { "previous_per_monitor" } else { "emptym" })).await
        }
        Action::WsPrev => cycle(h, -1).await,
        Action::Sleep => {
            if let Err(e) = crate::off::sleep().await {
                h.note("Не удалось уснуть").await;
                return Err(e);
            }
            Ok(())
        }
        Action::MoveNext => h.dispatch("hl.dsp.window.move({ workspace = \"r+1\" })").await,
        Action::MovePrev => h.dispatch("hl.dsp.window.move({ workspace = \"r-1\" })").await,
        Action::Focus(d) => {
            on_canvas(h, &format!("focus(\"{}\")", d.name()), &format!("hl.dsp.focus({{ direction = \"{}\" }})", d.name())).await
        }
        Action::Fullscreen => {
            h.dispatch("hl.dsp.window.fullscreen({ mode = \"fullscreen\", action = \"toggle\" })")
                .await
        }
        Action::Maximize => {
            h.dispatch("hl.dsp.window.fullscreen({ mode = \"maximized\", action = \"toggle\" })")
                .await
        }
        Action::MoveWin(d) => {
            on_canvas(h, &format!("carry(\"{}\")", d.name()), &format!("hl.dsp.window.move({{ direction = \"{}\" }})", d.name())).await
        }
        Action::Resize(d) => {
            // Left and up move the border so, whichever side the window is.
            let (x, y) = match d {
                Dir::Left => (-RESIZE, 0),
                Dir::Right => (RESIZE, 0),
                Dir::Up => (0, -RESIZE),
                Dir::Down => (0, RESIZE),
            };
            on_canvas(h, &format!("resize({x}, {y})"), &format!("hl.dsp.window.resize({{ x = {x}, y = {y}, relative = true }})")).await
        }
        Action::LastWindow => h.dispatch("hl.dsp.focus({ last = true })").await,
        Action::MicMute => {
            let out = tokio::task::spawn_blocking(|| std::process::Command::new("wpctl").args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"]).status()).await??;
            anyhow::ensure!(out.success(), "wpctl: {out}");
            Ok(())
        }
        Action::Hud => crate::hud::flip(None),
        Action::CanvasMode => {
            // Where there is no canvas the key does nothing.
            let cfg = crate::config::Config::load();
            if cfg.pc_canvas {
                canvas_mode(!cfg.pc_canvas_sticky).await?;
            }
            Ok(())
        }
        Action::FloatToggle => h.dispatch("hl.dsp.window.float({ action = \"toggle\" })").await,
        Action::Close => {
            let w = h.json("activewindow").await?;
            if is_launcher(w["class"].as_str().unwrap_or_default()) {
                // The game profile lives in it; the PC one does without.
                if crate::profile::current() != "pc" {
                    h.note("Лаунчер не закрывается").await;
                    return Ok(());
                }
                h.eval("padshell.let_launcher_go()").await?;
            }
            h.dispatch("hl.dsp.window.close()").await
        }
        Action::ProfileToggle => {
            h.eval("padshell.toggle_profile()").await?;
            let pc = crate::profile::current() == "pc";
            sfx::play(if pc { Sound::ToggleOn } else { Sound::ToggleOff });
            let text = match crate::profile::current().as_str() {
                "pc" => "Профиль ПК",
                _ => "Игровой профиль",
            };
            h.note(text).await;
            Ok(())
        }
        Action::Layout => {
            tokio::task::spawn_blocking(crate::bar::next_layout).await?;
            Ok(())
        }
        Action::Previous => {
            sfx::play(Sound::Tab);
            h.dispatch("hl.dsp.focus({ workspace = \"previous\" })").await
        }
        Action::Screenshot => {
            let out = h.json("activeworkspace").await?["monitor"].as_str().unwrap_or("").to_owned();
            let saved = tokio::task::spawn_blocking(move || screenshot(&out)).await??;
            sfx::play(Sound::Photo);
            h.note(&format!("Скриншот: {}", saved.display())).await;
            Ok(())
        }
        Action::Record => {
            if crate::record::stop() {
                return Ok(());
            }
            let w = h.json("activewindow").await?;
            let window = w["address"].is_string() && crate::record::by_window(&crate::config::Config::load(), crate::game::is_game(&w));
            let window = window.then(|| (crate::cards::stable(&w), w["title"].as_str().unwrap_or_default().to_owned()));
            let out = h.json("activeworkspace").await?["monitor"].as_str().unwrap_or("").to_owned();
            let alone = window.is_some();
            match tokio::task::spawn_blocking(move || crate::record::flip(&out, window)).await? {
                // (Not in the picture: it is the window's own.)
                Ok(()) if alone => h.note("Запись окна началась").await,
                Ok(()) => {}
                Err(e) => h.note(&format!("Запись не началась: {e:#}")).await,
            }
            Ok(())
        }
        Action::RecordPause => {
            if !crate::record::pause() {
                h.note("Запись не идёт").await;
            }
            Ok(())
        }
        Action::Open(target) => {
            let cmd = tokio::task::spawn_blocking(move || crate::hotkeys::command(&crate::config::Config::load(), target)).await?;
            match cmd {
                Some(c) => h.dispatch(&format!("hl.dsp.exec_cmd({})", crate::hypr::lua_str(&c))).await,
                None => {
                    h.note(match target {
                        "terminal" => "Терминал не найден",
                        "browser" => "Браузер по умолчанию не задан",
                        t if t.starts_with("app:") => "Приложение не найдено: возможно, его удалили",
                        _ => "Команда этого скрипта пустая",
                    }).await;
                    Ok(())
                }
            }
        }
        Action::Hidden => {
            let any = h.json("clients").await?.as_array().is_some_and(|a| a.iter().any(|c| crate::hypr::ws_id(&c["workspace"]).is_some_and(|i| i < 0)));
            if !any {
                h.note("Скрытый стол пуст").await;
                return Ok(());
            }
            sfx::play(Sound::Tab);
            h.eval("padshell.hidden()").await
        }
        Action::HideWindow => {
            let w = h.json("activewindow").await?;
            if is_launcher(w["class"].as_str().unwrap_or_default()) {
                h.note("Лаунчер не прячется").await;
                return Ok(());
            }
            if w["address"].is_string() {
                sfx::play(Sound::Activate);
                h.eval("padshell.hide()").await?;
            }
            Ok(())
        }
        Action::OtherMonitor => match other_monitor(h).await? {
            Some((name, ..)) => h.dispatch(&format!("hl.dsp.focus({{ monitor = {} }})", crate::hypr::lua_str(&name))).await,
            None => {
                h.note("Другого экрана нет").await;
                Ok(())
            }
        },
        Action::SendMonitor => {
            let w = h.json("activewindow").await?;
            let Some(address) = w["address"].as_str().map(str::to_owned) else { return Ok(()) };
            if is_launcher(w["class"].as_str().unwrap_or_default()) {
                h.note("Лаунчер остаётся на своём столе").await;
                return Ok(());
            }
            let Some((name, ws, game)) = other_monitor(h).await? else {
                h.note("Другого экрана нет").await;
                return Ok(());
            };
            // In the game profile every program has a workspace of its own.
            let to = if game {
                let all = h.json("workspaces").await?;
                let used: Vec<i64> = all.as_array().into_iter().flatten().filter_map(|w| w["id"].as_i64()).collect();
                (2..).find(|n| !used.contains(n)).unwrap_or(2)
            } else {
                ws
            };
            let (a, m) = (crate::hypr::lua_str(&address), crate::hypr::lua_str(&name));
            h.eval(&format!("padshell.new_desk({a}, {to}, {m})")).await?;
            h.dispatch(&format!("hl.dsp.focus({{ window = {} }})", crate::hypr::lua_str(&format!("address:{address}")))).await
        }
        Action::Level(l, by) => {
            crate::osd::nudge(l, by as f32 / 100.0, None);
            Ok(())
        }
        Action::Media(what) => {
            crate::media::act("", what);
            Ok(())
        }
        other => {
            h.note(&format!("pad-shell: «{}» пока не готово", label(other)))
                .await;
            Ok(())
        }
    }
}

/// The monitor after the one in focus, left to right: its name, the
/// workspace shown there, and whether its profile is the game one.
async fn other_monitor(h: &mut Hypr) -> Result<Option<(String, i64, bool)>> {
    let mons = h.json("monitors").await?;
    let mut all: Vec<&serde_json::Value> = mons.as_array().into_iter().flatten().filter(|m| m["name"] != "FALLBACK").collect();
    all.sort_by_key(|m| (m["x"].as_i64(), m["y"].as_i64()));
    if all.len() < 2 {
        return Ok(None);
    }
    let i = all.iter().position(|m| m["focused"] == true).unwrap_or(0);
    let m = all[(i + 1) % all.len()];
    Ok(Some((m["name"].as_str().unwrap_or_default().to_owned(), m["activeWorkspace"]["id"].as_i64().unwrap_or(1), crate::profile::of_monitor(m) != "pc")))
}

/// The screenshot program of the same author, if it is here.
pub fn kadr() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".local/bin"));
    std::env::split_paths(&path).chain(home).map(|d| d.join("kadr")).find(|p| p.is_file())
}

/// kadr over the screen: an area, a window, notes on it.
pub async fn shot_by_kadr(h: &mut Hypr, kadr: &std::path::Path) -> Result<()> {
    let cmd = format!("'{}' capture", kadr.display().to_string().replace('\'', "'\\''"));
    h.dispatch(&format!("hl.dsp.exec_cmd({})", crate::hypr::lua_str(&cmd))).await
}

/// The monitor into Pictures/Screenshots (the user's own pictures folder).
fn screenshot(output: &str) -> Result<std::path::PathBuf> {
    let pics = std::process::Command::new("xdg-user-dir")
        .arg("PICTURES")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Pictures"));
    let ru = std::env::var("LANG").unwrap_or_default().starts_with("ru");
    let dir = pics.join(if ru { "Скриншоты" } else { "Screenshots" });
    std::fs::create_dir_all(&dir)?;
    let img = crate::capture::Capture::connect()?.output(output)?;
    let now = std::process::Command::new("date")
        .arg("+%Y-%m-%d %H-%M-%S")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    let path = dir.join(format!("{} {now}.png", if ru { "Снимок" } else { "Screenshot" }));
    crate::capture::save_png(&img, &path)?;
    Ok(path)
}

fn label(a: Action) -> &'static str {
    match a {
        Action::Menu => "меню",
        Action::QuickSettings => "быстрые настройки",
        Action::Osk => "клавиатура",
        Action::PointerMode => "режим стиков",
        Action::PresetNext => "пресет стиков",
        Action::Screenshot => "скриншот",
        _ => "действие",
    }
}

/// Next/previous workspace on the focused monitor (those the dock shows),
/// wrapping around from the last to the first.
/// The canvas's windows keep together, or each stays where it was put.
pub async fn canvas_mode(sticky: bool) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        crate::config::set("pc_canvas_sticky", toml_edit::value(sticky))?;
        crate::theme::apply_hypr();
        anyhow::Ok(())
    })
    .await?
}

/// The canvas does it where it is on (hypr/shell/canvas.lua), else Hyprland.
async fn on_canvas(h: &mut Hypr, there: &str, else_: &str) -> Result<()> {
    h.eval(&format!("if not (padshell and padshell.canvas and padshell.canvas.{there}) then hl.dispatch({else_}) end")).await
}

async fn cycle(h: &mut Hypr, step: i64) -> Result<()> {
    let active = h.json("activeworkspace").await?;
    let cur = active["id"].as_i64().unwrap_or(1);
    let (spaces, mons) = (h.json("workspaces").await?, h.json("monitors").await?);
    let here = mons.as_array().and_then(|a| a.iter().position(|m| m["name"] == active["monitor"]));
    let ids: Vec<i64> = crate::desks::list(&spaces, &mons, crate::config::Config::load().desks_tidy)
        .iter()
        .filter(|d| Some(d.mon) == here)
        .map(|d| d.id)
        .collect();
    if ids.len() < 2 {
        return Ok(());
    }
    let i = ids.iter().position(|&id| id == cur).unwrap_or(0) as i64;
    let n = ids.len() as i64;
    let next = ids[((i + step).rem_euclid(n)) as usize];
    sfx::play(Sound::Tab);
    h.dispatch(&format!("hl.dsp.focus({{ workspace = {next} }})"))
        .await
}

/// A game, or anything full screen, is on screen (not the launcher): edge
/// swipes there want doing twice, so a game's own swipe does not leave it.
pub async fn guarded(h: &mut Hypr) -> bool {
    let Ok(w) = h.json("activewindow").await else { return false };
    if is_launcher(w["class"].as_str().unwrap_or_default()) {
        return false;
    }
    w["fullscreen"].as_i64().unwrap_or(0) == 2 || crate::game::on_screen(h).await
}

/// Where virtual fingers go: the focused monitor.
pub async fn finger_setup(h: &mut Hypr) -> Result<crate::finger::Setup> {
    let mons = h.json("monitors").await?;
    let m = mons
        .as_array()
        .and_then(|a| a.iter().find(|m| m["focused"].as_bool() == Some(true)))
        .context("no focused monitor")?;
    let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
    let scale = f("scale").max(0.1);
    let cfg = crate::config::Config::load();
    let (w, h) = (f("width"), f("height"));
    // A rotated monitor lies the other way.
    let (w, h) = if m["transform"].as_i64().unwrap_or(0) % 2 == 1 { (h, w) } else { (w, h) };
    Ok(crate::finger::Setup {
        output: m["name"].as_str().unwrap_or_default().to_owned(),
        screen: ((w / scale) as f32, (h / scale) as f32),
        ui: crate::screen::ui(m, &cfg, ""),
    })
}

/// The pointer into the window in front, for the wheel to turn there.
/// `finger`: where one is on monitor `output`.
pub async fn pointer_to_front(h: &mut Hypr, output: &str, finger: Option<(f32, f32)>) -> Result<()> {
    let w = h.json("activewindow").await?;
    let two = |v: &serde_json::Value| Some((v[0].as_f64()? as f32, v[1].as_f64()? as f32));
    let (at, size) = (two(&w["at"]).context("no window in front")?, two(&w["size"]).context("no size")?);
    pointer_into(h, at, size, output, finger).await
}

/// The same, for the shell's own screen: it covers the monitor in front.
pub async fn pointer_to_screen(h: &mut Hypr, output: &str, finger: Option<(f32, f32)>) -> Result<()> {
    let s = finger_setup(h).await?;
    let at = corner(&h.json("monitors").await?, &s.output).context("no such monitor")?;
    pointer_into(h, at, s.screen, output, finger).await
}

fn corner(mons: &serde_json::Value, output: &str) -> Option<(f32, f32)> {
    let m = mons.as_array()?.iter().find(|m| m["name"].as_str() == Some(output))?;
    Some((m["x"].as_f64()? as f32, m["y"].as_f64()? as f32))
}

async fn pointer_into(h: &mut Hypr, at: (f32, f32), size: (f32, f32), output: &str, finger: Option<(f32, f32)>) -> Result<()> {
    let p = h.json("cursorpos").await?;
    let pointer = (p["x"].as_f64().unwrap_or(-1.0) as f32, p["y"].as_f64().unwrap_or(-1.0) as f32);
    let finger = finger.zip(corner(&h.json("monitors").await?, output)).map(|(f, c)| (f.0 + c.0, f.1 + c.1));
    if let Some((x, y)) = crate::finger::scroll_at(at, size, finger, pointer) {
        h.dispatch(&format!("hl.dsp.cursor.move({{ x = {}, y = {} }})", x.round(), y.round())).await?;
        // For the window to learn of it before the wheel turns.
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Ok(())
}

/// A workspace's windows as they lie on the screen, the topmost last, and
/// whether a full-screen one is in front.
fn windows_seen(clients: &[serde_json::Value], ws: i64, (mx, my): (f64, f64)) -> (Vec<Win>, bool) {
    let age = |c: &serde_json::Value| c["focusHistoryID"].as_i64().unwrap_or(i64::MAX);
    let is = |c: &serde_json::Value, k: &str| c[k].as_bool() == Some(true);
    let mut list: Vec<_> = clients
        .iter()
        .filter(|c| crate::hypr::ws_id(&c["workspace"]) == Some(ws) && !is(c, "hidden") && c["mapped"].as_bool() != Some(false))
        .collect();
    // Tiled below floating; those focused later on top.
    list.sort_by_key(|c| (is(c, "floating"), std::cmp::Reverse(age(c))));
    let mut fullscreen = false;
    if let Some(f) = list.iter().copied().find(|c| c["fullscreen"].as_i64().unwrap_or(0) > 0) {
        fullscreen = f["fullscreen"].as_i64() == Some(2);
        // It hides the rest, but for dialogs opened over it.
        list.retain(|c| is(c, "floating") && age(c) < age(f) && c["address"] != f["address"]);
        list.insert(0, f);
    }
    let wins = list
        .into_iter()
        .map(|c| {
            let num = |k: &str, i: usize| c[k][i].as_f64().unwrap_or(0.0);
            Win {
                stable_id: c["stableId"].as_str().map(str::to_owned).unwrap_or_else(|| c["stableId"].to_string()),
                at: ((num("at", 0) - mx) as f32, (num("at", 1) - my) as f32),
                size: (num("size", 0) as f32, num("size", 1) as f32),
            }
        })
        .collect();
    (wins, fullscreen)
}

/// What is on each monitor now, for the lock.
pub async fn desks(h: &mut Hypr) -> Result<Vec<crate::lock::Desk>> {
    let mons = h.json("monitors").await?;
    let clients = h.json("clients").await?;
    let clients = clients.as_array().cloned().unwrap_or_default();
    let of = |m: &serde_json::Value| {
        let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
        let scale = f("scale").max(0.1);
        let (mut w, mut h) = (f("width") / scale, f("height") / scale);
        if m["transform"].as_i64().unwrap_or(0) % 2 == 1 {
            (w, h) = (h, w);
        }
        let ws = m["activeWorkspace"]["id"].as_i64().unwrap_or(1);
        crate::lock::Desk {
            output: m["name"].as_str().unwrap_or_default().to_owned(),
            size: (w as f32, h as f32),
            windows: windows_seen(&clients, ws, (f("x"), f("y"))).0,
        }
    };
    Ok(mons.as_array().into_iter().flatten().map(of).collect())
}

fn desk_mon(m: &serde_json::Value) -> crate::switcher::DeskMon {
    let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
    let scale = f("scale").max(0.1);
    let (w, h) = ((f("width") / scale) as f32, (f("height") / scale) as f32);
    let name = m["name"].as_str().unwrap_or_default().to_owned();
    let label = if ["eDP", "LVDS", "DSI"].iter().any(|p| name.starts_with(p)) {
        "Экран устройства".into()
    } else {
        crate::screen::title(m)
    };
    crate::switcher::DeskMon {
        screen: if m["transform"].as_i64().unwrap_or(0) % 2 == 1 { (h, w) } else { (w, h) },
        label,
        game: crate::profile::of_monitor(m) != "pc",
        active: m["activeWorkspace"]["id"].as_i64().unwrap_or(0),
        name,
    }
}

/// One card per occupied workspace of the focused monitor, in workspace
/// order; each shows the workspace's last focused window.
pub async fn switcher_cards(h: &mut Hypr) -> Result<Open> {
    let mons = h.json("monitors").await?;
    let mon = mons
        .as_array()
        .and_then(|a| a.iter().find(|m| m["focused"].as_bool() == Some(true)))
        .context("no focused monitor")?;
    let output = mon["name"].as_str().unwrap_or_default().to_owned();
    let mscale = mon["scale"].as_f64().unwrap_or(1.0).max(0.1);
    let (mx, my) = (mon["x"].as_f64().unwrap_or(0.0), mon["y"].as_f64().unwrap_or(0.0));
    let screen = (
        (mon["width"].as_f64().unwrap_or(1920.0) / mscale) as f32,
        (mon["height"].as_f64().unwrap_or(1080.0) / mscale) as f32,
    );
    let cur = mon["activeWorkspace"]["id"].as_i64().unwrap_or(1);
    let clients = h.json("clients").await?;
    let clients = clients.as_array().cloned().unwrap_or_default();
    let told = h.json("workspaces").await?;
    let all = told.as_array().cloned().unwrap_or_default();
    let taken: Vec<i64> = all.iter().filter_map(|w| w["id"].as_i64()).collect();
    let spaces = all.clone();
    let mut wss: Vec<serde_json::Value> = all
        .into_iter()
        .filter(|w| w["monitor"].as_str() == Some(output.as_str()))
        .filter(|w| w["id"].as_i64().is_some_and(|id| id > 0))
        .filter(|w| w["windows"].as_i64().unwrap_or(0) > 0)
        .collect();
    wss.sort_by_key(|w| w["id"].as_i64());
    let mut cards = Vec::new();
    let mut current = usize::MAX;
    // The PC profile: windows share workspaces, so each has its own card;
    // those on the other monitors too, after ours.
    if crate::profile::current() == "pc" {
        let active = h.json("activewindow").await.ok().and_then(|a| a["address"].as_str().map(str::to_owned));
        let mut order: Vec<&serde_json::Value> =
            mons.as_array().into_iter().flatten().filter(|m| m["mirrorOf"].as_str().is_none_or(|s| s == "none")).collect();
        order.sort_by_key(|m| (m["focused"].as_bool() != Some(true), m["x"].as_i64(), m["y"].as_i64()));
        let desk_mons: Vec<crate::switcher::DeskMon> = order.iter().map(|m| desk_mon(m)).collect();
        let cfg = crate::config::Config::load();
        let (tidy, canvas) = (cfg.desks_tidy, cfg.pc_canvas);
        let mut planes = if canvas { crate::hypr::canvas(h).await } else { Default::default() };
        // Those with nothing on them, by monitor as told: by ours.
        let empty: Vec<(i64, usize)> = crate::desks::list(&told, &mons, tidy)
            .iter()
            .filter(|d| d.empty)
            .filter_map(|d| Some((d.id, order.iter().position(|m| m["name"] == mons[d.mon]["name"])?)))
            .collect();
        let on: std::collections::HashMap<i64, usize> = spaces
            .iter()
            .filter_map(|w| Some((crate::hypr::ws_id(w)?, order.iter().position(|m| m["name"] == w["monitor"])?)))
            .chain(empty.iter().copied())
            .chain(desk_mons.iter().enumerate().map(|(i, m)| (m.active, i)))
            .filter(|(id, _)| *id != 0)
            .collect();
        planes.retain(|ws, _| on.get(ws).is_some_and(|m| !desk_mons[*m].game));
        let at = |c: &serde_json::Value| crate::hypr::ws_id(&c["workspace"]).and_then(|ws| on.get(&ws).copied());
        let mut wins: Vec<&serde_json::Value> = clients
            .iter()
            .filter(|c| at(c).is_some())
            .filter(|c| c["hidden"].as_bool() != Some(true) && c["mapped"].as_bool() != Some(false))
            .collect();
        // By workspace, then as they lie: top to bottom, left to right.
        let num = |c: &serde_json::Value, k: &str, i: usize| c[k][i].as_f64().unwrap_or(0.0);
        wins.sort_by_key(|c| (at(c), crate::hypr::ws_id(&c["workspace"]), num(c, "at", 1) as i64, num(c, "at", 0) as i64));
        for c in wins {
            let s = |k: &str| c[k].as_str().unwrap_or_default().to_owned();
            let m = order[at(c).unwrap_or(0)];
            let (mx, my) = (m["x"].as_f64().unwrap_or(0.0), m["y"].as_f64().unwrap_or(0.0));
            if active.as_deref() == Some(c["address"].as_str().unwrap_or_default()) {
                current = cards.len();
            }
            let ws = crate::hypr::ws_id(&c["workspace"]).unwrap_or(0);
            let (mut place, mut size) = (((num(c, "at", 0) - mx) as f32, (num(c, "at", 1) - my) as f32), (num(c, "size", 0) as f32, num(c, "size", 1) as f32));
            let (floating, full) = (c["floating"].as_bool() == Some(true), c["fullscreen"].as_i64().unwrap_or(0) > 0);
            // On a canvas as it is there: what is out of sight may not have
            // been told of it yet, or was put away.
            if let Some(p) = planes.get(&ws).filter(|_| !full) {
                if let Some(t) = p.tiles.get(&s("address")) {
                    (place, size) = ((t.at.0 - p.cam.0, t.at.1 - p.cam.1), t.size);
                } else if let Some(a) = p.away.get(&s("address")) {
                    place = (a.0 - p.cam.0 - mx as f32, a.1 - p.cam.1 - my as f32);
                }
            }
            cards.push(Card {
                ws,
                address: s("address"),
                launcher: is_launcher(c["class"].as_str().unwrap_or_default()),
                class: s("class"),
                title: s("title"),
                fullscreen: c["fullscreen"].as_i64() == Some(2),
                windows: vec![Win {
                    stable_id: c["stableId"].as_str().map(str::to_owned).unwrap_or_else(|| c["stableId"].to_string()),
                    at: place,
                    size,
                }],
                one: true,
                floating,
                top: floating || full,
            });
        }
        if current == usize::MAX {
            current = cards.iter().position(|c| c.ws == cur).unwrap_or(usize::MAX);
        }
        let ui = crate::screen::ui(mon, &crate::config::Config::load(), "");
        return Ok(Open { output, screen, cards, current, ui, grid: Some(crate::switcher::GridOpen { cur, taken, mons: desk_mons, on, empty: empty.iter().map(|e| e.0).collect(), tidy, canvas, sticky: cfg.pc_canvas_sticky, planes }) });
    }
    for w in wss {
        let ws = w["id"].as_i64().unwrap_or(0);
        let last = w["lastwindow"].as_str().unwrap_or_default();
        let c = clients
            .iter()
            .find(|c| c["address"].as_str() == Some(last))
            .or_else(|| clients.iter().find(|c| crate::hypr::ws_id(&c["workspace"]) == Some(ws)));
        let Some(c) = c else { continue };
        if ws == cur {
            current = cards.len();
        }
        let s = |k: &str| c[k].as_str().unwrap_or_default().to_owned();
        let (windows, windows_fs) = windows_seen(&clients, ws, (mx, my));
        cards.push(Card {
            ws,
            address: s("address"),
            launcher: is_launcher(c["class"].as_str().unwrap_or_default()),
            class: s("class"),
            title: s("title"),
            fullscreen: windows_fs,
            windows,
            one: false,
            floating: false,
            top: false,
        });
    }
    // Windows on the hidden desk, last: there is no other way to them here.
    let hidden = |c: &&serde_json::Value| crate::hypr::ws_id(&c["workspace"]).is_some_and(|i| i < 0) && c["mapped"].as_bool() != Some(false);
    for c in clients.iter().filter(hidden) {
        let s = |k: &str| c[k].as_str().unwrap_or_default().to_owned();
        let num = |k: &str, i: usize| c[k][i].as_f64().unwrap_or(0.0);
        cards.push(Card {
            ws: crate::hypr::ws_id(&c["workspace"]).unwrap_or(-1),
            address: s("address"),
            launcher: false,
            class: s("class"),
            title: format!("Скрыто · {}", if s("title").is_empty() { s("class") } else { s("title") }),
            fullscreen: c["fullscreen"].as_i64() == Some(2),
            windows: vec![Win {
                stable_id: c["stableId"].as_str().map(str::to_owned).unwrap_or_else(|| c["stableId"].to_string()),
                at: ((num("at", 0) - mx) as f32, (num("at", 1) - my) as f32),
                size: (num("size", 0) as f32, num("size", 1) as f32),
            }],
            one: true,
            floating: false,
            top: false,
        });
    }
    let ui = crate::screen::ui(mon, &crate::config::Config::load(), "");
    Ok(Open { output, screen, cards, current, ui, grid: None })
}
