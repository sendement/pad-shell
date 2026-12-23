//! sudo's password for the update (src/updating.rs), asked in the shell's
//! own window. sudo runs us as its askpass program; we ask the running
//! shell over a socket, and hand on what it says. The shell answers only a
//! program that a real sudo of the update's service has started, shows the
//! command that sudo is to run, and passes on no password it has not found
//! to be right.
//!
//! The update asks before it runs sudo at all (`update-ask`): sudo refused a
//! password counts that as a wrong one, and pam_faillock locks the account
//! after a few. What was typed waits in the shell for the sudo that follows.

use crate::auth::{Answer, Ask, Cmd, Kind};
use anyhow::{Context, Result};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

/// Set for the update's programs: called with a prompt, we are the askpass.
pub const ENV: &str = "PAD_SHELL_ASKPASS";
const TRIES: u32 = 3;

fn socket() -> PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    run.join("pad-shell-ask.sock")
}

/// Are we called by sudo, for a password?
pub fn called() -> bool {
    std::env::var_os(ENV).is_some() && std::env::args().count() == 2 && comm(std::os::unix::process::parent_id()).as_deref() == Some("sudo")
}

/// sudo's side: the password on stdout, or a failure.
pub async fn client() -> Result<()> {
    use std::io::Write;
    let mut s = UnixStream::connect(socket()).await.context("the shell is not running")?;
    let mut p = Zeroizing::new(Vec::with_capacity(1024));
    s.read_to_end(&mut p).await?;
    anyhow::ensure!(!p.is_empty(), "no password given");
    p.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&p)?;
    Ok(out.flush()?)
}

/// The update's, before its first sudo: is there a password to come?
pub async fn first() -> Result<()> {
    let mut s = UnixStream::connect(socket()).await.context("the shell is not running")?;
    let mut said = Vec::new();
    s.read_to_end(&mut said).await?;
    anyhow::ensure!(said == READY, "no password given");
    Ok(())
}

const READY: &[u8] = b"ready";
/// Typed and right, for the sudo about to ask.
static KEPT: std::sync::Mutex<Option<(Instant, Zeroizing<String>)>> = std::sync::Mutex::new(None);
const KEEP: Duration = Duration::from_secs(20);

fn kept() -> Option<Zeroizing<String>> {
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|k| k.0.elapsed() < KEEP).map(|k| k.1)
}

/// The shell's side.
pub fn listen(window: Sender<Cmd>) {
    let path = socket();
    let _ = std::fs::remove_file(&path);
    let l = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => return log::warn!("{}: {e}", path.display()),
    };
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let window = window.clone();
            tokio::spawn(async move {
                if let Err(e) = answer(s, window).await {
                    log::warn!("askpass: {e:#}");
                }
            });
        }
    });
}

fn comm(pid: u32) -> Option<String> {
    Some(std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim().to_owned())
}

/// The parent, out of /proc/…/stat (the name in it may have anything).
fn parent(stat: &str) -> Option<u32> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// Is it the update's service? (…/app.slice/pad-shell-update.service)
fn ours(cgroup: &str) -> bool {
    cgroup.lines().any(|l| l.ends_with(&format!("/{}.service", crate::updating::UNIT)))
}

/// What sudo is to run: its arguments without its own flags.
fn command(cmdline: &[u8]) -> Option<String> {
    let all: Vec<String> = cmdline.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    let at = all.iter().skip(1).position(|a| !a.starts_with('-'))? + 1;
    Some(crate::polkit::plain(&all[at..].join(" "), 300))
}

