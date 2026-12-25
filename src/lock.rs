//! The lock screen: after sleep (as set) or when asked for. The password
//! window (`auth.rs`) holds the Wayland session lock and draws on it what
//! is here: the clock, the bar, what came meanwhile; the shell's keyboard
//! is drawn into it for the password (nothing else shows over a lock).
//! Opened with the gamepad code, the password as the way round.
//!
//! The screen locks before the machine sleeps (logind waits for it), so
//! nothing of what was on it shows on waking; after a sleep shorter than
//! the setting it opens again by itself.

pub mod look;

use crate::auth::{self, Answer, Ask, Kind};
use egui::Color32;
use smithay_client_toolkit::reexports::calloop::channel;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::{self, UnboundedSender};

// ---------------------------------------------------------------- staying locked

/// Locked now (the compositor said so).
static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The machine is going to sleep, or sleeps.
static ASLEEP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Locked and awake: a finger may open it.
pub fn waits() -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    LOCKED.load(SeqCst) && !ASLEEP.load(SeqCst)
}

/// Going to sleep, or asleep.
pub fn asleep() -> bool {
    ASLEEP.load(std::sync::atomic::Ordering::SeqCst)
}

/// Kept while locked: a shell started again (after a crash) locks at once.
fn mark() -> std::path::PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    run.join("pad-shell-locked")
}

pub fn set_locked(on: bool) {
    LOCKED.store(on, std::sync::atomic::Ordering::SeqCst);
    crate::prints::changed();
    crate::record::locked(on);
    if on {
        let _ = std::fs::write(mark(), b"");
    } else {
        let _ = std::fs::remove_file(mark());
    }
}

/// The shell went down locked: lock again first thing.
pub fn was_locked() -> bool {
    mark().exists()
}

/// Something of ours broke while locked: the whole shell goes, so that it
/// starts again and locks again (Hyprland lets the new lock take over).
pub fn guard() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        if LOCKED.load(std::sync::atomic::Ordering::SeqCst) {
            log::error!("lock: broke while locked, starting again");
            std::process::abort();
        }
    }));
}

/// The lock's window is gone: the same.
pub fn lost() {
    if LOCKED.load(std::sync::atomic::Ordering::SeqCst) {
        log::error!("lock: its window is gone while locked, starting again");
        std::process::abort();
    }
}

/// Hyprland: a lock that died may be taken over by the next one (else the
/// screen stays red, locked for good).
pub async fn allow_restore(h: &mut crate::hypr::Hypr) {
    if let Err(e) = h.eval("hl.config({ misc = { allow_session_lock_restore = true } })").await {
        log::warn!("lock: allow_session_lock_restore: {e:#}");
    }
}

// ---------------------------------------------------------------- sleep

/// Going to sleep and back, counted: a wake overtaken by the next sleep
/// leaves the touchscreen off.
static NAPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The touchscreen off for the sleep. Waking, Hyprland takes the screen down
/// and up again, and a finger moving on it meanwhile brings Hyprland down
/// (0.57.2, `onTouchMove`: the lock's monitor is not there). Turned off by
/// the user's own config: not ours to turn on, so it is told apart.
const TOUCH_OFF: &str = "if hl.get_config('input.touchdevice.enabled') ~= false then \
     pad_shell_touch_off = true; hl.config({ input = { touchdevice = { enabled = false } } }) end";
const TOUCH_ON: &str = "if pad_shell_touch_off then \
     pad_shell_touch_off = nil; hl.config({ input = { touchdevice = { enabled = true } } }) end";

pub async fn touch_off(h: &mut crate::hypr::Hypr) {
    NAPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Err(e) = h.eval(TOUCH_OFF).await {
        log::warn!("touchscreen off: {e:#}");
    }
}

/// On again (also at the start: a shell gone down asleep left it off).
pub async fn touch_on(h: &mut crate::hypr::Hypr) {
    if let Err(e) = h.eval(TOUCH_ON).await {
        log::warn!("touchscreen on: {e:#}");
    }
}

