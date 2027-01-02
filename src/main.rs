mod actions;
mod apps;
mod arrow;
mod askpass;
mod autostart;
mod awake;
mod auth;
mod backup;
mod bar;
mod btagent;
mod cards;
mod ddc;
mod defaults;
mod desks;
mod devices;
mod dnd;
mod night;
mod pointer;
mod capture;
mod chord;
mod code;
mod config;
mod cursor;
mod dummy;
mod edges;
mod dash;
mod edge;
mod dockedit;
mod docks;
mod emoji;
mod fans;
mod feed;
mod finger;
mod frames;
mod free;
mod game;
mod gyro;
mod hotkeys;
mod hover;
mod joints;
mod hypr;
mod help;
mod intro;
mod keysets;
mod hud;
mod glass;
mod lock;
mod locks;
mod icons;
mod idle;
mod iio;
mod theme;
mod term;
mod today;
mod lenta;
mod lights;
mod link;
mod load;
mod media;
mod native;
mod notes;
mod nvml;
mod off;
mod tray;
mod lenta_net;
mod machine;
mod osd;
mod osk;
mod pad;
mod peek;
mod plumber;
mod panel;
mod parts;
mod popup;
mod polkit;
mod power;
mod presets;
mod prints;
mod profile;
mod outs;
mod pace;
mod quick;
mod record;
mod settings;
mod shapes;
mod radial;
mod remap;
mod saver;
mod screen;
mod select;
mod select_ui;
mod sfx;
mod soft;
#[cfg(test)]
mod soft_test;
mod sonypad;
mod start;
mod steamnotes;
mod stick;
mod steampad;
mod storage;
mod swipes;
mod switcher;
mod thumbs;
mod tune;
mod updates;
mod updating;
mod wall;
mod weather;

use chord::{Action, Btn, Chords, Out};
use plumber::{Mode, Plumber};
use std::time::{Duration, Instant};
use switcher::{Cmd, Reply};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

