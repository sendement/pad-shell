mod actions;
mod capture;
mod chord;
mod config;
mod game;
mod hypr;
mod lenta;
mod pad;
mod plumber;
mod profile;
mod switcher;

use chord::{Action, Btn, Chords, Out};
use plumber::{Mode, Plumber};
use std::time::{Duration, Instant};
use switcher::{Cmd, Reply};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if std::env::args().nth(1).as_deref() == Some("probe") {
        return probe();
    }
    if std::env::args().nth(1).as_deref() == Some("demo") {
        return demo().await;
    }
    if std::env::args().nth(1).as_deref() == Some("lenta-module") {
        return lenta::serve().await;
    }
    lenta::install();

    let cfg = config::Config::load();
    let (tx, mut rx) = mpsc::channel::<(Btn, bool)>(256);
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
        let h = pad::spawn(ptx)?;
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(pad::Event::Button(b, down)) = prx.recv().await {
                let _ = tx.send((b, down)).await;
            }
        });
        Input::Own(h)
    };

    let (reply_tx, mut replies) = mpsc::unbounded_channel();
    let ui = switcher::spawn(reply_tx)?;

    let mut hypr = hypr::Hypr::new();
    profile::install(&mut hypr).await;
    let mut chords = Chords::default();
    // The switcher is up: buttons go to it, the pad stays ours.
    let mut ui_open = false;
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut hup = signal(SignalKind::hangup())?;

    loop {
        let deadline = chords.deadline();
        let outs = tokio::select! {
            ev = rx.recv() => {
                let Some((b, pressed)) = ev else { break };
                log::debug!("{b:?} {}", if pressed { "down" } else { "up" });
                if ui_open && b != Btn::Guide && !chords.guide_held() {
                    let _ = ui.send(Cmd::Input(b, pressed));
                    continue;
                }
                if b == Btn::Guide && pressed {
                    // In the switcher a tap closes it, as anywhere else.
                    chords.menu_by_hold = !ui_open && game::on_screen(&mut hypr).await;
                }
                chords.event(b, pressed, Instant::now())
            }
            r = replies.recv() => {
                let Some(r) = r else { break };
                log::debug!("switcher: {r:?}");
                match r {
                    Reply::Choose { ws } => {
                        // Switch under the full-screen card with no workspace
                        // animation, then drop the overlay.
                        let anim = hypr
                            .json("getoption animations:enabled")
                            .await
                            .ok()
                            .and_then(|v| v["bool"].as_bool().or(v["int"].as_i64().map(|i| i != 0)))
                            .unwrap_or(true);
                        let _ = hypr.eval("hl.config({ animations = { enabled = false } })").await;
                        if let Err(e) = hypr.dispatch(&format!("hl.dsp.focus({{ workspace = {ws} }})")).await {
                            log::warn!("switch to {ws}: {e:#}");
                        }
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let _ = ui.send(Cmd::Hide);
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        if anim {
                            let _ = hypr.eval("hl.config({ animations = { enabled = true } })").await;
                        }
                        ui_open = false;
                        input.pass().await;
                    }
                    Reply::CloseApp { address } => {
                        let lua = format!("hl.dsp.window.close({{ window = \"address:{address}\" }})");
                        if let Err(e) = hypr.dispatch(&lua).await {
                            log::warn!("close {address}: {e:#}");
                        }
                    }
                    Reply::Cancelled => {
                        ui_open = false;
                        input.pass().await;
                    }
                }
                continue;
            }
            _ = sleep_until(deadline) => chords.tick(Instant::now()),
            _ = term.recv() => break,
            _ = int.recv() => break,
            _ = hup.recv() => break,
        };
        for o in outs {
            match o {
                // The switcher keeps the pad till it closes.
                Out::Release if ui_open => {}
                Out::Release => input.pass().await,
                Out::Do(Action::Menu) if ui_open => {
                    let _ = ui.send(Cmd::Cancel);
                }
                Out::Do(Action::Menu) => match actions::switcher_cards(&mut hypr).await {
                    Ok(open) => {
                        log::info!("switcher: {} cards", open.cards.len());
                        ui_open = true;
                        let _ = ui.send(Cmd::Open(open));
                    }
                    Err(e) => log::warn!("switcher: {e:#}"),
                },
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

/// Where the pad comes from.
enum Input {
    /// Our own virtual pad over the grabbed real one.
    Own(pad::Handle),
    /// InputPlumber's, through its DBus intercept.
    Plumber(Plumber),
}

impl Input {
    /// Programs get the pad again.
    async fn pass(&self) {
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
                    if let Reply::Choose { ws } = r {
                        hypr.dispatch(&format!("hl.dsp.focus({{ workspace = {ws} }})")).await?;
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        ui.send(Cmd::Hide)?;
                    }
                }
            }
            "shot" => {
                let path = format!("{}/.cache/pad-shell/demo-{v}.png", std::env::var("HOME")?);
                let mut c = capture::Capture::connect()?;
                capture::save_png(&c.output("eDP-1")?, std::path::Path::new(&path))?;
                println!("shot {path}");
            }
            "l" => press(Btn::Left),
            "r" => press(Btn::Right),
            "a" => press(Btn::A),
            "b" => press(Btn::B),
            "y" => press(Btn::Y),
            _ => anyhow::bail!("unknown step {step}"),
        }
    }
    Ok(())
}