/// Awake: on again once a screen has been lit for a second.
pub fn touch_back() {
    let nap = NAPS.load(std::sync::atomic::Ordering::SeqCst);
    tokio::spawn(async move {
        let mut h = crate::hypr::Hypr::new();
        let began = std::time::Instant::now();
        let mut lit = 0;
        // Never longer than this, whatever the screens say.
        while lit < 5 && began.elapsed() < Duration::from_secs(8) {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let on = h.json("monitors").await.is_ok_and(|m| any_lit(&m));
            lit = if on { lit + 1 } else { 0 };
        }
        if NAPS.load(std::sync::atomic::Ordering::SeqCst) == nap {
            touch_on(&mut h).await;
            log::info!("touchscreen on, {:.1?} after waking", began.elapsed());
        }
    });
}

fn any_lit(monitors: &serde_json::Value) -> bool {
    monitors.as_array().is_some_and(|a| a.iter().any(|m| m["dpmsStatus"] == true))
}

#[derive(Debug)]
pub enum Sleep {
    /// The machine is going to sleep: lock, then say so (logind waits).
    Going(tokio::sync::oneshot::Sender<()>),
    /// Back, after this long.
    Back(Duration),
    /// Asked by logind (`loginctl lock-session`).
    Asked,
}

const LOGIND: [&str; 3] = ["org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager"];

/// Sleep, as logind tells it; we hold its going till the screen is locked.
pub fn watch(out: UnboundedSender<Sleep>) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = watching(&out).await {
                log::warn!("lock: sleep watch: {e:#}");
            }
            if out.is_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
}

async fn delay(conn: &zbus::Connection) -> anyhow::Result<zbus::OwnedFd> {
    let [d, p, i] = LOGIND;
    let r = zbus::Proxy::new(conn, d, p, i)
        .await?
        .call_method("Inhibit", &("sleep", "pad-shell", "The screen locks first", "delay"))
        .await?;
    Ok(r.body().deserialize()?)
}

async fn watching(out: &UnboundedSender<Sleep>) -> anyhow::Result<()> {
    use futures_util::StreamExt;
    let [d, p, i] = LOGIND;
    let conn = zbus::Connection::system().await?;
    let proxy = zbus::Proxy::new(&conn, d, p, i).await?;
    let mut signals = proxy.receive_signal("PrepareForSleep").await?;
    // The graphical session's own "Lock" (ours runs as a user service,
    // outside of it: the user's display session is it).
    let uid = unsafe { libc::getuid() };
    let user: zbus::OwnedObjectPath = proxy.call("GetUser", &(uid,)).await?;
    let display: (String, zbus::OwnedObjectPath) =
        zbus::Proxy::new(&conn, d, user.as_str(), "org.freedesktop.login1.User").await?.get_property("Display").await?;
    let session = zbus::Proxy::new(&conn, d, display.1.as_str(), "org.freedesktop.login1.Session").await?;
    let mut asked = session.receive_signal("Lock").await?;
    let out2 = out.clone();
    let asking = tokio::spawn(async move {
        while asked.next().await.is_some() {
            let _ = out2.send(Sleep::Asked);
        }
    });
    let _stop = Abort(asking);
    let mut held = Some(delay(&conn).await?);
    let mut went = None;
    while let Some(m) = signals.next().await {
        let going: bool = m.body().deserialize()?;
        ASLEEP.store(going, std::sync::atomic::Ordering::SeqCst);
        crate::prints::changed();
        if going {
            went = Some(SystemTime::now());
            let (tx, rx) = tokio::sync::oneshot::channel();
            if out.send(Sleep::Going(tx)).is_err() {
                return Ok(());
            }
            // Locked, or not in time: logind goes on either way.
            let cores = tokio::task::spawn_blocking(crate::tune::before_sleep);
            let _ = tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(rx, cores) }).await;
            held = None;
        } else {
            let slept = went.take().and_then(|t| t.elapsed().ok()).unwrap_or_default();
            if held.is_none() {
                held = delay(&conn).await.map_err(|e| log::warn!("lock: {e:#}")).ok();
            }
            let _ = out.send(Sleep::Back(slept));
        }
    }
    Ok(())
}