/// A program of ours that root runs: put there by hand (packaging/install-*.sh),
/// or else by the package.
pub fn part(name: &str) -> String {
    let by_hand = format!("/usr/local/lib/pad-shell/{name}");
    if std::path::Path::new(&by_hand).exists() { by_hand } else { format!("/usr/lib/pad-shell/{name}") }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,usvg=error")).init();
    if askpass::called() {
        return askpass::client().await;
    }
    if std::env::args().nth(1).as_deref() == Some("update-ask") {
        return askpass::first().await;
    }
    if std::env::args().nth(1).as_deref() == Some("update-run") {
        return updating::run().await;
    }
    // The login session: which shell (see select.rs).
    if std::env::args().nth(1).as_deref() == Some("hypr-config") {
        return parts::command(std::env::args().nth(2).as_deref());
    }
    if std::env::args().nth(1).as_deref() == Some("do") {
        return actions::tell(&std::env::args().nth(2).unwrap_or_default());
    }
    if std::env::args().nth(1).as_deref() == Some("select") {
        return select::session();
    }
    if std::env::args().nth(1).as_deref() == Some("select-held") {
        println!("{}", select::held());
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("select-ui") {
        let ask = std::env::args().skip_while(|a| a != "--ask").nth(1);
        return select_ui::run(ask).await;
    }
    // The next start goes to this shell ("choose": the choice).
    if std::env::args().nth(1).as_deref() == Some("next-shell") {
        return select::set_next(&std::env::args().nth(2).unwrap_or_else(|| select::CHOOSE.into()));
    }
    if std::env::args().nth(1).as_deref() == Some("probe") {
        return probe();
    }
    if std::env::args().nth(1).as_deref() == Some("demo") {
        return demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("panel-demo") {
        return panel_demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("rescue") {
        return rescue().await;
    }
    if std::env::args().nth(1).as_deref() == Some("lock-demo") {
        return lock_demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("auth-demo") {
        return auth_demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("code-demo") {
        return code_demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("tdp") {
        return power::command(std::env::args().nth(2).as_deref());
    }
    if std::env::args().nth(1).as_deref() == Some("icon") {
        // The icon found for each window class given, saved (for tests).
        for class in std::env::args().skip(2) {
            let t = std::time::Instant::now();
            let icon = icons::of(&class, 96);
            println!("{class}: {} in {:?}", if icon.is_some() { "found" } else { "none" }, t.elapsed());
            if let Some(i) = icon {
                let px: Vec<u8> = i.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
                let path = std::env::temp_dir().join(format!("icon-{}.png", class.replace('/', "_")));
                image::save_buffer(&path, &px, i.size[0] as u32, i.size[1] as u32, image::ColorType::Rgba8)?;
            }
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("type-test") {
        let (tx, _rx) = mpsc::unbounded_channel();
        let k = osk::spawn(tx)?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        locks::spawn();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let text = std::env::args().nth(2).unwrap_or_default();
        // A second word: with Ctrl held.
        k.send(if std::env::args().nth(3).is_some() { osk::Cmd::Keys(text, osk::vk::CTRL) } else { osk::Cmd::Type(text) })?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("lens-demo") {
        // The right stick's finger at (x, y) with its magnifier open, a
        // picture of the screen, then closed (for tests).
        let arg = |n: usize, d: f32| std::env::args().nth(n).and_then(|v| v.parse().ok()).unwrap_or(d);
        let (x, y) = (arg(2, 700.0), arg(3, 400.0));
        let mut hypr = hypr::Hypr::new();
        let s = actions::finger_setup(&mut hypr).await?;
        let mut f = finger::Fingers::new(cursor::spawn()?)?;
        f.set(Some(s.clone()));
        // PAD_SHELL_DEMO_START=1: the apps menu open under it (ours, as in
        // the daemon: its picture reaches the magnifier).
        let (stx, _keep) = mpsc::unbounded_channel();
        if std::env::var_os("PAD_SHELL_DEMO_START").is_some() {
            let st = start::spawn(stx)?;
            st.send(start::Cmd::Toggle(start::Open { output: s.output.clone(), ui: s.ui }))?;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            f.raise();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        f.place(0, x, y);
        tokio::time::sleep(Duration::from_millis(200)).await;
        f.axis(evdev::AbsoluteAxisCode::ABS_RZ, 255);
        tokio::time::sleep(Duration::from_millis(arg(4, 600.0) as u64)).await;
        let dir = std::path::PathBuf::from(std::env::var("HOME")?).join(".cache/pad-shell");
        capture::save_png(&capture::Capture::connect()?.output(&s.output)?, &dir.join("lens.png"))?;
        // Then along, for a few seconds (to see what moving costs).
        let moving = arg(5, 0.0);
        if moving > 0.0 {
            f.axis(evdev::AbsoluteAxisCode::ABS_RX, 9000);
            let t = std::time::Instant::now();
            while t.elapsed().as_secs_f32() < moving {
                f.tick(0.008);
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
            f.axis(evdev::AbsoluteAxisCode::ABS_RX, 0);
        }
        f.axis(evdev::AbsoluteAxisCode::ABS_RZ, 0);
        tokio::time::sleep(Duration::from_millis(400)).await;
        f.set(None);
        return Ok(());
    }
    // `shot <file>`: the focused monitor, with nothing said about it.
    if std::env::args().nth(1).as_deref() == Some("shot") {
        let s = actions::finger_setup(&mut hypr::Hypr::new()).await?;
        let path = std::env::args().nth(2).unwrap_or_else(|| "shot.png".into());
        let mut c = capture::Capture::connect()?;
        // `shot <file> <n> <rows>`: so many pictures one after another, the
        // top rows of each, one under another: a motion to look at.
        let num = |i| std::env::args().nth(i).and_then(|n| n.parse::<u32>().ok());
        let (Some(n), Some(rows)) = (num(3), num(4)) else {
            return capture::save_png(&c.output(&s.output)?, std::path::Path::new(&path));
        };
        let mut all = capture::Rgba { w: 0, h: 0, data: Vec::new() };
        let t = Instant::now();
        for i in 0..n {
            let one = c.output(&s.output)?;
            let rows = rows.min(one.h);
            all.w = one.w;
            all.h += rows;
            all.data.extend_from_slice(&one.data[..(one.w * rows * 4) as usize]);
            println!("{i}: {} ms", t.elapsed().as_millis());
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        return capture::save_png(&all, std::path::Path::new(&path));
    }
    if std::env::args().nth(1).as_deref() == Some("storage") {
        return storage::run(&std::env::args().nth(2).unwrap_or_default()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("steam-guard") {
        return steamnotes::switch(std::env::args().nth(2).as_deref() == Some("on")).await;
    }
    if std::env::args().nth(1).as_deref() == Some("wall") {
        return wall::run(&std::env::args().nth(2).unwrap_or_default(), std::env::args().nth(3).as_deref());
    }
    if std::env::args().nth(1).as_deref() == Some("screenshot") {
        let mut hypr = hypr::Hypr::new();
        return actions::run(&mut hypr, Action::Screenshot).await;
    }
    if std::env::args().nth(1).as_deref() == Some("radial-demo") {
        // The right finger at (x, y): menu open, the stick to (sx, sy),
        // a picture, let go; prints what was chosen (not done). Needs
        // finger_trigger = "menu" in config.toml.
        let arg = |n: usize, d: f32| std::env::args().nth(n).and_then(|v| v.parse().ok()).unwrap_or(d);
        let (x, y, sx, sy) = (arg(2, 960.0), arg(3, 540.0), arg(4, 1.0), arg(5, 0.0));
        let mut hypr = hypr::Hypr::new();
        let s = actions::finger_setup(&mut hypr).await?;
        let mut f = finger::Fingers::new(cursor::spawn()?)?;
        f.set(Some(s.clone()));
        tokio::time::sleep(Duration::from_millis(400)).await;
        f.place(0, x, y);
        f.axis(evdev::AbsoluteAxisCode::ABS_RZ, 255);
        tokio::time::sleep(Duration::from_millis(250)).await;
        f.axis(evdev::AbsoluteAxisCode::ABS_RX, (sx * 30000.0) as i32);
        f.axis(evdev::AbsoluteAxisCode::ABS_RY, (sy * 30000.0) as i32);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let dir = std::path::PathBuf::from(std::env::var("HOME")?).join(".cache/pad-shell");
        capture::save_png(&capture::Capture::connect()?.output(&s.output)?, &dir.join("radial.png"))?;
        f.axis(evdev::AbsoluteAxisCode::ABS_RZ, 0);
        println!("chosen: {:?}", f.take_chosen().map(|c| c.action));
        f.axis(evdev::AbsoluteAxisCode::ABS_RX, 0);
        f.axis(evdev::AbsoluteAxisCode::ABS_RY, 0);
        tokio::time::sleep(Duration::from_millis(200)).await;
        f.set(None);
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("finger-looks") {
        let out = std::env::args().nth(2).unwrap_or_else(|| "finger-looks.png".into());
        return cursor::sheet(std::path::Path::new(&out));
    }
    if std::env::args().nth(1).as_deref() == Some("stick-demo") {
        // Push the right stick right and down for a moment, then press its
        // bumper (for tests; the stick does what config.toml says).
        let mut hypr = hypr::Hypr::new();
        let s = actions::finger_setup(&mut hypr).await?;
        let mut f = finger::Fingers::new(cursor::spawn()?)?;
        f.set(Some(s));
        tokio::time::sleep(Duration::from_millis(800)).await;
        f.axis(evdev::AbsoluteAxisCode::ABS_RX, 25000);
        f.axis(evdev::AbsoluteAxisCode::ABS_RY, 25000);
        for _ in 0..40 {
            f.tick(0.008);
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        f.axis(evdev::AbsoluteAxisCode::ABS_RX, 0);
        f.axis(evdev::AbsoluteAxisCode::ABS_RY, 0);
        tokio::time::sleep(Duration::from_millis(100)).await;
        f.set(None);
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("tap-osk-close") {
        // Tap the keyboard's ✕ with a virtual finger (for tests).
        let mut hypr = hypr::Hypr::new();
        let s = actions::finger_setup(&mut hypr).await?;
        let mut f = finger::Fingers::new(cursor::spawn()?)?;
        f.set(Some(s.clone()));
        tokio::time::sleep(Duration::from_millis(800)).await;
        let (x, y) = osk::close_point(s.screen);
        f.place(0, x, y);
        f.button(evdev::KeyCode::BTN_TR, true);
        tokio::time::sleep(Duration::from_millis(60)).await;
        f.button(evdev::KeyCode::BTN_TR, false);
        tokio::time::sleep(Duration::from_millis(200)).await;
        f.set(None);
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("osk-demo") {
        return osk_demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("swipe-demo") {
        return swipe_demo(std::env::args().nth(2).unwrap_or_default()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("finger-demo") {
        return finger_demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("lenta-module") {
        return lenta::serve().await;
    }
    // Not a second shell over the first for a slip of the hand.
    if let Some(word) = std::env::args().nth(1) {
        anyhow::bail!("no such command: {word} (the shell itself starts without any)");
    }
    let new_here = intro::due();
    lenta::install();

    let cfg = config::Config::load();
    let (tx, mut rx) = mpsc::channel::<(Btn, bool)>(256);
    // Radial menu choices (own pad only).
    let (radial_tx, mut radial_rx) = mpsc::unbounded_channel::<finger::Chosen>();
    let input = if cfg.input == "inputplumber" {
        let ip = Plumber::connect(cfg.pad_devices).await?;
        let (ptx, mut prx) = mpsc::channel(256);
        tokio::spawn(ip.clone().watch(ptx));
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = prx.recv().await {
                match Btn::from_ui(&ev.name) {
                    Some(b) => {
                        let _ = tx.send((b, ev.value > 0.5)).await;
                    }
                    None => log::debug!("unhandled {} {}", ev.name, ev.value),
                }
            }
        });
        Input::Plumber(ip)
    } else {
        let (ptx, mut prx) = mpsc::channel(256);
        let h = pad::spawn(ptx, cursor::spawn()?)?;
        remap::spawn(h.clone());
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = prx.recv().await {
                match ev {
                    pad::Event::Button(b, down) => {
                        let _ = tx.send((b, down)).await;
                    }
                    pad::Event::Radial(c) => {
                        let _ = radial_tx.send(c);
                    }
                }
            }
        });
        Input::Own(h)
    };

    let (reply_tx, mut replies) = mpsc::unbounded_channel();
    let ui = switcher::spawn(reply_tx)?;
    let (pull_tx, mut pulls) = mpsc::unbounded_channel();
    swipes::listen(ui.clone(), pull_tx, free::spawn());
    // So far already, before the panel is there; and it is on its way.
    let (mut pulled, mut pulling) = (0.0f32, None);
    // The switcher and the apps menu the same: so far of the way, and
    // whether these fingers have had what they wanted.
    let (mut grown, mut spent, mut growing) = (0.0f32, false, None);

    if let Err(e) = wall::spawn() {
        log::warn!("wallpaper: {e:#}");
    }

    let (gesture_tx, mut gestures) = mpsc::unbounded_channel();
    if let Err(e) = edges::spawn(gesture_tx) {
        log::warn!("edge swipes: {e:#}");
    }
    if let Err(e) = joints::spawn() {
        log::warn!("windows' joints: {e:#}");
    }
    // A guarded swipe done once, waiting for its second time.
    let mut armed: Option<(edges::Gesture, Instant)> = None;

    let (osk_tx, mut osk_replies) = mpsc::unbounded_channel();
    let osk = osk::spawn(osk_tx)?;
    // The on-screen keyboard is up: buttons go to it, the pad stays ours.
    let mut osk_open = false;

    let (start_tx, mut start_replies) = mpsc::unbounded_channel();
    let start = start::spawn(start_tx)?;

    let (panel_tx, mut panel_replies) = mpsc::unbounded_channel();
    let panel = panel::spawn(panel_tx)?;
    // The control panel is up: buttons go to it, the pad stays ours.
    let mut panel_open = false;
    // The apps menu is open and has the pad (not while it is a mouse).
    let mut start_open = false;
    // The keyboard is up for a field of the shell's own.
    let mut typing: Option<Field> = None;

    let (intro_tx, mut intro_replies) = mpsc::unbounded_channel();
    let intro = intro::spawn(intro_tx)?;
    let (help_tx, mut help_closed) = mpsc::unbounded_channel();
    let help = help::spawn(help_tx)?;
    // The finger was put on its stick for the introduction.
    let mut intro_finger = false;

    let (auth_tx, mut auth_replies) = mpsc::unbounded_channel();
    let auth = auth::spawn(auth_tx)?;
    polkit::spawn(auth.clone());
    askpass::listen(auth.clone());
    btagent::spawn(auth.clone());
    // The password window is up: over all the rest, buttons go to it.
    let mut auth_open = false;
    if let Input::Own(pad) = &input {
        let pad = pad.clone();
        tokio::spawn(code::serve(auth.clone(), move |away| pad.lend(away), code::SOCKET.into(), 0));
    }
    // It wants the keyboard, once it is free.
    let mut auth_types = false;
    // The screen is locked (or being locked): all buttons go to the lock.
    let mut locked = false;
    // Turned off by hand: the next button lights it, and does nothing else.
    let mut screen_off = false;
    // Nobody about: what was done of it (dark, asleep) this time.
    let mut idle_dark = false;
    // Just woken: the press that woke it is not a new "sleep".
    let mut back_at: Option<Instant> = None;
    let mut idle_slept = false;
    // Who keeps it awake, as last told in the log.
    let mut kept_said: Option<String> = None;
    idle::spawn();
    night::spawn();
    autostart::spawn();
    updates::spawn();
    let mut idle_tick = tokio::time::interval(Duration::from_secs(2));
    idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // logind waits for the lock before the machine sleeps.
    let mut sleep_done: Option<tokio::sync::oneshot::Sender<()>> = None;
    // The code or the password is being asked; what came of it.
    let mut opening = false;
    let (opened_tx, mut opened_rx) = mpsc::unbounded_channel::<bool>();
    let (sleep_tx, mut sleep_rx) = mpsc::unbounded_channel();
    lock::watch(sleep_tx);
    let (print_tx, mut print_rx) = mpsc::unbounded_channel::<()>();
    prints::watch(auth.clone(), print_tx);

    tune::spawn();
    saver::spawn();
    fans::spawn();
    osd::spawn();
    hud::spawn();
    outs::spawn();
    if let Err(e) = popup::spawn() {
        log::warn!("popups: {e:#}");
    }
    notes::spawn();
    awake::spawn();
    locks::spawn();
    steamnotes::spawn();
    tray::spawn();
    media::spawn();
    load::spawn();

    let (off_tx, mut off_rx) = mpsc::unbounded_channel();
    actions::set_asker(off_tx.clone());
    actions::listen();
    if new_here {
        // Once the screens are laid out and the launcher is there.
        let tx = off_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let _ = tx.send(Action::Intro);
        });
    }
    off::spawn(off_tx);

    let mut hypr = hypr::Hypr::new();
    lock::allow_restore(&mut hypr).await;
    lock::touch_on(&mut hypr).await;
    tokio::task::spawn_blocking(theme::begin);
    lock::guard();
    // Gone down locked: locked again before anything shows.
    if lock::was_locked() {
        log::warn!("lock: was locked, locking again");
        locked = true;
        input.hold();
        input.ui(true);
        let zoom = actions::finger_setup(&mut hypr).await.map_or(1.0, |s| s.ui);
        let _ = auth.send(auth::Cmd::Lock { scene: Default::default(), ui: zoom, cover: false });
    }
    // Darkened by the shell that ran before (it fell or was updated): only
    // it would have lit them again.
    if let Ok(all) = hypr.json("monitors").await
        && all.as_array().is_some_and(|a| a.iter().any(|m| m["dpmsStatus"] == false))
    {
        log::info!("screens left dark: lit");
        screen_on(&mut hypr).await;
    }
    profile::install(&mut hypr).await;
    // Monitors are laid out anew: the sticks' modes must know their sizes.
    let (resized_tx, mut resized) = mpsc::unbounded_channel();
    screen::spawn(resized_tx);
    let mut chords = Chords::default();
    // The switcher is up: buttons go to it, the pad stays ours.
    let mut ui_open = false;
    // Virtual fingers are on (Xbox + R3).
    let mut fingers_on = false;
    // PC layout is on (a paddle).
    let mut desk_on = false;
    // When the pad was last pressed: who asks, it or the desk.
    let mut pad_at = Instant::now();
    // The panel waits for a chord; Xbox is held meanwhile.
    let (mut catching, mut caught_guide) = (false, false);
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut hup = signal(SignalKind::hangup())?;

    // The dock bar, told what the pad does whenever that changes.
    let bar = bar::spawn().map_err(|e| log::warn!("dock bar: {e:#}")).ok();
    if let Err(e) = dash::spawn() {
        log::warn!("apps dock: {e:#}");
    }
    let mut bar_mode = bar::PadMode::Games;
    // The password's window is out of the keyboard's way.
    let mut auth_up = false;

    loop {
        let up = osk_open && typing == Some(Field::Password);
        if std::mem::replace(&mut auth_up, up) != up {
            let _ = auth.send(auth::Cmd::Keys(up));
        }
        // The panel and the apps menu go by a wheel and a mouse as well; a
        // keyboard, a password and the switcher are for fingers.
        pad::POINTED.store((panel_open || start_open) && !osk_open && !auth_open && !ui_open && !locked, std::sync::atomic::Ordering::SeqCst);
        let mode = if desk_on {
            bar::PadMode::Desk
        } else if fingers_on {
            bar::PadMode::Sticks
        } else {
            bar::PadMode::Games
        };
        if mode != bar_mode {
            bar_mode = mode;
            if let Some(b) = &bar {
                let _ = b.send(bar::Cmd::Mode(mode));
            }
        }
        let deadline = chords.deadline();
        let outs = tokio::select! {
            Some(a) = off_rx.recv() => {
                if a == Action::Sleep && back_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
                    log::info!("power button: the press that woke it");
                    continue;
                }
                // The power button lights a screen turned off by hand, as on a phone.
                if std::mem::take(&mut screen_off) {
                    idle_dark = false;
                    screen_on(&mut hypr).await;
                    if !locked && !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                        input.ui(false);
                        input.pass().await;
                    }
                    continue;
                }
                vec![Out::Do(a)]
            }
            _ = idle_tick.tick() => {
                let away = idle::idle_for();
                if away < Duration::from_secs(10) {
                    idle_slept = false;
                }
                // Back by touch, mouse or a key (the pad lights it itself).
                if screen_off && idle_dark && idle::seat_idle().is_none() {
                    screen_off = false;
                    idle_dark = false;
                    screen_on(&mut hypr).await;
                    if !locked && !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                        input.ui(false);
                        input.pass().await;
                    }
                    continue;
                }
                let cfg = config::Config::load();
                let after = |m: u32| m > 0 && away >= Duration::from_secs(m as u64 * 60);
                // Programs that asked to stay awake (a video, a download):
                // the screen stays lit for some, the machine up for more.
                let dark_due = !screen_off && after(cfg.idle_screen);
                let sleep_due = !idle_slept && after(cfg.idle_sleep);
                let (kept_lit, kept_up) = if dark_due || sleep_due {
                    tokio::task::spawn_blocking(move || {
                        let lit = if dark_due { awake::kept(false) } else { None };
                        let up = if sleep_due { lit.clone().or_else(|| awake::kept(true)) } else { None };
                        (lit, up)
                    })
                    .await
                    .unwrap_or_default()
                } else {
                    (None, None)
                };
                let kept = kept_up.clone().or(kept_lit.clone());
                if kept != kept_said {
                    if let Some(k) = &kept {
                        log::info!("idle for {away:.0?}, kept awake by {k}");
                    }
                    kept_said = kept;
                }
                if dark_due && kept_lit.is_none() {
                    log::info!("idle for {away:.0?}: the screen goes dark");
                    screen_dark(&mut hypr, &mut screen_off, &input).await;
                    idle_dark = screen_off;
                }
                if sleep_due && kept_up.is_none() {
                    idle_slept = true;
                    log::info!("idle for {away:.0?}: sleep");
                    if let Err(e) = off::sleep().await {
                        log::info!("idle sleep: {e:#}");
                    }
                }
                continue;
            }
            Some(sl) = sleep_rx.recv() => {
                if matches!(sl, lock::Sleep::Going(_)) {
                    lock::touch_off(&mut hypr).await;
                }
                match sl {
                    lock::Sleep::Going(done) if lock::on() && !locked => {
                        locked = true;
                        sleep_done = Some(done);
                        // Dark first, the lock under it: nothing of it shows going to sleep.
                        lock_screen(&mut hypr, &auth, &input, &ui, &panel, &osk, ui_open, panel_open, osk_open, Some(&mut screen_off)).await;
                    }
                    lock::Sleep::Going(done) => {
                        screen_dark(&mut hypr, &mut screen_off, &input).await;
                        let _ = done.send(());
                    }
                    lock::Sleep::Asked if !locked => {
                        locked = true;
                        lock_screen(&mut hypr, &auth, &input, &ui, &panel, &osk, ui_open, panel_open, osk_open, None).await;
                    }
                    lock::Sleep::Asked => {}
                    lock::Sleep::Back(slept) => {
                        log::info!("lock: back after {slept:.0?}");
                        back_at = Some(Instant::now());
                        // Opened again under the dark, if the sleep was short;
                        // then lit.
                        if locked && (opening || lock::stays(slept)) {
                            let _ = auth.send(auth::Cmd::Reveal);
                        }
                        if locked && !opening && !lock::stays(slept) {
                            let _ = auth.send(auth::Cmd::Unlock { quiet: true });
                            locked = false;
                            if !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                                input.ui(false);
                                input.pass().await;
                            }
                            tokio::time::sleep(Duration::from_millis(150)).await;
                        }
                        if std::mem::take(&mut screen_off) {
                            idle_dark = false;
                            screen_on(&mut hypr).await;
                        }
                        lock::touch_back();
                    }
                }
                continue;
            }
            // The code's window, if it is up, goes with the lock and says "no"
            // for itself (`opening` ends there).
            Some(()) = print_rx.recv() => {
                if locked {
                    log::info!("lock: opened by a finger");
                    let _ = auth.send(auth::Cmd::Unlock { quiet: false });
                    locked = false;
                    if !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                        input.ui(false);
                        input.pass().await;
                    }
                    if std::mem::take(&mut screen_off) {
                        idle_dark = false;
                        screen_on(&mut hypr).await;
                    }
                }
                continue;
            }
            Some(right) = opened_rx.recv() => {
                opening = false;
                if right && locked {
                    log::info!("lock: opened");
                    let _ = auth.send(auth::Cmd::Unlock { quiet: false });
                    locked = false;
                    if !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                        input.ui(false);
                        input.pass().await;
                    }
                }
                continue;
            }
            Some(()) = resized.recv() => {
                if let Input::Own(pad) = &input
                    && (desk_on || fingers_on)
                    && let Ok(s) = actions::finger_setup(&mut hypr).await
                {
                    if desk_on {
                        pad.desk(Some(s));
                    } else {
                        pad.fingers(Some(s));
                    }
                }
                continue;
            }
            ev = rx.recv() => {
                let Some((b, pressed)) = ev else { break };
                if screen_off {
                    if pressed {
                        screen_off = false;
                        idle_dark = false;
                        screen_on(&mut hypr).await;
                        if !locked && !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                            input.ui(false);
                            input.pass().await;
                        }
                    }
                    continue;
                }
                // Locked: nothing but the lock (the code is read by its service).
                if locked {
                    let _ = auth.send(if b == Btn::R3 && pressed { auth::Cmd::Peek } else { auth::Cmd::Input(b, pressed) });
                    continue;
                }
                // Never what is typed: steps over the keyboard tell the keys.
                if !osk_open && !auth_open {
                    log::debug!("{b:?} {}", if pressed { "down" } else { "up" });
                }
                // A chord is being chosen: the button is only told of.
                if catching {
                    match b {
                        Btn::Guide => caught_guide = pressed,
                        Btn::B if pressed => {
                            let _ = panel.send(panel::Cmd::Caught(caught_guide.then_some(b)));
                        }
                        _ if pressed => {
                            let _ = panel.send(panel::Cmd::Caught(Some(b)));
                        }
                        _ => {}
                    }
                    continue;
                }
                pad_at = Instant::now();
                // The hotkeys' screen: up and down go through it, all else ends it.
                if help::open() && !auth_open && b != Btn::Guide && !chords.guide_held() {
                    if pressed {
                        let _ = help.send(help::Cmd::Input(b));
                    }
                    continue;
                }
                // The introduction: chords go on below, and are only tried.
                if intro::open() && !auth_open && b != Btn::Guide && !chords.guide_held() {
                    if pressed {
                        let _ = intro.send(intro::Cmd::Input(b));
                    }
                    continue;
                }
                // Back paddles: their own actions, anywhere.
                if matches!(b, Btn::Paddle3 | Btn::Paddle4) {
                    // Nothing by themselves: only what a game's layout gives them.
                    continue;
                }
                if matches!(b, Btn::Paddle1 | Btn::Paddle2) {
                    if !pressed {
                        continue;
                    }
                    let cfg = config::Config::load();
                    let what = if b == Btn::Paddle1 { cfg.paddle1 } else { cfg.paddle2 };
                    let Some(a) = hotkeys::action(&what) else { continue };
                    vec![Out::Do(a)]
                } else if auth_open && typing != Some(Field::Password) && b != Btn::Guide && !chords.guide_held() {
                    let _ = auth.send(if b == Btn::R3 && pressed { auth::Cmd::Peek } else { auth::Cmd::Input(b, pressed) });
                    continue;
                } else if ui_open && !auth_open && b != Btn::Guide && !chords.guide_held() {
                    let _ = ui.send(Cmd::Input(b, pressed));
                    continue;
                } else if typing.is_some() && b == Btn::R3 && !chords.guide_held() {
                    if pressed && typing == Some(Field::Password) {
                        let _ = auth.send(auth::Cmd::Peek);
                    } else if pressed {
                        let _ = panel.send(panel::Cmd::Peek);
                    }
                    continue;
                } else if panel_open && typing.is_none() && !matches!(b, Btn::Guide | Btn::Quick) && !chords.guide_held() {
                    let _ = panel.send(panel::Cmd::Input(b, pressed));
                    continue;
                } else if start_open && typing.is_none() && !osk_open && !matches!(b, Btn::Guide | Btn::Quick | Btn::Center) && !chords.guide_held() {
                    let _ = start.send(start::Cmd::Input(b, pressed));
                    continue;
                } else if b == Btn::Center
                    && pressed
                    && !panel_open
                    && !chords.guide_held()
                    && profile::current() == "pc"
                    && config::Config::load().pc_center == "start"
                {
                    vec![Out::Do(Action::StartMenu)]
                } else if osk_open && b != Btn::Guide && !(typing.is_some() && b == Btn::Quick) && !chords.guide_held() {
                    let _ = osk.send(osk::Cmd::Input(b, pressed));
                    continue;
                } else {
                    if b == Btn::Guide && pressed {
                        chords.binds = hotkeys::pad(&config::Config::load());
                        // In the switcher a tap closes it, as anywhere else.
                        chords.menu_by_hold = !ui_open && !intro::open() && game::on_screen(&mut hypr).await;
                    }
                    chords.event(b, pressed, Instant::now())
                }
            }
            r = replies.recv() => {
                let Some(r) = r else { break };
                if !matches!(r, Reply::Try { .. } | Reply::Size { done: false, .. }) {
                    log::debug!("switcher: {r:?}");
                }
                // The others take its place: told once it is gone, and once
                // more for a slow one.
                if matches!(r, Reply::CloseApp { .. } | Reply::MoveTo { .. } | Reply::Put { .. } | Reply::Size { done: true, .. } | Reply::Mode(_)) {
                    let ui = ui.clone();
                    tokio::spawn(async move {
                        for wait in [150, 600] {
                            tokio::time::sleep(Duration::from_millis(wait)).await;
                            if let Ok(now) = actions::switcher_cards(&mut hypr::Hypr::new()).await {
                                let _ = ui.send(Cmd::Places(now));
                            }
                        }
                    });
                }
                match r {
                    Reply::Choose { ws, window, monitor, look } => {
                        // Switch under the full-screen card with no workspace
                        // animation, then drop the overlay.
                        let anim = hypr
                            .json("getoption animations:enabled")
                            .await
                            .ok()
                            .and_then(|v| v["bool"].as_bool().or(v["int"].as_i64().map(|i| i != 0)))
                            .unwrap_or(true);
                        let _ = hypr.eval("hl.config({ animations = { enabled = false } })").await;
                        // A new workspace is made on the monitor in focus.
                        if let Some(m) = monitor
                            && let Err(e) = hypr.dispatch(&format!("hl.dsp.focus({{ monitor = {} }})", hypr::lua_str(&m))).await
                        {
                            log::warn!("focus {m}: {e:#}");
                        }
                        // The hidden desk lies over the others: shown, or put away.
                        let lua = match &window {
                            Some(a) if ws < 0 => format!("padshell.show_hidden({})", hypr::lua_str(a)),
                            _ => format!("padshell.hidden({})", ws < 0),
                        };
                        if let Err(e) = hypr.eval(&lua).await {
                            log::warn!("hidden desk: {e:#}");
                        }
                        if ws > 0 && let Err(e) = hypr.dispatch(&format!("hl.dsp.focus({{ workspace = {ws} }})")).await {
                            log::warn!("switch to {ws}: {e:#}");
                        }
                        // The canvas where the map has come down.
                        if let Some((x, y)) = look
                            && let Err(e) = hypr.eval(&format!("padshell.canvas.leap({ws}, {x:.1}, {y:.1})")).await
                        {
                            log::warn!("canvas: {e:#}");
                        }
                        if ws > 0 && let Some(a) = window {
                            let lua = hypr::focus(&format!("address:{a}"));
                            if let Err(e) = hypr.dispatch(&lua).await {
                                log::warn!("focus {a}: {e:#}");
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let _ = ui.send(Cmd::Hide);
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        if anim {
                            let _ = hypr.eval("hl.config({ animations = { enabled = true } })").await;
                        }
                        let _ = hypr.eval("padshell.hold_desks(false)").await;
                        ui_open = false;
                        if osk_open || panel_open || auth_open {
                            input.hold();
                        } else {
                            input.ui(false);
                            input.pass().await;
                        }
                    }
                    Reply::Try { address, ws, at } => {
                        match hypr.ask(&format!("padshell.canvas.try({}, {ws}, {:.1}, {:.1})", hypr::lua_str(&address), at.0, at.1)).await {
                            Ok(t) => {
                                let _ = ui.send(Cmd::Parted { ws, address, all: switcher::map::parted(&t) });
                            }
                            Err(e) => log::warn!("canvas: {e:#}"),
                        }
                    }
                    Reply::Size { address, ws, to, reach, done } => {
                        let e: String = ["l", "t", "r", "b"].iter().zip(to).filter_map(|(k, v)| Some(format!("{k} = {:.1}, ", v?))).collect();
                        match hypr.ask(&format!("padshell.canvas.size({}, {ws}, {{ {e} }}, {reach:.1}, {done})", hypr::lua_str(&address))).await {
                            Ok(t) if !done => {
                                let _ = ui.send(Cmd::Parted { ws, address, all: switcher::map::parted(&t) });
                            }
                            Ok(_) => {}
                            Err(e) => log::warn!("canvas: {e:#}"),
                        }
                    }
                    Reply::Mode(sticky) => {
                        if let Err(e) = actions::canvas_mode(sticky).await {
                            log::warn!("canvas: {e:#}");
                        }
                        if let Ok(now) = actions::switcher_cards(&mut hypr).await {
                            let _ = ui.send(Cmd::Places(now));
                        }
                    }
                    Reply::Put { address, ws, at } => {
                        let lua = format!("padshell.canvas.put({}, {ws}, {:.1}, {:.1})", hypr::lua_str(&address), at.0, at.1);
                        if let Err(e) = hypr.eval(&lua).await {
                            log::warn!("put {address} on {ws}: {e:#}");
                        }
                        if let Ok(now) = actions::switcher_cards(&mut hypr).await {
                            let _ = ui.send(Cmd::Places(now));
                        }
                    }
                    Reply::MoveTo { address, ws: ..0, .. } => {
                        if let Err(e) = hypr.eval(&format!("padshell.hide({}, true)", hypr::lua_str(&address))).await {
                            log::warn!("hide {address}: {e:#}");
                        }
                    }
                    Reply::MoveTo { address, ws, monitor: Some(m) } => {
                        let lua = format!("padshell.new_desk({}, {ws}, {})", hypr::lua_str(&address), hypr::lua_str(&m));
                        if let Err(e) = hypr.eval(&lua).await {
                            log::warn!("move {address} to a new {ws} on {m}: {e:#}");
                        }
                    }
                    Reply::MoveTo { address, ws, .. } => {
                        let lua = format!("hl.dsp.window.move({{ workspace = {ws}, window = {}, follow = false }})", hypr::lua_str(&format!("address:{address}")));
                        if let Err(e) = hypr.dispatch(&lua).await {
                            log::warn!("move {address} to {ws}: {e:#}");
                        }
                    }
                    Reply::CloseApp { address } => {
                        let lua = format!("hl.dsp.window.close({{ window = \"address:{address}\" }})");
                        if let Err(e) = hypr.dispatch(&lua).await {
                            log::warn!("close {address}: {e:#}");
                        }
                    }
                    Reply::Cancelled => {
                        let _ = hypr.eval("padshell.hold_desks(false)").await;
                        ui_open = false;
                        if osk_open || panel_open || auth_open {
                            input.hold();
                        } else {
                            input.ui(false);
                            input.pass().await;
                        }
                    }
                }
                continue;
            }
            r = osk_replies.recv() => {
                let Some(r) = r else { break };
                match r {
                    osk::Reply::Typed(t) => {
                        let _ = match typing {
                            Some(Field::Panel) => panel.send(panel::Cmd::Typed(t)).is_ok(),
                            Some(Field::Password) => auth.send(auth::Cmd::Typed(t)).is_ok(),
                            Some(Field::Start) => start.send(start::Cmd::Typed(t)).is_ok(),
                            None => false,
                        };
                    }
                    osk::Reply::Closed => {
                        osk_open = false;
                        match typing.take() {
                            Some(Field::Panel) => {
                                let _ = panel.send(panel::Cmd::Untype);
                            }
                            Some(Field::Start) => {
                                let _ = start.send(start::Cmd::Untype);
                            }
                            _ => {}
                        }
                        if auth_open && std::mem::take(&mut auth_types) && open_osk(&mut hypr, &osk, false, true).await {
                            osk_open = true;
                            typing = Some(Field::Password);
                        }
                        if !ui_open && !panel_open && !start_open && !auth_open {
                            input.ui(false);
                            input.pass().await;
                        }
                    }
                    osk::Reply::Field => {
                        if !osk_open && !ui_open && !panel_open && !start_open && !auth_open && auto_osk(&mut hypr).await && open_osk(&mut hypr, &osk, true, false).await {
                            osk_open = true;
                            input.hold();
                            input.ui(true);
                        }
                    }
                }
                continue;
            }
            r = start_replies.recv() => {
                match r {
                    None => break,
                    Some(start::Reply::Keyboard(true)) => {
                        if !osk_open && !auth_open && !panel_open && open_osk(&mut hypr, &osk, false, true).await {
                            typing = Some(Field::Start);
                            osk_open = true;
                            input.hold();
                            input.ui(true);
                        } else {
                            let _ = start.send(start::Cmd::Untype);
                        }
                    }
                    Some(start::Reply::Open(on)) => {
                        // With the pad as a mouse it goes about by that.
                        start_open = on && !desk_on && !fingers_on;
                        if start_open {
                            input.hold();
                            input.ui(true);
                        } else if !on && !locked && !ui_open && !osk_open && !panel_open && !auth_open {
                            input.ui(false);
                            input.pass().await;
                        }
                    }
                    Some(start::Reply::Keyboard(false)) => {
                        if typing == Some(Field::Start) {
                            let _ = osk.send(osk::Cmd::Close);
                        }
                    }
                }
                continue;
            }
            r = panel_replies.recv() => {
                let then = match r {
                    None => break,
                    Some(panel::Reply::Keyboard(true)) => {
                        if panel_open && !osk_open && !auth_open && open_osk(&mut hypr, &osk, false, true).await {
                            typing = Some(Field::Panel);
                            osk_open = true;
                        } else {
                            let _ = panel.send(panel::Cmd::Untype);
                        }
                        continue;
                    }
                    Some(panel::Reply::Keyboard(false)) => {
                        if typing == Some(Field::Panel) {
                            let _ = osk.send(osk::Cmd::Close);
                        }
                        continue;
                    }
                    Some(panel::Reply::Catch(on)) => {
                        (catching, caught_guide) = (on, false);
                        continue;
                    }
                    Some(panel::Reply::Closed(then)) => then,
                };
                (panel_open, catching) = (false, false);
                if typing == Some(Field::Panel) {
                    let _ = osk.send(osk::Cmd::Close);
                }
                if !ui_open && !osk_open && !start_open && !auth_open {
                    input.ui(false);
                    input.pass().await;
                }
                let Some(a) = then else { continue };
                // Its last frame leaves the screen first (screenshots).
                tokio::time::sleep(Duration::from_millis(60)).await;
                vec![Out::Do(a)]
            }
            r = auth_replies.recv() => {
                match r {
                    None => break,
                    Some(auth::Reply::Opened { types }) => {
                        let types = types && !devices::at_keys();
                        auth_open = true;
                        input.hold();
                        input.ui(true);
                        // The switcher makes way.
                        if ui_open {
                            let _ = ui.send(Cmd::Cancel);
                        }
                        // (The control panel stays, under it: it may have asked.)
                        if osk_open {
                            auth_types = types;
                            let _ = osk.send(osk::Cmd::Close);
                        } else if types && open_osk(&mut hypr, &osk, false, true).await {
                            osk_open = true;
                            typing = Some(Field::Password);
                        }
                    }
                    Some(auth::Reply::Keyboard(true)) => {
                        if auth_open && !osk_open && open_osk(&mut hypr, &osk, false, true).await {
                            osk_open = true;
                            typing = Some(Field::Password);
                        }
                    }
                    Some(auth::Reply::Keyboard(false)) => {
                        auth_types = false;
                        if typing == Some(Field::Password) {
                            let _ = osk.send(osk::Cmd::Close);
                        }
                    }
                    Some(auth::Reply::Locked) => {
                        if let Some(d) = sleep_done.take() {
                            let _ = d.send(());
                        }
                    }
                    Some(auth::Reply::LockGone) => {
                        if let Some(d) = sleep_done.take() {
                            let _ = d.send(());
                        }
                        if locked {
                            locked = false;
                            if !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                                input.ui(false);
                                input.pass().await;
                            }
                        }
                    }
                    Some(auth::Reply::Unlock) => {
                        if locked && !opening {
                            opening = true;
                            let (output, zoom) = match actions::finger_setup(&mut hypr).await {
                                Ok(s) => (s.output, s.ui),
                                Err(_) => (String::new(), 1.0),
                            };
                            let auth = auth.clone();
                            let tx = opened_tx.clone();
                            tokio::spawn(async move {
                                let _ = tx.send(lock::open(auth, output, zoom).await);
                            });
                        }
                    }
                    Some(auth::Reply::Closed) => {
                        auth_open = false;
                        auth_types = false;
                        if typing == Some(Field::Password) {
                            let _ = osk.send(osk::Cmd::Close);
                        }
                        if !ui_open && !osk_open && !panel_open && !start_open {
                            input.ui(false);
                            input.pass().await;
                        }
                    }
                }
                continue;
            }
            r = intro_replies.recv() => {
                let on = match r {
                    None => break,
                    Some(intro::Reply::Finger(on)) => on,
                    Some(intro::Reply::Closed) => {
                        if !locked && !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                            input.ui(false);
                            input.pass().await;
                        }
                        false
                    }
                };
                if let Input::Own(pad) = &input {
                    if on && !fingers_on && !desk_on && let Ok(s) = actions::finger_setup(&mut hypr).await {
                        pad.fingers(Some(s));
                        (fingers_on, intro_finger) = (true, true);
                    } else if !on && std::mem::take(&mut intro_finger) {
                        pad.fingers(None);
                        fingers_on = false;
                    }
                }
                let _ = intro.send(intro::Cmd::Finger(fingers_on));
                continue;
            }
            p = pulls.recv() => {
                let p = match p {
                    None => break,
                    Some(swipes::Touch::Panel(p)) => Ok(p),
                    Some(swipes::Touch::Switcher(d) | swipes::Touch::Start(d)) if d.is_none() || locked || auth_open => {
                        // Whichever it is: the other does not mind.
                        let _ = ui.send(Cmd::Grow(None));
                        let _ = start.send(start::Cmd::Grow(None));
                        (grown, spent, growing) = (0.0, false, None);
                        continue;
                    }
                    Some(swipes::Touch::Switcher(d)) if ui_open => {
                        let _ = ui.send(Cmd::Grow(d));
                        spent = true;
                        continue;
                    }
                    Some(swipes::Touch::Start(d)) if spent || start::open() => {
                        // (Asked for a moment ago, it may not be up yet.)
                        let _ = start.send(start::Cmd::Grow(d));
                        spent = true;
                        continue;
                    }
                    Some(t @ (swipes::Touch::Switcher(Some(d)) | swipes::Touch::Start(Some(d)))) => {
                        grown += d;
                        // The panel in its place only goes: that is not
                        // done by a touch.
                        let switcher = matches!(t, swipes::Touch::Switcher(_));
                        if spent || grown < if switcher && panel_open { 0.2 } else { 0.05 } {
                            continue;
                        }
                        spent = true;
                        growing = (!(switcher && panel_open)).then_some(grown);
                        Err(if switcher { Action::Menu } else { Action::StartMenu })
                    }
                    Some(_) => continue,
                };
                match p {
                    Err(a) => vec![Out::Do(a)],
                    Ok(p) => {
                        if panel_open {
                            let _ = panel.send(panel::Cmd::Fingers(p));
                            pulled = 0.0;
                            continue;
                        }
                        match p {
                            swipes::Panel::Pull(dx) if !locked && !ui_open && !auth_open => pulled += dx,
                            _ => pulled = 0.0,
                        }
                        // Towards the middle from its side, and meant.
                        let on = if config::Config::load().panel_side == "left" { pulled } else { -pulled };
                        if on < 12.0 {
                            continue;
                        }
                        pulled = 0.0;
                        pulling = Some(on);
                        vec![Out::Do(Action::QuickSettings)]
                    }
                }
            }
            r = help_closed.recv() => {
                if r.is_none() {
                    break;
                }
                if !locked && !ui_open && !osk_open && !panel_open && !start_open && !auth_open {
                    input.ui(false);
                    input.pass().await;
                }
                continue;
            }
            c = radial_rx.recv() => {
                let Some(c) = c else { continue };
                log::info!("radial menu: {}", c.action);
                match radial_action(&mut hypr, &input, &osk, &c).await {
                    Some(a) => vec![Out::Do(a)],
                    None => continue,
                }
            }
            g = gestures.recv() => {
                let Some(g) = g else { continue };
                log::debug!("swipe {g:?}");
                if ui_open || auth_open || intro::open() || help::open() {
                    continue;
                }
                if actions::guarded(&mut hypr).await
                    && armed.is_none_or(|(a, t)| a != g || t.elapsed() > ARMED)
                {
                    armed = Some((g, Instant::now()));
                    hypr.note(match g {
                        edges::Gesture::QuickSettings => "Повторите жест, чтобы открыть панель",
                        _ => "Повторите жест, чтобы выйти из игры",
                    })
                    .await;
                    continue;
                }
                armed = None;
                match g {
                    edges::Gesture::Home => vec![Out::Do(Action::Home)],
                    edges::Gesture::Switcher => {
                        // Its buttons then go to the switcher, as after Xbox.
                        input.hold();
                        vec![Out::Do(Action::Menu)]
                    }
                    edges::Gesture::QuickSettings => vec![Out::Do(Action::QuickSettings)],
                }
            }
            _ = sleep_until(deadline) => chords.tick(Instant::now()),
            _ = term.recv() => break,
            _ = int.recv() => break,
            _ = hup.recv() => break,
        };
        for mut o in outs {
            // The apps menu is the PC profile's. The button for it does in
            // the game one what Xbox does, unless its dock was given one.
            if o == Out::Do(Action::StartMenu) && profile::current() != "pc" && !config::Config::load().start_in_game() {
                o = Out::Do(Action::Menu);
            }
            // The docks' keyboard is another's now.
            if let Out::Do(a) = &o
                && !matches!(a, Action::Dock | Action::Level(..) | Action::Media(_) | Action::MicMute | Action::Layout | Action::Screenshot | Action::Record | Action::RecordPause)
            {
                docks::leave();
            }
            // Whatever else is asked for, the hotkeys' screen makes way.
            if let Out::Do(a) = &o
                && help::open()
                && !matches!(a, Action::Help | Action::Level(..) | Action::Media(_) | Action::MicMute | Action::Layout | Action::Screenshot | Action::Record | Action::RecordPause)
            {
                let _ = help.send(help::Cmd::Close);
            }
            // Whatever else opens, the apps menu makes way.
            if let Out::Do(
                Action::Menu | Action::QuickSettings | Action::PowerMenu | Action::Panel(_) | Action::Settings | Action::Home | Action::ShowDesktop | Action::WsPrev | Action::WsNext,
            ) = &o
            {
                let _ = start.send(start::Cmd::Close);
            }
            match o {
                // Locked: the power button may still put it to sleep.
                Out::Do(a) if locked && !matches!(a, Action::Sleep | Action::Level(..)) => log::debug!("locked: not {a:?}"),
                Out::Release if locked => {}
                // What puts it to sleep or makes it louder is done; all else is only tried.
                Out::Do(a) if intro::open() && !auth_open && !intro::lets(a) => {
                    let _ = intro.send(intro::Cmd::Act(a));
                }
                Out::Do(Action::Help) if help::open() => {
                    let _ = help.send(help::Cmd::Close);
                }
                Out::Do(Action::Help) if auth_open || ui_open => {}
                Out::Do(Action::Help) => match actions::finger_setup(&mut hypr).await {
                    Ok(s) => {
                        let _ = start.send(start::Cmd::Close);
                        if panel_open {
                            let _ = panel.send(panel::Cmd::Close);
                        }
                        if osk_open {
                            let _ = osk.send(osk::Cmd::Close);
                        }
                        if help.send(help::Cmd::Show { output: s.output, ui: s.ui }).is_ok() {
                            input.hold();
                            input.ui(true);
                        }
                    }
                    Err(e) => log::warn!("hotkeys' screen: {e:#}"),
                },
                Out::Do(Action::Intro) if auth_open => {}
                Out::Do(Action::Intro) => match actions::finger_setup(&mut hypr).await {
                    Ok(s) => {
                        let _ = start.send(start::Cmd::Close);
                        if ui_open {
                            let _ = ui.send(Cmd::Cancel);
                        }
                        if panel_open {
                            let _ = panel.send(panel::Cmd::Close);
                        }
                        if osk_open {
                            let _ = osk.send(osk::Cmd::Close);
                        }
                        if intro.send(intro::Cmd::Show { output: s.output }).is_ok() {
                            intro::up();
                            input.hold();
                            input.ui(true);
                            let _ = intro.send(intro::Cmd::Finger(fingers_on));
                        }
                    }
                    Err(e) => log::warn!("introduction: {e:#}"),
                },
                Out::Do(Action::Print(add, n)) => {
                    tokio::spawn(prints::manage(auth.clone(), add, n as usize));
                }
                Out::Do(Action::ScreenOff) => {
                    // The panel's last frame goes first.
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    screen_dark(&mut hypr, &mut screen_off, &input).await;
                }
                Out::Do(Action::Lock) => {
                    locked = true;
                    lock_screen(&mut hypr, &auth, &input, &ui, &panel, &osk, ui_open, panel_open, osk_open, None).await;
                }
                // The switcher keeps the pad till it closes.
                Out::Release if ui_open || osk_open || panel_open || auth_open => {}
                // A password is asked: no screens of ours over it, Xbox says no.
                Out::Do(Action::Menu) if auth_open => {
                    let _ = auth.send(auth::Cmd::Refuse);
                }
                Out::Do(Action::QuickSettings | Action::PowerMenu | Action::Panel(_) | Action::Settings) if auth_open => {}
                Out::Do(Action::Osk) if auth_open && !osk_open => {
                    if open_osk(&mut hypr, &osk, false, true).await {
                        osk_open = true;
                        typing = Some(Field::Password);
                    }
                }
                Out::Release => input.pass().await,
                // Fingers down on the touchpad, the switcher up: it goes.
                Out::Do(Action::Menu | Action::ShowDesktop) if ui_open => {
                    let _ = ui.send(Cmd::Cancel);
                }
                Out::Do(Action::QuickSettings) if panel_open => {
                    let _ = panel.send(panel::Cmd::Close);
                }
                Out::Do(Action::PowerMenu) if panel_open => {
                    let _ = panel.send(panel::Cmd::At(off::PAGE));
                }
                // The same keys once more put it away.
                Out::Do(Action::Panel(page)) if panel_open => {
                    let _ = panel.send(panel::Cmd::Again(page));
                }
                Out::Do(Action::Settings) if panel_open => {
                    let _ = panel.send(panel::Cmd::Again(""));
                }
                // The switcher has the screen.
                Out::Do(Action::QuickSettings | Action::PowerMenu | Action::Panel(_) | Action::Settings) if ui_open => {}
                Out::Do(Action::Dock) if auth_open || ui_open || panel_open || osk_open => {}
                // Over a full-screen window there are none: the panel has it all.
                Out::Do(Action::Dock) => match actions::finger_setup(&mut hypr).await {
                    Ok(s) => {
                        let _ = start.send(start::Cmd::Close);
                        if !docks::toggle(&s.output) {
                            actions::ask(Action::QuickSettings);
                        }
                    }
                    Err(e) => log::warn!("docks: {e:#}"),
                },
                Out::Do(a @ (Action::QuickSettings | Action::PowerMenu | Action::Panel(_) | Action::Settings)) => match actions::finger_setup(&mut hypr).await {
                    Ok(s) => {
                        let left = config::Config::load().panel_side == "left";
                        let at = match a {
                            Action::PowerMenu => Some(off::PAGE),
                            Action::Panel(page) => Some(page),
                            _ => None,
                        };
                        let win = a == Action::Settings;
                        panel_open = panel.send(panel::Cmd::Open(panel::Open { output: s.output, ui: s.ui, left, at, win, pull: pulling.take() })).is_ok();
                        if panel_open {
                            // It would lie over the panel, its buttons taken.
                            if osk_open {
                                let _ = osk.send(osk::Cmd::Close);
                            }
                            input.hold();
                            input.ui(true);
                        }
                    }
                    Err(e) => {
                        log::warn!("control panel: {e:#}");
                        input.pass().await;
                    }
                },
                // Xbox with the panel up puts it away.
                Out::Do(Action::StartMenu) => match actions::finger_setup(&mut hypr).await {
                    Ok(s) => {
                        let _ = start.send(start::Cmd::Toggle(start::Open { output: s.output, ui: s.ui }));
                        if let Some(d) = growing.take() {
                            let _ = start.send(start::Cmd::Grow(Some(d)));
                        }
                    }
                    Err(e) => log::warn!("apps menu: {e:#}"),
                },
                Out::Do(Action::Menu) if panel_open => {
                    let _ = panel.send(panel::Cmd::Close);
                }
                Out::Do(Action::Menu) => match actions::switcher_cards(&mut hypr).await {
                    Ok(open) => {
                        log::info!("switcher: {} cards", open.cards.len());
                        ui_open = true;
                        // Their numbers stay as told till it goes.
                        let _ = hypr.eval("padshell.hold_desks(true)").await;
                        let _ = ui.send(Cmd::Open(open));
                        if let Some(d) = growing.take() {
                            let _ = ui.send(Cmd::Grow(Some(d)));
                        }
                        input.ui(true);
                    }
                    Err(e) => {
                        log::warn!("switcher: {e:#}");
                        input.pass().await;
                    }
                },
                Out::Do(Action::Osk) if osk_open => {
                    let _ = osk.send(osk::Cmd::Close);
                }
                Out::Do(Action::Osk) => {
                    if open_osk(&mut hypr, &osk, false, false).await {
                        osk_open = true;
                        input.hold();
                        input.ui(true);
                    }
                }
                Out::Do(Action::PointerMode) => {
                    let Input::Own(pad) = &input else {
                        hypr.note("Палец работает только со своим падом (input = \"evdev\")").await;
                        continue;
                    };
                    if fingers_on {
                        pad.fingers(None);
                        fingers_on = false;
                        hypr.note("Стики снова у игр").await;
                    } else {
                        match actions::finger_setup(&mut hypr).await {
                            Ok(s) => {
                                pad.fingers(Some(s));
                                fingers_on = true;
                                let (r, l) = config::Config::load().stick_modes();
                                let (r, l) = (finger::Mode::parse(&r), finger::Mode::parse(&l));
                                hypr.note(&format!("Стики: левый — {}, правый — {}", l.words(), r.words())).await;
                            }
                            Err(e) => log::warn!("fingers: {e:#}"),
                        }
                    }
                }
                // kadr wants a pointer: not for a pad that has none.
                Out::Do(Action::Screenshot)
                    if profile::current() == "pc"
                        && (desk_on || fingers_on || pad_at.elapsed() > Duration::from_secs(2))
                        && config::Config::load().pc_shot == "kadr"
                        && let Some(kadr) = actions::kadr() =>
                {
                    if let Err(e) = actions::shot_by_kadr(&mut hypr, &kadr).await {
                        log::warn!("kadr: {e:#}");
                    }
                }
                Out::Do(Action::PresetNext) => {
                    let Input::Own(pad) = &input else {
                        hypr.note("Стики работают только со своим падом (input = \"evdev\")").await;
                        continue;
                    };
                    let Some(p) = presets::next(&config::Config::load(), desk_on, desk_on || fingers_on) else {
                        hypr.note("Пресетов стиков нет").await;
                        continue;
                    };
                    let (left, right) = if desk_on { ("desk_left", "desk_right") } else { ("stick_left", "stick_right") };
                    let set = config::set(left, toml_edit::value(p.left.as_str())).and_then(|_| config::set(right, toml_edit::value(p.right.as_str())));
                    if let Err(e) = set {
                        log::warn!("stick preset: {e:#}");
                        continue;
                    }
                    if !desk_on && !fingers_on {
                        match actions::finger_setup(&mut hypr).await {
                            Ok(s) => {
                                pad.fingers(Some(s));
                                fingers_on = true;
                            }
                            Err(e) => {
                                log::warn!("fingers: {e:#}");
                                continue;
                            }
                        }
                    }
                    hypr.note(&format!("Стики: {}", p.title())).await;
                }
                Out::Do(a @ (Action::PassQuick | Action::PassGuide)) => {
                    let Input::Own(pad) = &input else { continue };
                    // The launcher reads the pad too, but has no use for these,
                    // and in front it would take the A for its own.
                    let mut who = pad.listeners();
                    who.retain(|n| n != "lenta");
                    let class = hypr.json("activewindow").await.ok().and_then(|w| w["class"].as_str().map(str::to_lowercase));
                    let launcher = class.is_some_and(|c| c.ends_with("lenta"));
                    log::info!("{a:?} for {who:?}{}", if launcher { ", launcher in front" } else { "" });
                    if who.is_empty() {
                        hypr.note("Эту кнопку сейчас некому передать: геймпад не слушает ни одна программа").await;
                    } else if launcher && a == Action::PassQuick {
                        hypr.note("Поверх лаунчера кнопка не передаётся: перейдите в нужную программу").await;
                    } else {
                        pad.press_guide(a == Action::PassQuick);
                    }
                }
                Out::Do(Action::Desk) => {
                    let Input::Own(pad) = &input else {
                        hypr.note("Режим ПК работает только со своим падом (input = \"evdev\")").await;
                        continue;
                    };
                    log::info!("PC layout {}", if desk_on { "off" } else { "on" });
                    if desk_on {
                        pad.desk(None);
                        desk_on = false;
                        hypr.note("Режим ПК выключен").await;
                    } else {
                        match actions::finger_setup(&mut hypr).await {
                            Ok(s) => {
                                pad.desk(Some(s));
                                desk_on = true;
                                let c = config::Config::load();
                                let (l, r) = (finger::Mode::parse(&c.desk_left), finger::Mode::parse(&c.desk_right));
                                hypr.note(&format!(
                                    "Режим ПК: левый стик — {}, правый — {}; RT/LT — клики, A — Enter, B — Esc",
                                    l.desk_words(),
                                    r.desk_words()
                                ))
                                .await;
                            }
                            Err(e) => log::warn!("PC layout: {e:#}"),
                        }
                    }
                }
                Out::Do(a) => {
                    log::info!("action {a:?}");
                    if let Err(e) = actions::run(&mut hypr, a).await {
                        log::warn!("{a:?}: {e:#}");
                    }
                }
            }
        }
    }

    // Leave the pads as we found them: everything to games.
    input.release().await;
    log::info!("bye");
    Ok(())
}

/// The screen dark (it lights by a button: see `screen_off`).
async fn screen_dark(hypr: &mut hypr::Hypr, screen_off: &mut bool, input: &Input) {
    if *screen_off {
        return;
    }
    match hypr.dispatch("hl.dsp.dpms({ action = \"off\" })").await {
        Ok(()) => {
            log::info!("screen off");
            *screen_off = true;
            input.hold();
        }
        Err(e) => log::warn!("screen off: {e:#}"),
    }
}

/// Light the screen turned off by hand.
async fn screen_on(hypr: &mut hypr::Hypr) {
    log::info!("screen on");
    if let Err(e) = hypr.dispatch("hl.dsp.dpms({ action = \"on\" })").await {
        log::warn!("screen on: {e:#}");
    }
}

/// Lock the screen: ours put away, the pad kept, the screen as it was
/// blurred under the lock.
#[allow(clippy::too_many_arguments)]
async fn lock_screen(
    hypr: &mut hypr::Hypr,
    auth: &smithay_client_toolkit::reexports::calloop::channel::Sender<auth::Cmd>,
    input: &Input,
    ui: &smithay_client_toolkit::reexports::calloop::channel::Sender<Cmd>,
    panel: &smithay_client_toolkit::reexports::calloop::channel::Sender<panel::Cmd>,
    osk: &smithay_client_toolkit::reexports::calloop::channel::Sender<osk::Cmd>,
    ui_open: bool,
    panel_open: bool,
    osk_open: bool,
    dark: Option<&mut bool>,
) {
    log::info!("lock: locking");
    input.hold();
    input.ui(true);
    if ui_open {
        let _ = ui.send(Cmd::Cancel);
    }
    if panel_open {
        let _ = panel.send(panel::Cmd::Close);
    }
    if osk_open {
        let _ = osk.send(osk::Cmd::Close);
    }
    let (output, zoom) = match actions::finger_setup(hypr).await {
        Ok(s) => (s.output, s.ui),
        Err(_) => (String::new(), 1.0),
    };
    let cover = dark.is_some();
    let desks = actions::desks(hypr).await.unwrap_or_default();
    let t = Instant::now();
    let making = tokio::task::spawn_blocking(move || lock::scene(output, cover, desks));
    let scene = tokio::time::timeout(Duration::from_millis(900), making).await;
    let scene = Box::new(scene.ok().and_then(|s| s.ok()).unwrap_or_default());
    log::debug!("lock: its picture in {:?}", t.elapsed());
    if let Some(off) = dark {
        screen_dark(hypr, off, input).await;
    }
    let _ = auth.send(auth::Cmd::Lock { scene, ui: zoom, cover });
}

/// Whose field the shell's keyboard types into.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    Panel,
    /// The apps menu's search.
    Start,
    Password,
}

/// Where the pad comes from.
enum Input {
    /// Our own virtual pad over the grabbed real one.
    Own(pad::Handle),
    /// InputPlumber's, through its DBus intercept.
    Plumber(Plumber),
}

/// Do a radial menu's choice; a shell action is handed back.
async fn radial_action(
    hypr: &mut hypr::Hypr,
    input: &Input,
    osk: &smithay_client_toolkit::reexports::calloop::channel::Sender<osk::Cmd>,
    c: &finger::Chosen,
) -> Option<Action> {
    use osk::vk::{CTRL, SHIFT, Special};
    // The menu has just gone: let the focus settle on what was under it.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let keys = |t: &str, m| {
        let _ = osk.send(osk::Cmd::Keys(t.into(), m));
    };
    match c.action.as_str() {
        "copy" => keys("c", CTRL),
        "paste" => keys("v", CTRL),
        "cut" => keys("x", CTRL),
        "undo" => keys("z", CTRL),
        "redo" => keys("z", CTRL | SHIFT),
        "select_all" => keys("a", CTRL),
        "enter" => {
            let _ = osk.send(osk::Cmd::Key(Special::Return, 0));
        }
        "escape" => {
            let _ = osk.send(osk::Cmd::Key(Special::Escape, 0));
        }
        "keyboard" => return Some(Action::Osk),
        "screenshot" => return Some(Action::Screenshot),
        "record" => return Some(Action::Record),
        "close" => return Some(Action::Close),
        "right_click" => {
            // The pointer to the finger, then a click there.
            let mons = hypr.json("monitors").await.ok()?;
            let m = mons.as_array()?.iter().find(|m| m["name"].as_str() == Some(c.output.as_str()))?;
            let (x, y) = (m["x"].as_f64()? as f32 + c.at.0, m["y"].as_f64()? as f32 + c.at.1);
            let lua = format!("hl.dsp.cursor.move({{ x = {}, y = {} }})", x.round(), y.round());
            if let Err(e) = hypr.dispatch(&lua).await {
                log::warn!("right click: {e:#}");
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            if let Input::Own(pad) = input {
                pad.click(evdev::KeyCode::BTN_RIGHT);
            }
        }
        other => log::warn!("radial menu: unknown action {other}"),
    }
    None
}

/// Show the keyboard on the focused monitor.
async fn open_osk(
    hypr: &mut hypr::Hypr,
    osk: &smithay_client_toolkit::reexports::calloop::channel::Sender<osk::Cmd>,
    auto: bool,
    own: bool,
) -> bool {
    match actions::finger_setup(hypr).await {
        Ok(s) => osk.send(osk::Cmd::Open(osk::Place { output: s.output, screen: s.screen, auto, own })).is_ok(),
        Err(e) => {
            log::warn!("keyboard: {e:#}");
            false
        }
    }
}

/// May the keyboard come up by itself over the window in front?
async fn auto_osk(hypr: &mut hypr::Hypr) -> bool {
    let cfg = config::Config::load();
    if !cfg.osk_auto {
        return false;
    }
    if cfg.osk_auto_keys && devices::keyboard() {
        log::debug!("text field: a real keyboard is there");
        return false;
    }
    let class = hypr
        .json("activewindow")
        .await
        .ok()
        .and_then(|w| w["class"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let ok = !cfg.osk_auto_skip.iter().any(|c| c.eq_ignore_ascii_case(&class));
    log::debug!("text field in {class}: {}", if ok { "keyboard" } else { "skipped" });
    ok
}

/// How long a guarded swipe waits for its second time.
const ARMED: Duration = Duration::from_secs(3);

impl Input {
    /// The shell's screen is up or gone (fingers work over it).
    fn ui(&self, open: bool) {
        if let Input::Own(h) = self {
            h.ui(open || intro::open() || help::open());
        }
    }

    /// The shell takes the pad.
    fn hold(&self) {
        if let Input::Own(h) = self {
            h.hold();
        }
    }

    /// Programs get the pad again.
    async fn pass(&self) {
        // Whatever else has closed, the introduction or the hotkeys' screen
        // still has it.
        if intro::open() || help::open() {
            return self.hold();
        }
        match self {
            Input::Own(h) => h.pass(),
            Input::Plumber(ip) => ip.set_mode_all(Mode::Pass).await,
        }
    }

    /// On the way out.
    async fn release(&self) {
        match self {
            Input::Own(h) => h.pass(),
            Input::Plumber(ip) => ip.set_mode_all(Mode::None).await,
        }
    }
}

async fn sleep_until(t: Option<Instant>) {
    match t {
        Some(t) => tokio::time::sleep_until(t.into()).await,
        None => std::future::pending().await,
    }
}

/// `pad-shell probe`: list windows and save captures of the screen and of
/// every window to ~/.cache/pad-shell/probe, with timings.
fn probe() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("HOME")?).join(".cache/pad-shell/probe");
    std::fs::create_dir_all(&dir)?;
    let t = Instant::now();
    let mut c = capture::Capture::connect()?;
    println!("connect {:?}", t.elapsed());
    let out = std::env::args().nth(2).unwrap_or_else(|| "eDP-1".into());
    let t = Instant::now();
    let img = c.output(&out)?;
    println!("output {out}: {}x{} in {:?}", img.w, img.h, t.elapsed());
    capture::save_png(&img, &dir.join("output.png"))?;
    for (i, w) in c.toplevels()?.into_iter().enumerate() {
        let t = Instant::now();
        match c.window(&w.identifier) {
            Ok(img) => {
                println!("{:?} {} {:?}: {}x{} in {:?}", w.identifier, w.app_id, w.title, img.w, img.h, t.elapsed());
                capture::save_png(&img, &dir.join(format!("win{i}.png")))?;
            }
            Err(e) => println!("{:?} {} {:?}: {e}", w.identifier, w.app_id, w.title),
        }
    }
    Ok(())
}

/// `pad-shell demo [steps]`: drive the switcher without a pad, for testing.
/// Steps (comma separated): open, wait:<ms>, shot:<name>, l, r, a, b, y.
async fn demo() -> anyhow::Result<()> {
    let steps = std::env::args().nth(2).unwrap_or_else(|| "open,wait:800,shot:cards,r,wait:400,shot:next,a,wait:600".into());
    let (reply_tx, mut replies) = mpsc::unbounded_channel();
    let ui = switcher::spawn(reply_tx)?;
    bar::gather_once();
    let mut hypr = hypr::Hypr::new();
    for step in steps.split(',') {
        let (k, v) = step.split_once(':').unwrap_or((step, ""));
        let press = |b| {
            let _ = ui.send(Cmd::Input(b, true));
            let _ = ui.send(Cmd::Input(b, false));
        };
        match k {
            "open" => ui.send(Cmd::Open(actions::switcher_cards(&mut hypr).await?))?,
            "wait" => {
                let until = Instant::now() + Duration::from_millis(v.parse()?);
                while let Ok(Some(r)) = tokio::time::timeout_at(until.into(), replies.recv()).await {
                    println!("reply {r:?}");
                    if let Reply::Choose { ws, .. } = r {
                        hypr.dispatch(&format!("hl.dsp.focus({{ workspace = {ws} }})")).await?;
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        ui.send(Cmd::Hide)?;
                    }
                }
            }
            "shot" => {
                let path = format!("{}/.cache/pad-shell/demo-{v}.png", std::env::var("HOME")?);
                let mut c = capture::Capture::connect()?;
                capture::save_png(&c.output(&actions::finger_setup(&mut hypr).await?.output)?, std::path::Path::new(&path))?;
                println!("shot {path}");
            }
            "l" => press(Btn::Left),
            "r" => press(Btn::Right),
            "a" => press(Btn::A),
            "b" => press(Btn::B),
            "y" => press(Btn::Y),
            "x" => press(Btn::X),
            "u" => press(Btn::Up),
            "d" => press(Btn::Down),
            "lb" => press(Btn::L1),
            "rb" => press(Btn::R1),
            _ => anyhow::bail!("unknown step {step}"),
        }
    }
    Ok(())
}

/// `pad-shell panel-demo [steps]`: the control panel without a pad, for
/// testing. Steps: wait:<ms>, shot:<name>, u, d, l, r, a, b, x, y, lb, rb,
/// start, peek; k-<button>: to the keyboard, when the panel has it up
/// (real: `a` on a tile switches it).
async fn panel_demo() -> anyhow::Result<()> {
    let steps = std::env::args().nth(2).unwrap_or_else(|| "wait:1500,shot:quick,rb,wait:200,shot:power".into());
    let (tx, mut replies) = mpsc::unbounded_channel();
    let p = panel::spawn(tx)?;
    bar::gather_once();
    // Ours too, unless the daemon has them already.
    notes::spawn();
    tray::spawn();
    media::spawn();
    load::spawn();
    let mut hypr = hypr::Hypr::new();
    let s = actions::finger_setup(&mut hypr).await?;
    let left = config::Config::load().panel_side == "left";
    let (ktx, mut typed) = mpsc::unbounded_channel();
    let keys = osk::spawn(ktx)?;
    p.send(panel::Cmd::Open(panel::Open { output: s.output.clone(), ui: s.ui, left, at: None, win: false, pull: None }))?;
    for step in steps.split(',') {
        // The daemon's part between the panel and the keyboard.
        while let Ok(r) = replies.try_recv() {
            println!("reply {r:?}");
            if let panel::Reply::Keyboard(on) = r {
                keys.send(if on {
                    osk::Cmd::Open(osk::Place { output: s.output.clone(), screen: s.screen, auto: false, own: true })
                } else {
                    osk::Cmd::Close
                })?;
            }
        }
        while let Ok(r) = typed.try_recv() {
            p.send(match r {
                osk::Reply::Typed(t) => panel::Cmd::Typed(t),
                osk::Reply::Closed => panel::Cmd::Untype,
                osk::Reply::Field => continue,
            })?;
        }
        let (k, v) = step.split_once(':').unwrap_or((step, ""));
        // k-…: the button goes to the keyboard.
        let (to_keys, k) = match k.strip_prefix("k-") {
            Some(k) => (true, k),
            None => (false, k),
        };
        let b = match k {
            "wait" => {
                tokio::time::sleep(Duration::from_millis(v.parse()?)).await;
                continue;
            }
            "shot" => {
                let path = format!("{}/.cache/pad-shell/panel-{v}.png", std::env::var("HOME")?);
                capture::save_png(&capture::Capture::connect()?.output(&s.output)?, std::path::Path::new(&path))?;
                println!("shot {path}");
                continue;
            }
            "u" => Btn::Up,
            "d" => Btn::Down,
            "l" => Btn::Left,
            "r" => Btn::Right,
            "a" => Btn::A,
            "b" => Btn::B,
            "y" => Btn::Y,
            "x" => Btn::X,
            "start" => Btn::Start,
            "rt" => Btn::R2,
            // Words as if typed on the keyboard.
            "type" => {
                p.send(panel::Cmd::Typed(osk::Typed::Text(v.to_owned(), 0)))?;
                tokio::time::sleep(Duration::from_millis(40)).await;
                continue;
            }
            "peek" => {
                p.send(panel::Cmd::Peek)?;
                tokio::time::sleep(Duration::from_millis(40)).await;
                continue;
            }
            "lb" => Btn::L1,
            "rb" => Btn::R1,
            // To a settings page by its name, no walking past switches.
            "at" => {
                p.send(panel::Cmd::At(v.to_owned().leak()))?;
                tokio::time::sleep(Duration::from_millis(40)).await;
                continue;
            }
            // A button while a chord is being chosen.
            "caught" => {
                p.send(panel::Cmd::Caught(Btn::from_ui(&format!("ui_{v}"))))?;
                tokio::time::sleep(Duration::from_millis(40)).await;
                continue;
            }
            _ => anyhow::bail!("unknown step {step}"),
        };
        for down in [true, false] {
            if to_keys {
                keys.send(osk::Cmd::Input(b, down))?;
            } else {
                p.send(panel::Cmd::Input(b, down))?;
            }
        }
        // A frame, for where things are now.
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    while let Ok(r) = replies.try_recv() {
        println!("reply {r:?}");
    }
    Ok(())
}

/// `pad-shell auth-demo [steps]`: the password window without polkit, for
/// testing; "верно"/"right" is the password. Steps: wait:<ms>, shot:<name>,
/// type:<text>, peek, a, b, x, rt; k-<button>: to the keyboard.
/// The lock for a few seconds, with shots; it opens by itself at the end.
async fn lock_demo() -> anyhow::Result<()> {
    let (tx, mut replies) = mpsc::unbounded_channel();
    let w = auth::spawn(tx)?;
    let s = actions::finger_setup(&mut hypr::Hypr::new()).await?;
    // The wallpaper is this process's to know.
    wall::spawn()?;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    // "cover": as going to sleep, black; then opened unseen.
    let cover = std::env::args().nth(2).as_deref() == Some("cover");
    w.send(auth::Cmd::Lock { scene: Box::new(lock::scene(s.output.clone(), cover, actions::desks(&mut hypr::Hypr::new()).await?)), ui: s.ui, cover })?;
    let shot = |name: &str| -> anyhow::Result<()> {
        let path = format!("{}/.cache/pad-shell/lock-{name}.png", std::env::var("HOME")?);
        capture::save_png(&capture::Capture::connect()?.output(&s.output)?, std::path::Path::new(&path))?;
        println!("shot {path}");
        Ok(())
    };
    let run = async {
        loop {
            match replies.recv().await {
                Some(auth::Reply::Locked) => break,
                Some(auth::Reply::LockGone) | None => anyhow::bail!("not locked"),
                _ => {}
            }
        }
        // "hold": monitors come and go meanwhile (from outside).
        if std::env::args().nth(2).as_deref() == Some("hold") {
            tokio::time::sleep(Duration::from_secs(11)).await;
            return anyhow::Ok(());
        }
        for n in 0..4 {
            shot(&format!("comes{n}"))?;
            tokio::time::sleep(Duration::from_millis(70)).await;
        }
        // As with a reader.
        w.send(auth::Cmd::Print(true))?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        shot("screen")?;
        if cover {
            w.send(auth::Cmd::Unlock { quiet: true })?;
            tokio::time::sleep(Duration::from_millis(120)).await;
            shot("fading")?;
            tokio::time::sleep(Duration::from_millis(600)).await;
            shot("after")?;
            return anyhow::Ok(());
        }
        let (atx, _answers) = mpsc::unbounded_channel();
        w.send(auth::Cmd::Ask(auth::Ask {
            id: "lock".into(),
            kind: auth::Kind::Password,
            output: s.output.clone(),
            ui: s.ui,
            message: "Экран заблокирован".into(),
            who: None,
            command: None,
            user: "sendem".into(),
            answer: atx,
        }))?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        for b in [Btn::A, Btn::Right, Btn::A, Btn::Up, Btn::A] {
            w.send(auth::Cmd::Input(b, true))?;
            w.send(auth::Cmd::Input(b, false))?;
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        shot("password")?;
        w.send(auth::Cmd::Wrong("Неверный пароль".into()))?;
        tokio::time::sleep(Duration::from_millis(600)).await;
        shot("wrong")?;
        anyhow::Ok(())
    };
    let r = tokio::time::timeout(Duration::from_secs(12), run).await;
    w.send(auth::Cmd::Unlock { quiet: false })?;
    for n in 0..4 {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = shot(&format!("goes{n}"));
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    r??;
    Ok(())
}

/// The shell kept falling while locked and systemd gave up on it: the lock
/// alone, as little of the shell as can be (its own pads reading, no panel,
/// no virtual pad). Opened: the shell is started again. Not locked: nothing.
async fn rescue() -> anyhow::Result<()> {
    if !lock::was_locked() {
        log::info!("rescue: not locked, nothing to do");
        return Ok(());
    }
    // Called at every fall (OnFailure): only when systemd gave up on it,
    // not while it comes back by itself.
    let state = || {
        std::process::Command::new("systemctl")
            .args(["--user", "show", "pad-shell.service", "-p", "ActiveState", "--value"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let until = Instant::now() + Duration::from_secs(6);
    loop {
        match state().as_str() {
            "failed" | "inactive" => break,
            "active" | "reloading" => {
                log::info!("rescue: the shell is back by itself");
                return Ok(());
            }
            _ if Instant::now() > until => return Ok(()),
            _ => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    log::warn!("rescue: the shell is down while locked, locking on my own");
    lock::guard();
    let mut hypr = hypr::Hypr::new();
    lock::allow_restore(&mut hypr).await;
    let (output, zoom) = match actions::finger_setup(&mut hypr).await {
        Ok(s) => (s.output, s.ui),
        Err(_) => (String::new(), 1.0),
    };
    let (tx, mut replies) = mpsc::unbounded_channel();
    let auth = auth::spawn(tx)?;
    auth.send(auth::Cmd::Lock { scene: Default::default(), ui: zoom, cover: false })?;
    // The gamepad code's window (the root service reads the pad itself).
    tokio::spawn(code::serve(auth.clone(), |_| {}, code::SOCKET.into(), 0));
    let (ptx, mut pads) = mpsc::unbounded_channel();
    select::read_pads(ptx);
    let (otx, mut opened) = mpsc::unbounded_channel::<bool>();
    let mut opening = false;
    loop {
        tokio::select! {
            Some((b, pressed)) = pads.recv() => {
                let _ = auth.send(if b == Btn::R3 && pressed { auth::Cmd::Peek } else { auth::Cmd::Input(b, pressed) });
            }
            r = replies.recv() => match r {
                Some(auth::Reply::Locked) => log::info!("rescue: locked"),
                Some(auth::Reply::Unlock) if !opening => {
                    opening = true;
                    let (auth, output, otx) = (auth.clone(), output.clone(), otx.clone());
                    tokio::spawn(async move {
                        let _ = otx.send(lock::open(auth, output, zoom).await);
                    });
                }
                // Not locked by us: tried again (the shell's mark stays).
                Some(auth::Reply::LockGone) | None => anyhow::bail!("rescue: could not lock"),
                _ => {}
            },
            Some(right) = opened.recv() => {
                opening = false;
                if right {
                    log::info!("rescue: opened");
                    auth.send(auth::Cmd::Unlock { quiet: false })?;
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    break;
                }
            }
        }
    }
    lock::set_locked(false);
    // The shell once more, from a clean slate.
    let _ = std::process::Command::new("systemctl").args(["--user", "reset-failed", "pad-shell.service"]).status();
    let _ = std::process::Command::new("systemctl").args(["--user", "start", "--no-block", "pad-shell.service"]).status();
    Ok(())
}

async fn auth_demo() -> anyhow::Result<()> {
    tokio::task::spawn_blocking(theme::apply_hypr).await?;
    let steps = std::env::args().nth(2).unwrap_or_else(|| "wait:600,type:abcdef,wait:400,shot:auth,b,wait:400".into());
    let (tx, mut replies) = mpsc::unbounded_channel();
    let w = auth::spawn(tx)?;
    let s = actions::finger_setup(&mut hypr::Hypr::new()).await?;
    let (ktx, mut typed) = mpsc::unbounded_channel();
    let keys = osk::spawn(ktx)?;
    let (atx, mut answers) = mpsc::unbounded_channel();
    // PAD_SHELL_DEMO_KIND: the Bluetooth windows.
    let (kind, message, who, command) = match std::env::var("PAD_SHELL_DEMO_KIND").as_deref() {
        Ok("confirm") => (auth::Kind::BtConfirm, "«Pixel 9» хочет подключиться. На нём должно быть это же число.".into(), None, Some("482916".into())),
        Ok("show") => (auth::Kind::BtShow, "Наберите это число на «K380 Keyboard» и нажмите Enter.".into(), None, Some("093517".into())),
        Ok("print") => (auth::Kind::Print, "Правый большой палец: прикладывайте его к сканеру и убирайте, каждый раз немного иначе. Если сканер в кнопке питания, не нажимайте её.".into(), None, None),
        Ok("code") => (auth::Kind::Code { new: false }, "Команда sudo ждёт подтверждения".into(), Some("fish".into()), Some("pacman -Syu".into())),
        Ok("pin") => (auth::Kind::BtPin, "«Old Speaker» просит PIN-код. Он есть в инструкции к устройству.".into(), None, None),
        _ => (
            auth::Kind::Password,
            "Чтобы запустить «/usr/bin/pacman» от имени суперпользователя, подтвердите, что это вы".to_owned(),
            Some("polka".to_owned()),
            Some("/usr/bin/pacman -U --noconfirm /home/user/.cache/polka/some-package-1.0-1-x86_64.pkg.tar.zst".to_owned()),
        ),
    };
    w.send(auth::Cmd::Ask(auth::Ask {
        id: "demo".into(),
        kind,
        output: s.output.clone(),
        ui: s.ui,
        message,
        who,
        command,
        user: "sendem".into(),
        answer: atx,
    }))?;
    let mut up = false;
    for step in steps.split(',') {
        let (k, v) = step.split_once(':').unwrap_or((step, ""));
        let (to_keys, k) = match k.strip_prefix("k-") {
            Some(k) => (true, k),
            None => (false, k),
        };
        let until = Instant::now() + Duration::from_millis(if k == "wait" { v.parse()? } else { 40 });
        match k {
            "wait" => {}
            "type" => {
                for c in v.chars() {
                    w.send(auth::Cmd::Typed(osk::Typed::Text(c.into(), 0)))?;
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            }
            "peek" => w.send(auth::Cmd::Peek)?,
            "print" => w.send(auth::Cmd::Print(true))?,
            "stage" => w.send(auth::Cmd::Stage(v.parse()?, 21))?,
            "say" => w.send(auth::Cmd::Say(v.into()))?,
            "shot" => {
                let path = format!("{}/.cache/pad-shell/auth-{v}.png", std::env::var("HOME")?);
                capture::save_png(&capture::Capture::connect()?.output(&s.output)?, std::path::Path::new(&path))?;
                println!("shot {path}");
            }
            _ => {
                let b = match k {
                    "u" => Btn::Up,
                    "d" => Btn::Down,
                    "l" => Btn::Left,
                    "r" => Btn::Right,
                    "a" => Btn::A,
                    "b" => Btn::B,
                    "x" => Btn::X,
                    "rt" => Btn::R2,
                    _ => anyhow::bail!("unknown step {step}"),
                };
                for down in [true, false] {
                    if to_keys {
                        keys.send(osk::Cmd::Input(b, down))?;
                    } else {
                        w.send(auth::Cmd::Input(b, down))?;
                    }
                }
            }
        }
        // The daemon's part, and polkit's, meanwhile.
        loop {
            tokio::select! {
                Some(r) = replies.recv() => {
                    println!("window: {r:?}");
                    let want = matches!(r, auth::Reply::Opened { types: true } | auth::Reply::Keyboard(true));
                    if want && !up {
                        keys.send(osk::Cmd::Open(osk::Place { output: s.output.clone(), screen: s.screen, auto: false, own: true }))?;
                        up = true;
                        w.send(auth::Cmd::Keys(true))?;
                    } else if !want {
                        keys.send(osk::Cmd::Close)?;
                    }
                }
                Some(r) = typed.recv() => match r {
                    osk::Reply::Typed(t) => w.send(auth::Cmd::Typed(t))?,
                    osk::Reply::Closed => {
                        up = false;
                        w.send(auth::Cmd::Keys(false))?;
                    }
                    osk::Reply::Field => {}
                },
                Some(a) = answers.recv() => {
                    println!("answer: {a:?}");
                    if let auth::Answer::Password(p) = a {
                        let right = matches!(p.as_str(), "right" | "верно");
                        let w = w.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(900)).await;
                            let _ = w.send(if right {
                                auth::Cmd::Done
                            } else {
                                auth::Cmd::Wrong("Неверный пароль. Осталось попыток: 2".into())
                            });
                        });
                    }
                }
                _ = tokio::time::sleep_until(until.into()) => break,
            }
        }
    }
    Ok(())
}

/// `pad-shell code-demo <socket> [steps]`: the gamepad code's window with a
/// trial service (pad-shell-code built with `try`) and a made-up pad, which
/// only such a service believes. Steps: p:<buttons of U D L R A B X Y
/// [ ] { } (bumpers, triggers), m v g (Menu, View, Guide)>, wait:<ms>,
/// seen:<ms> (till a window comes), gone:<ms>, shot:<name>.
async fn code_demo() -> anyhow::Result<()> {
    use evdev::{AbsInfo, AbsoluteAxisCode as Abs, AttributeSet, EventType, InputEvent, KeyCode as K, UinputAbsSetup};
    let socket = std::env::args().nth(2).unwrap_or_default();
    let steps = std::env::args().nth(3).unwrap_or_default();
    let mut keys = AttributeSet::<K>::new();
    for k in [K::BTN_SOUTH, K::BTN_EAST, K::BTN_NORTH, K::BTN_WEST, K::BTN_TL, K::BTN_TR, K::BTN_SELECT, K::BTN_START, K::BTN_MODE] {
        keys.insert(k);
    }
    let mut pad = evdev::uinput::VirtualDevice::builder()?.name("pad-shell trial pad").with_keys(&keys)?;
    for (a, lo, hi) in [(Abs::ABS_HAT0X, -1, 1), (Abs::ABS_HAT0Y, -1, 1), (Abs::ABS_Z, 0, 1023), (Abs::ABS_RZ, 0, 1023)] {
        pad = pad.with_absolute_axis(&UinputAbsSetup::new(a, AbsInfo::new(0, lo, hi, 0, 0, 0)))?;
    }
    let mut pad = pad.build()?;
    let s = actions::finger_setup(&mut hypr::Hypr::new()).await?;
    let (tx, mut replies) = mpsc::unbounded_channel();
    let w = auth::spawn(tx)?;
    let lend = |away| println!("pad {}", if away { "lent" } else { "back" });
    tokio::spawn(code::serve(w, lend, socket.into(), unsafe { libc::geteuid() }));
    for step in steps.split(',') {
        let (k, v) = step.split_once(':').unwrap_or((step, ""));
        match k {
            "wait" => tokio::time::sleep(Duration::from_millis(v.parse()?)).await,
            "seen" | "gone" => {
                let want = k == "seen";
                let t = tokio::time::timeout(Duration::from_millis(v.parse()?), async {
                    while let Some(r) = replies.recv().await {
                        if matches!(r, auth::Reply::Opened { .. }) == want {
                            break;
                        }
                    }
                });
                println!("{k}: {}", if t.await.is_ok() { "yes" } else { "NO" });
            }
            "shot" => {
                let path = format!("{}/.cache/pad-shell/code-{v}.png", std::env::var("HOME")?);
                capture::save_png(&capture::Capture::connect()?.output(&s.output)?, std::path::Path::new(&path))?;
            }
            "p" => {
                for c in v.chars() {
                    let key = |k: K| (EventType::KEY.0, k.0, 1);
                    let abs = |a: Abs, v| (EventType::ABSOLUTE.0, a.0, v);
                    let (t, code, v) = match c {
                        'U' => abs(Abs::ABS_HAT0Y, -1),
                        'D' => abs(Abs::ABS_HAT0Y, 1),
                        'L' => abs(Abs::ABS_HAT0X, -1),
                        'R' => abs(Abs::ABS_HAT0X, 1),
                        '{' => abs(Abs::ABS_Z, 1023),
                        '}' => abs(Abs::ABS_RZ, 1023),
                        'A' => key(K::BTN_SOUTH),
                        'B' => key(K::BTN_EAST),
                        'X' => key(K::BTN_NORTH),
                        'Y' => key(K::BTN_WEST),
                        '[' => key(K::BTN_TL),
                        ']' => key(K::BTN_TR),
                        'm' => key(K::BTN_START),
                        'v' => key(K::BTN_SELECT),
                        'g' => key(K::BTN_MODE),
                        c => anyhow::bail!("no button {c}"),
                    };
                    for v in [v, 0] {
                        pad.emit(&[InputEvent::new(t, code, v)])?;
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                }
            }
            _ => anyhow::bail!("unknown step {step}"),
        }
    }
    Ok(())
}

/// `pad-shell finger-demo`: show the fingers, move the right one with a
/// pretend stick, touch and hold, and save the screen (for testing).
async fn finger_demo() -> anyhow::Result<()> {
    let mut hypr = hypr::Hypr::new();
    let setup = actions::finger_setup(&mut hypr).await?;
    let output = setup.output.clone();
    let mut f = finger::Fingers::new(cursor::spawn()?)?;
    f.set(Some(setup));
    tokio::time::sleep(Duration::from_millis(300)).await;
    f.axis(evdev::AbsoluteAxisCode::ABS_RX, 20000);
    f.axis(evdev::AbsoluteAxisCode::ABS_RY, -12000);
    for _ in 0..40 {
        f.tick(0.008);
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    f.axis(evdev::AbsoluteAxisCode::ABS_RX, 0);
    f.axis(evdev::AbsoluteAxisCode::ABS_RY, 0);
    f.button(evdev::KeyCode::BTN_TR, true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let dir = std::path::PathBuf::from(std::env::var("HOME")?).join(".cache/pad-shell");
    let img = capture::Capture::connect()?.output(&output)?;
    capture::save_png(&img, &dir.join("finger.png"))?;
    f.button(evdev::KeyCode::BTN_TR, false);
    f.set(None);
    tokio::time::sleep(Duration::from_millis(200)).await;
    println!("shot {}", dir.join("finger.png").display());
    Ok(())
}

/// `pad-shell swipe-demo home|hold|top`: a virtual finger swipes from an
/// edge, as a person would (the running shell sees it; for testing).
async fn swipe_demo(what: String) -> anyhow::Result<()> {
    use evdev::KeyCode as K;
    let mut hypr = hypr::Hypr::new();
    let setup = actions::finger_setup(&mut hypr).await?;
    let mut f = finger::Fingers::new(cursor::spawn()?)?;
    f.set(Some(setup));
    // Hyprland needs a moment to take the new touch screen.
    tokio::time::sleep(Duration::from_millis(800)).await;
    let toward_edge = if what == "top" { -32767 } else { 32767 };
    push(&mut f, toward_edge, 900).await;
    f.button(K::BTN_TR, true);
    tokio::time::sleep(Duration::from_millis(60)).await;
    push(&mut f, -toward_edge, 200).await;
    if what == "hold" {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    f.button(K::BTN_TR, false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    if what == "hold" {
        // In the switcher now: drag the row sideways, then tap a card.
        let dir = std::path::PathBuf::from(std::env::var("HOME")?).join(".cache/pad-shell");
        let out = actions::finger_setup(&mut hypr).await?.output;
        tokio::time::sleep(Duration::from_millis(500)).await;
        capture::save_png(&capture::Capture::connect()?.output(&out)?, &dir.join("swipe1.png"))?;
        push(&mut f, -32767, 250).await;
        f.button(K::BTN_TR, true);
        tokio::time::sleep(Duration::from_millis(40)).await;
        f.axis(evdev::AbsoluteAxisCode::ABS_RX, -32767);
        for _ in 0..demo_ms(240) / 8 {
            f.tick(0.008);
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        f.axis(evdev::AbsoluteAxisCode::ABS_RX, 0);
        f.button(K::BTN_TR, false);
        tokio::time::sleep(Duration::from_millis(500)).await;
        capture::save_png(&capture::Capture::connect()?.output(&out)?, &dir.join("swipe2.png"))?;
        f.button(K::BTN_TR, true);
        tokio::time::sleep(Duration::from_millis(80)).await;
        f.button(K::BTN_TR, false);
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    f.set(None);
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}

/// Hold the right stick up or down for `ms` (as long at 1200 px/s).
async fn push(f: &mut finger::Fingers, ry: i32, ms: u64) {
    let ms = demo_ms(ms);
    f.axis(evdev::AbsoluteAxisCode::ABS_RY, ry);
    for _ in 0..ms / 8 {
        f.tick(0.008);
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    f.axis(evdev::AbsoluteAxisCode::ABS_RY, 0);
}

/// A stick push's length for the configured finger speed.
fn demo_ms(ms: u64) -> u64 {
    let speed = config::Config::load().finger_speed.clamp(100.0, 10000.0);
    (ms as f32 * 1200.0 / speed) as u64
}

/// `pad-shell osk-demo [hold]`: show the keyboard, walk it with pad buttons and
/// save the screen (types nothing: no A).
async fn osk_demo() -> anyhow::Result<()> {
    let mut hypr = hypr::Hypr::new();
    let s = actions::finger_setup(&mut hypr).await?;
    let (tx, _rx) = mpsc::unbounded_channel();
    let k = osk::spawn(tx)?;
    k.send(osk::Cmd::Open(osk::Place { output: s.output.clone(), screen: s.screen, auto: false, own: false }))?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    // `osk-demo hold`: right held, with pictures on the way.
    if std::env::args().nth(2).as_deref() == Some("hold") {
        let mut c = capture::Capture::connect()?;
        k.send(osk::Cmd::Input(Btn::Right, true))?;
        let t = std::time::Instant::now();
        let mut shots = Vec::new();
        for i in 0..6 {
            tokio::time::sleep(Duration::from_millis(220 * i + 60).saturating_sub(t.elapsed())).await;
            shots.push((t.elapsed().as_millis(), c.output(&s.output)?));
        }
        k.send(osk::Cmd::Input(Btn::Right, false))?;
        k.send(osk::Cmd::Close)?;
        for (i, (ms, img)) in shots.iter().enumerate() {
            println!("osk-hold{i}.png at {ms} ms");
            let path = std::path::PathBuf::from(std::env::var("HOME")?).join(format!(".cache/pad-shell/osk-hold{i}.png"));
            capture::save_png(img, &path)?;
        }
        return Ok(());
    }
    for b in [Btn::Right, Btn::Right, Btn::Up, Btn::L2, Btn::Select] {
        k.send(osk::Cmd::Input(b, true))?;
        k.send(osk::Cmd::Input(b, false))?;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let dir = std::path::PathBuf::from(std::env::var("HOME")?).join(".cache/pad-shell");
    capture::save_png(&capture::Capture::connect()?.output(&s.output)?, &dir.join("osk.png"))?;
    // Drag it by its bar up and left with a virtual finger, let go.
    let mut f = finger::Fingers::new(cursor::spawn()?)?;
    f.set(Some(s.clone()));
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (bx, by) = osk::bar_point(s.screen);
    f.place(0, bx, by);
    f.button(evdev::KeyCode::BTN_TR, true);
    for k in 1..=30 {
        tokio::time::sleep(Duration::from_millis(12)).await;
        let t = k as f32 / 30.0;
        f.place(0, bx - 380.0 * t, by - 520.0 * t);
        f.button(evdev::KeyCode::BTN_TR, true);
    }
    f.button(evdev::KeyCode::BTN_TR, false);
    tokio::time::sleep(Duration::from_millis(500)).await;
    capture::save_png(&capture::Capture::connect()?.output(&s.output)?, &dir.join("osk2.png"))?;
    f.set(None);
    k.send(osk::Cmd::Close)?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}
