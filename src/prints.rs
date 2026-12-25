//! The fingerprint reader, through fprintd: opens the lock (sudo and the
//! rest ask it in `code/`), and a new finger is taught to it here. The
//! fingers themselves stay in the reader; we only hear "yes" or "no".

use crate::auth::{self, Answer, Ask, Kind};
use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use zbus::{Connection, OwnedObjectPath, Proxy};

const FPRINTD: &str = "net.reactivated.Fprint";
const DEVICE: &str = "net.reactivated.Fprint.Device";
/// Strange fingers on one lock; then the code or the password.
const TRIES: u32 = 5;

/// fprintd's name, ours.
pub const FINGERS: [(&str, &str, &str); 10] = [
    ("right-thumb", "Right thumb", "Правый большой"),
    ("right-index-finger", "Right index", "Правый указательный"),
    ("right-middle-finger", "Right middle", "Правый средний"),
    ("right-ring-finger", "Right ring", "Правый безымянный"),
    ("right-little-finger", "Right little", "Правый мизинец"),
    ("left-thumb", "Left thumb", "Левый большой"),
    ("left-index-finger", "Left index", "Левый указательный"),
    ("left-middle-finger", "Left middle", "Левый средний"),
    ("left-ring-finger", "Left ring", "Левый безымянный"),
    ("left-little-finger", "Left little", "Левый мизинец"),
];

async fn device(conn: &Connection) -> Result<Proxy<'static>> {
    let m = Proxy::new(conn, FPRINTD, "/net/reactivated/Fprint/Manager", "net.reactivated.Fprint.Manager").await?;
    let path: OwnedObjectPath = m.call("GetDefaultDevice", &()).await?;
    Ok(Proxy::new(conn, FPRINTD, path, DEVICE).await?)
}

