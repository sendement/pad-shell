//! The lock screen: after sleep (as set) or when asked for. The password
//! window (`auth.rs`) holds the Wayland session lock and draws on it what
//! is here: the clock, the bar, what came meanwhile; the shell's keyboard
//! is drawn into it for the password (nothing else shows over a lock).
//! Opened with the gamepad code, the password as the way round.
//!
//! The screen locks before the machine sleeps (logind waits for it), so
//! nothing of what was on it shows on waking; after a sleep shorter than
//! the setting it opens again by itself.

use crate::auth::{self, Answer, Ask, Kind};
use egui::{Align2, Color32, FontId, Pos2, Rect, pos2, vec2};
use smithay_client_toolkit::reexports::calloop::channel;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::{self, UnboundedSender};

const FG: Color32 = Color32::from_rgb(236, 238, 244);
const DIM: Color32 = Color32::from_rgb(176, 182, 196);

// ---------------------------------------------------------------- staying locked

/// Locked now (the compositor said so).
static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Kept while locked: a shell started again (after a crash) locks at once.
fn mark() -> std::path::PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    run.join("pad-shell-locked")
}

pub fn set_locked(on: bool) {
    LOCKED.store(on, std::sync::atomic::Ordering::SeqCst);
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
        if going {
            went = Some(SystemTime::now());
            let (tx, rx) = tokio::sync::oneshot::channel();
            if out.send(Sleep::Going(tx)).is_err() {
                return Ok(());
            }
            // Locked, or not in time: logind goes on either way.
            let _ = tokio::time::timeout(Duration::from_secs(3), rx).await;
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

/// The screen as it was, blurred and darkened, small (it is stretched).
pub fn backdrop(img: &crate::capture::Rgba) -> egui::ColorImage {
    const K: usize = 12;
    let (w, h) = (img.w as usize, img.h as usize);
    let (sw, sh) = ((w / K).max(1), (h / K).max(1));
    // Averages of K×K blocks.
    let mut small = vec![[0f32; 3]; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let mut acc = [0f32; 3];
            let mut n = 0.0f32;
            for yy in (y * K..((y + 1) * K).min(h)).step_by(2) {
                for xx in (x * K..((x + 1) * K).min(w)).step_by(2) {
                    let i = (yy * w + xx) * 4;
                    for c in 0..3 {
                        acc[c] += img.data[i + c] as f32;
                    }
                    n += 1.0;
                }
            }
            small[y * sw + x] = acc.map(|v| v / n.max(1.0));
        }
    }
    // Box blur, twice each way.
    for _ in 0..2 {
        small = blur_pass(&small, sw, sh, 3, true);
        small = blur_pass(&small, sw, sh, 3, false);
    }
    let pixels = small.iter().map(|p| {
        let [r, g, b] = p.map(|v| (v * 0.45) as u8);
        Color32::from_rgb(r, g, b)
    });
    egui::ColorImage::new([sw, sh], pixels.collect())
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

/// The lock's own picture, under the password window if that is up.
/// `ui`: the shell's zoom (points of `ui` are that many logical px).
pub fn draw(ui: &mut egui::Ui, bg: Option<&egui::TextureHandle>, zoom: f32, asking: bool, say: Option<&str>) {
    let p = ui.painter().clone();
    let screen = ui.ctx().content_rect();
    match bg {
        Some(t) => {
            p.image(t.id(), screen, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            p.rect_filled(screen, 0.0, Color32::from_rgb(14, 16, 22));
        }
    }
    let below = crate::bar::paint_over(ui, zoom, 1.0, None);
    if asking {
        return;
    }
    let tm = now();
    let top = screen.top() + screen.height() * 0.2;
    p.text(pos2(screen.center().x, top), Align2::CENTER_TOP, format!("{:02}:{:02}", tm.tm_hour, tm.tm_min), FontId::proportional(110.0), FG);
    let date = format!(
        "{}, {} {}",
        DAYS[tm.tm_wday.clamp(0, 6) as usize],
        tm.tm_mday,
        MONTHS[tm.tm_mon.clamp(0, 11) as usize]
    );
    p.text(pos2(screen.center().x, top + 140.0), Align2::CENTER_TOP, date, FontId::proportional(24.0), DIM);

    // What came meanwhile: how many, from whom; never what.
    let apps = crate::notes::unread_by_app();
    let n: usize = apps.iter().map(|a| a.1).sum();
    if n > 0 {
        let mut who: Vec<String> = apps.iter().take(3).map(|(a, c)| if *c > 1 { format!("{a} ({c})") } else { a.clone() }).collect();
        if apps.len() > 3 {
            who.push("…".into());
        }
        let words = format!("{n} {}: {}", notes_word(n), who.join(", "));
        let g = p.layout_no_wrap(words, FontId::proportional(17.0), FG);
        let r = Rect::from_center_size(pos2(screen.center().x, top + 210.0), g.size() + vec2(36.0, 18.0));
        p.rect_filled(r, r.height() / 2.0, Color32::from_black_alpha(110));
        p.galley(r.min + vec2(18.0, 9.0), g, FG);
    }

    let (words, c) = match say {
        Some(s) => (s, Color32::from_rgb(255, 140, 130)),
        None => ("A  разблокировать", DIM),
    };
    p.text(pos2(screen.center().x, screen.bottom() - 40.0 - below), Align2::CENTER_BOTTOM, words, FontId::proportional(18.0), c);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_for_counts() {
        assert_eq!(notes_word(1), "уведомление");
        assert_eq!(notes_word(3), "уведомления");
        assert_eq!(notes_word(11), "уведомлений");
        assert_eq!(notes_word(21), "уведомление");
        assert_eq!(notes_word(25), "уведомлений");
    }
}