/// Stops the task when the watch ends.
struct Abort(tokio::task::JoinHandle<()>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// After this sleep, does the screen stay locked?
pub fn stays(slept: Duration) -> bool {
    match crate::config::Config::load().lock_after {
        n if n < 0 => false,
        0 => true,
        n => slept >= Duration::from_secs(n as u64 * 60),
    }
}

/// Locks after sleep at all?
pub fn on() -> bool {
    crate::config::Config::load().lock_after >= 0
}

// ---------------------------------------------------------------- opening

/// The code, else the password; true once one is right. Asked on the lock
/// (the password window is on it): `place` as for any window of it.
pub async fn open(auth: channel::Sender<auth::Cmd>, output: String, ui: f32) -> bool {
    let message = "Экран заблокирован".to_owned();
    let m = message.clone();
    let v = tokio::task::spawn_blocking(move || crate::code::verify(&m)).await.unwrap_or(crate::code::Verdict::Password);
    match v {
        crate::code::Verdict::Right => return true,
        crate::code::Verdict::Wrong => {
            let _ = auth.send(auth::Cmd::LockSay(Some("Неверный код".into())));
            return false;
        }
        crate::code::Verdict::Cancelled => return false,
        crate::code::Verdict::Password => {}
    }
    let (tx, mut answers) = mpsc::unbounded_channel();
    let _ = auth.send(auth::Cmd::Ask(Ask {
        id: "lock".into(),
        kind: Kind::Password,
        output,
        ui,
        message,
        who: None,
        command: None,
        user: std::env::var("USER").unwrap_or_default(),
        answer: tx,
    }));
    let mut wrong = 0u32;
    loop {
        let Some(Answer::Password(p)) = answers.recv().await else { return false };
        if tokio::task::spawn_blocking(move || crate::select::password_right(&p)).await.unwrap_or(false) {
            let _ = auth.send(auth::Cmd::Done);
            return true;
        }
        wrong += 1;
        // Guessing takes longer and longer.
        let wait = if wrong < 3 { 0 } else { 5 * (wrong as u64 - 2).min(12) };
        if wait > 0 {
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        let _ = auth.send(auth::Cmd::Wrong("Неверный пароль".into()));
    }
}

// ---------------------------------------------------------------- the picture

/// What the lock is drawn from, made before it comes.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    /// The monitor in use: it asks.
    pub output: String,
    /// The screen as it was, on that one; not when it goes dark first.
    pub shot: Option<egui::ColorImage>,
    /// Each monitor's wallpaper, and what is blurred there (it, or the
    /// screen as it was).
    pub sharp: Vec<(String, egui::ColorImage)>,
    pub soft: Vec<(String, egui::ColorImage)>,
    /// The wallpaper at rest, not only something blurred.
    pub wall: bool,
    /// The windows on each monitor, to be blurred as they go on.
    pub live: Vec<Desk>,
    /// Of the screen's width.
    pub sigma: f32,
}

/// A monitor's size (logical px) and the windows on it, the topmost last.
#[derive(Debug, Clone)]
pub struct Desk {
    pub output: String,
    pub size: (f32, f32),
    pub windows: Vec<crate::switcher::Win>,
}

/// So much of the width at the most blurred.
const MOST_BLUR: f32 = 0.03;

/// How blurred, as set. What was on the screen is never to be read.
pub fn sigma(blur: f32, wall: bool) -> f32 {
    MOST_BLUR * blur.clamp(if wall { 0.05 } else { 0.4 }, 1.0)
}

/// Make it. Takes a while: not on a thread that is waited for. `dark`: the
/// screen goes dark first, nothing of it is to be seen.
pub fn scene(output: String, dark: bool, live: Vec<Desk>) -> Scene {
    let cfg = crate::config::Config::load();
    let walls = crate::wall::backdrops();
    let wall = cfg.lock_wall && !walls.is_empty();
    let live = if wall || !cfg.lock_live { Vec::new() } else { live };
    let sigma = sigma(cfg.lock_blur, wall);
    let shot = if (dark && wall) || output.is_empty() {
        None
    } else {
        let of = |mut c: crate::capture::Capture| c.output(&output);
        crate::capture::Capture::connect().and_then(of).map_err(|e| log::warn!("lock: the screen's picture: {e:#}")).ok()
    };
    let shot = shot.map(|i| {
        let px = i.data.chunks_exact(4).map(|c| Color32::from_rgb(c[0], c[1], c[2]));
        egui::ColorImage::new([i.w as usize, i.h as usize], px.collect())
    });
    let soften = |i: &egui::ColorImage| crate::wall::soften(i, sigma * i.size[0] as f32);
    let (mut sharp, mut soft) = (Vec::new(), Vec::new());
    for (name, b) in walls {
        let img = egui::ColorImage::from_rgb([b.w, b.h], &b.rgb);
        soft.push((name.clone(), match &shot {
            Some(s) if !wall && name == output => soften(s),
            _ => soften(&img),
        }));
        if wall || !live.is_empty() {
            sharp.push((name, img));
        }
    }
    if let Some(s) = shot.as_ref().filter(|_| soft.iter().all(|s| s.0 != output)) {
        soft.push((output.clone(), soften(s)));
    }
    Scene { output, shot: shot.filter(|_| !dark), sharp, soft, wall, live, sigma }
}

/// A wallpaper as it is and blurred, for a monitor that came later. Takes a
/// while too.
pub fn pictures(b: &crate::wall::Backdrop, sigma: f32) -> (egui::ColorImage, egui::ColorImage) {
    let img = egui::ColorImage::from_rgb([b.w, b.h], &b.rgb);
    let soft = crate::wall::soften(&img, sigma * b.w as f32);
    (img, soft)
}

pub fn blur_pass(src: &[[f32; 3]], w: usize, h: usize, r: isize, across: bool) -> Vec<[f32; 3]> {
    let mut out = vec![[0f32; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0f32; 3];
            for d in -r..=r {
                let (xx, yy) = if across {
                    ((x as isize + d).clamp(0, w as isize - 1) as usize, y)
                } else {
                    (x, (y as isize + d).clamp(0, h as isize - 1) as usize)
                };
                let p = src[yy * w + xx];
                for c in 0..3 {
                    acc[c] += p[c];
                }
            }
            out[y * w + x] = acc.map(|v| v / (2 * r + 1) as f32);
        }
    }
    out
}

fn now() -> libc::tm {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    }
}

const DAYS: [&str; 7] = ["воскресенье", "понедельник", "вторник", "среда", "четверг", "пятница", "суббота"];
const MONTHS: [&str; 12] =
    ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];

/// 1 уведомление, 2 уведомления, 5 уведомлений.
fn notes_word(n: usize) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=14) => "уведомлений",
        (1, _) => "уведомление",
        (2..=4, _) => "уведомления",
        _ => "уведомлений",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_never_to_be_read() {
        assert_eq!(sigma(0.0, false), sigma(0.4, false));
        assert!(sigma(0.0, true) < sigma(0.4, true) && sigma(1.0, false) == MOST_BLUR);
    }

    #[test]
    fn words_for_counts() {
        assert_eq!(notes_word(1), "уведомление");
        assert_eq!(notes_word(3), "уведомления");
        assert_eq!(notes_word(11), "уведомлений");
        assert_eq!(notes_word(21), "уведомление");
        assert_eq!(notes_word(25), "уведомлений");
    }
}