async fn enrolled(d: &Proxy<'_>) -> Result<Vec<String>> {
    match d.call::<_, _, Vec<String>>("ListEnrolledFingers", &("",)).await {
        Ok(v) => Ok(v),
        Err(e) if named(&e, "NoEnrolledPrints") => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// Is it fprintd's error of this name?
fn named(e: &zbus::Error, name: &str) -> bool {
    matches!(e, zbus::Error::MethodError(n, ..) if n.as_str().rsplit('.').next() == Some(name))
}

/// For the settings: the user's fingers in it; none: no reader.
pub async fn list() -> Option<Vec<String>> {
    let ask = async {
        let conn = Connection::system().await?;
        enrolled(&device(&conn).await?).await
    };
    tokio::time::timeout(Duration::from_secs(3), ask).await.ok()?.map_err(|e| log::debug!("fingerprints: {e:#}")).ok()
}

// ---------------------------------------------------------------- the lock

static CHANGED: Notify = Notify::const_new();

/// Locked, opened, going to sleep or back.
pub fn changed() {
    CHANGED.notify_one();
}

/// Waits for a finger while the screen is locked; says so in `right`.
pub fn watch(window: Sender<auth::Cmd>, right: mpsc::UnboundedSender<()>) {
    tokio::spawn(async move {
        loop {
            while !crate::lock::waits() {
                CHANGED.notified().await;
            }
            let look = async {
                match opens(&window).await {
                    Ok(true) => {
                        let _ = right.send(());
                    }
                    Ok(false) => {}
                    Err(e) => log::info!("lock: fingerprints: {e:#}"),
                }
                // Till the lock is another one.
                std::future::pending::<()>().await
            };
            let over = async {
                while crate::lock::waits() {
                    CHANGED.notified().await;
                }
            };
            // Let go of with the connection: fprintd sees it end.
            tokio::select! {
                _ = look => {}
                _ = over => {}
            }
            let _ = window.send(auth::Cmd::Print(false));
        }
    });
}

/// The same where a shell is chosen: ends with the right finger, or never.
pub async fn finger(window: &Sender<auth::Cmd>) {
    match opens(window).await {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => log::info!("select: fingerprints: {e:#}"),
    }
    let _ = window.send(auth::Cmd::Print(false));
    std::future::pending::<()>().await
}

/// True: a finger of the user's. False: too many strange ones.
async fn opens(window: &Sender<auth::Cmd>) -> Result<bool> {
    let conn = Connection::system().await?;
    let mut d = None;
    // Just after waking the reader may not be back yet.
    for wait in [0, 300, 700, 1500, 3000] {
        tokio::time::sleep(Duration::from_millis(wait)).await;
        match device(&conn).await {
            Ok(x) => {
                d = Some(x);
                break;
            }
            Err(e) => log::debug!("fingerprints: {e:#}"),
        }
    }
    let d = d.context("no reader")?;
    if enrolled(&d).await?.is_empty() {
        return Ok(false);
    }
    let mut said = d.receive_signal("VerifyStatus").await?;
    let mut taken = 0;
    while let Err(e) = d.call::<_, _, ()>("Claim", &("",)).await {
        // A window for sudo may have it still.
        taken += 1;
        if taken > 20 || !named(&e, "AlreadyInUse") {
            return Err(e.into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let mut left = TRIES;
    let mut broken = 0;
    loop {
        d.call::<_, _, ()>("VerifyStart", &("any",)).await?;
        let _ = window.send(auth::Cmd::Print(true));
        let how = loop {
            let m = said.next().await.context("fprintd is gone")?;
            let (how, done): (String, bool) = m.body().deserialize()?;
            if done {
                break how;
            }
        };
        let _ = d.call::<_, _, ()>("VerifyStop", &()).await;
        match how.as_str() {
            "verify-match" => {
                let _ = d.call::<_, _, ()>("Release", &()).await;
                return Ok(true);
            }
            "verify-no-match" => {
                left -= 1;
                log::info!("lock: a strange finger, tries left: {left}");
                let words = if left == 0 { "Палец не подошёл. Теперь только код или пароль" } else { "Палец не подошёл" };
                let _ = window.send(auth::Cmd::Say(words.into()));
                if left == 0 {
                    let _ = window.send(auth::Cmd::Print(false));
                    let _ = d.call::<_, _, ()>("Release", &()).await;
                    return Ok(false);
                }
                // Till it is lifted.
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
            other => {
                broken += 1;
                if broken > 5 {
                    bail!("{other}");
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
}

// ---------------------------------------------------------------- the settings' wishes

/// "print-add-<n>", "print-drop-<n>": what the settings ask the shell for.
pub fn wish(word: &str) -> Option<(bool, usize)> {
    let (add, n) = match word.strip_prefix("print-add-") {
        Some(n) => (true, n),
        None => (false, word.strip_prefix("print-drop-")?),
    };
    n.parse().ok().filter(|n| *n < FINGERS.len()).map(|n| (add, n))
}

pub async fn manage(window: Sender<auth::Cmd>, add: bool, n: usize) {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_one) = ONE.try_lock() else { return };
    let name = FINGERS[n].2;
    let done = if add { enroll(&window, n).await } else { forget(n).await.map(|_| true) };
    let mut h = crate::hypr::Hypr::new();
    match done {
        Ok(true) if add => h.note(&format!("{name} палец записан")).await,
        Ok(true) => h.note(&format!("{name} палец удалён")).await,
        Ok(false) => {}
        Err(e) => {
            log::warn!("fingerprints: {e:#}");
            let why = match e.downcast_ref::<zbus::Error>() {
                Some(e) if named(e, "PermissionDenied") => return,
                Some(e) if named(e, "AlreadyInUse") => "сканер сейчас занят".into(),
                _ => format!("{e:#}"),
            };
            h.note(&format!("Отпечаток: {why}")).await;
        }
    }
}

async fn forget(n: usize) -> Result<()> {
    let conn = Connection::system().await?;
    let d = device(&conn).await?;
    d.call::<_, _, ()>("Claim", &("",)).await?;
    let done = d.call::<_, _, ()>("DeleteEnrolledFinger", &(FINGERS[n].0,)).await;
    let _ = d.call::<_, _, ()>("Release", &()).await;
    Ok(done?)
}

/// False: called off.
async fn enroll(window: &Sender<auth::Cmd>, n: usize) -> Result<bool> {
    let conn = Connection::system().await?;
    let d = device(&conn).await?;
    let of: i32 = d.get_property("num-enroll-stages").await.unwrap_or(-1);
    let of = of.clamp(1, 99) as usize;
    d.call::<_, _, ()>("Claim", &("",)).await?;
    let mut said = d.receive_signal("EnrollStatus").await?;
    // The password (or the code) is asked here, by polkit.
    d.call::<_, _, ()>("EnrollStart", &(FINGERS[n].0,)).await?;
    let _turn = crate::polkit::TURN.lock().await;
    let place = crate::actions::finger_setup(&mut crate::hypr::Hypr::new()).await?;
    let (tx, mut answers) = mpsc::unbounded_channel();
    window
        .send(auth::Cmd::Ask(Ask {
            id: "print".into(),
            kind: Kind::Print,
            output: place.output,
            ui: place.ui,
            message: format!(
                "{} палец: прикладывайте его к сканеру и убирайте, каждый раз немного иначе. Если сканер в кнопке питания, не нажимайте её.",
                FINGERS[n].2
            ),
            who: None,
            command: None,
            user: String::new(),
            answer: tx,
        }))
        .ok()
        .context("no window")?;
    let _ = window.send(auth::Cmd::Stage(0, of));
    let mut at = 0;
    let done = loop {
        let m = tokio::select! {
            a = answers.recv() => match a {
                Some(Answer::Shown) => continue,
                _ => break Ok(false),
            },
            m = said.next() => m,
            _ = tokio::time::sleep(Duration::from_secs(60)) => break Err(anyhow::anyhow!("палец не приложили")),
        };
        let Some(m) = m else { break Err(anyhow::anyhow!("fprintd is gone")) };
        let (how, over): (String, bool) = m.body().deserialize()?;
        match how.as_str() {
            "enroll-stage-passed" => {
                at = (at + 1).min(of);
                let _ = window.send(auth::Cmd::Stage(at, of));
            }
            "enroll-completed" => {
                let _ = window.send(auth::Cmd::Stage(of, of));
                tokio::time::sleep(Duration::from_millis(700)).await;
                break Ok(true);
            }
            _ if over => break Err(anyhow::anyhow!("{}", why(&how))),
            _ => {
                let _ = window.send(auth::Cmd::Say(why(&how).into()));
            }
        }
    };
    let _ = d.call::<_, _, ()>("EnrollStop", &()).await;
    let _ = d.call::<_, _, ()>("Release", &()).await;
    let _ = window.send(auth::Cmd::Drop("print".into()));
    done
}

fn why(how: &str) -> &'static str {
    match how {
        "enroll-finger-not-centered" => "Положите палец ближе к середине",
        "enroll-swipe-too-short" => "Слишком коротко, подержите чуть дольше",
        "enroll-remove-and-retry" | "enroll-retry-scan" => "Не разобрать: уберите палец и приложите ещё раз",
        "enroll-data-full" => "в сканере нет места для ещё одного пальца",
        "enroll-duplicate" => "этот палец уже записан",
        "enroll-disconnected" => "сканер отключился",
        _ => "запись не удалась",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wishes() {
        assert_eq!(wish("print-add-1"), Some((true, 1)));
        assert_eq!(wish("print-drop-9"), Some((false, 9)));
        assert_eq!(wish("print-add-10"), None);
        assert_eq!(wish("print-9"), None);
    }
}