/// The sudo behind this program of the update's; none: it asks before one.
fn sudo_of(pid: u32) -> Result<Option<u32>> {
    let read = |what: &str| std::fs::read_to_string(format!("/proc/{pid}/{what}"));
    anyhow::ensure!(ours(&read("cgroup")?), "asked from outside the update");
    let sudo = parent(&read("stat")?).context("no parent")?;
    if std::fs::read(format!("/proc/{pid}/cmdline"))?.split(|b| *b == 0).nth(1) == Some(b"update-ask") {
        return Ok(None);
    }
    let root = std::fs::metadata(format!("/proc/{sudo}"))?.uid() == 0;
    anyhow::ensure!(root && comm(sudo).as_deref() == Some("sudo"), "asked by something else than sudo");
    Ok(Some(sudo))
}

async fn answer(s: UnixStream, window: Sender<Cmd>) -> Result<()> {
    let pid = s.peer_cred()?.pid().context("who asks?")? as u32;
    let sudo = sudo_of(pid)?;
    let (mut from, mut to) = s.into_split();
    if sudo.is_some()
        && let Some(p) = kept()
    {
        return Ok(to.write_all(p.as_bytes()).await?);
    }
    let command = match sudo {
        Some(sudo) => std::fs::read(format!("/proc/{sudo}/cmdline")).ok().and_then(|c| command(&c)),
        None => Some("pacman -Syu".into()),
    };
    const WHO: &str = "Обновление";
    const WHY: &str = "Для обновления системы нужны права администратора";
    // With a gamepad code it is asked first, and the finger with it, when
    // the sudo to come gets to it (PAM); here again only for the password.
    if sudo.is_none() {
        let c = command.clone();
        if tokio::task::spawn_blocking(move || crate::code::expect(Some(WHO), c.as_deref(), WHY)).await.unwrap_or(false) {
            return Ok(to.write_all(READY).await?);
        }
    }
    let id = format!("askpass-{pid}");
    let _turn = crate::polkit::TURN.lock().await;
    let place = crate::actions::finger_setup(&mut crate::hypr::Hypr::new()).await?;
    let (tx, mut answers) = mpsc::unbounded_channel();
    window
        .send(Cmd::Ask(Ask {
            id: id.clone(),
            kind: Kind::Password,
            output: place.output,
            ui: place.ui,
            message: WHY.into(),
            who: Some(WHO.into()),
            command,
            user: std::env::var("USER").unwrap_or_default(),
            answer: tx,
        }))
        .ok()
        .context("no window")?;
    let mut nothing = [0u8; 1];
    let mut left = TRIES;
    let right = loop {
        let p = tokio::select! {
            a = answers.recv() => match a {
                Some(Answer::Password(p)) => p,
                _ => break None,
            },
            // sudo gave up.
            _ = from.read(&mut nothing) => {
                let _ = window.send(Cmd::Drop(id));
                return Ok(());
            }
        };
        let (ok, p) = tokio::task::spawn_blocking(move || (crate::select::password_right(&p), p)).await?;
        if ok {
            break Some(p);
        }
        left -= 1;
        if left == 0 {
            break None;
        }
        let _ = window.send(Cmd::Wrong(format!("Неверный пароль. Осталось попыток: {left}")));
    };
    let _ = window.send(Cmd::Done);
    match right {
        Some(p) if sudo.is_some() => to.write_all(p.as_bytes()).await?,
        Some(p) => {
            *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), p));
            // Not longer than it is wanted.
            tokio::spawn(async {
                tokio::time::sleep(KEEP).await;
                drop(kept());
            });
            to.write_all(READY).await?;
        }
        None => {}
    }
    drop(to);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_asks_and_for_what() {
        assert_eq!(parent("12 (a) b (c) S 34 12 12 0"), Some(34));
        assert!(ours("0::/user.slice/user-1000.slice/user@1000.service/app.slice/pad-shell-update.service\n"));
        assert!(!ours("0::/user.slice/user-1000.slice/user@1000.service/app.slice/pad-shell.service\n"));
        assert_eq!(command(b"sudo\0-A\0pacman\0-Syu\0").as_deref(), Some("pacman -Syu"));
        assert_eq!(command(b"sudo\0-A\0-v\0"), None);
    }
}
