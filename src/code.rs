//! The gamepad code's screen (`code/` is the root service that checks it):
//! we show the window and lend it the pad. How many buttons there were is
//! all we are told.

use crate::auth::{Answer, Ask, Cmd, Kind};
use crate::hypr::Hypr;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

pub const SOCKET: &str = "/run/pad-shell-code.sock";
/// What settings run through pkexec.
pub const PROGRAM: &str = "/usr/local/lib/pad-shell/pad-shell-code";

/// `lend`: let go of the pad, or take it back. `service`: whose service
/// we believe (root's).
pub async fn serve(window: Sender<Cmd>, lend: impl Fn(bool), socket: PathBuf, service: u32) {
    loop {
        if socket.exists()
            && let Err(e) = screen(&window, &lend, &socket, service).await
        {
            log::debug!("gamepad code: {e:#}");
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// One question shown.
struct Shown {
    id: String,
    answers: mpsc::UnboundedReceiver<Answer>,
}

async fn screen(window: &Sender<Cmd>, lend: &impl Fn(bool), socket: &Path, service: u32) -> Result<()> {
    let s = UnixStream::connect(socket).await?;
    if s.peer_cred()?.uid() != service {
        bail!("not the service");
    }
    let (r, mut w) = s.into_split();
    w.write_all(b"{\"op\":\"screen\"}\n").await?;
    let mut lines = BufReader::new(r).lines();
    let mut shown: Option<Shown> = None;
    let mut count = 0u64;
    let done = loop {
        tokio::select! {
            l = lines.next_line() => {
                let l = match l {
                    Ok(Some(l)) => l,
                    Ok(None) => break Ok(()),
                    Err(e) => break Err(e.into()),
                };
                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                if v["show"].is_object() {
                    count += 1;
                    let id = format!("code-{count}");
                    match ask(window, &v["show"], id.clone()).await {
                        Ok(answers) => shown = Some(Shown { id, answers }),
                        Err(e) => {
                            log::warn!("gamepad code: {e:#}");
                            w.write_all(b"{\"no\":true}\n").await?;
                        }
                    }
                } else if v["gone"] == true {
                    lend(false);
                    if let Some(s) = shown.take() {
                        let _ = window.send(Cmd::Drop(s.id));
                    }
                } else if shown.is_some()
                    && let Some(c) = told(&v)
                {
                    let _ = window.send(c);
                }
            }
            a = async { shown.as_mut().expect("checked").answers.recv().await }, if shown.is_some() => {
                let v = match a {
                    Some(Answer::Shown) => {
                        lend(true);
                        json!({ "ready": true })
                    }
                    Some(Answer::Password(_) | Answer::Yes) => continue,
                    Some(Answer::No) | None => {
                        shown = None;
                        json!({ "no": true })
                    }
                };
                if let Err(e) = w.write_all(format!("{v}\n").as_bytes()).await {
                    break Err(e.into());
                }
            }
        }
    };
    // The service is gone: the pad is ours again whatever it was at.
    lend(false);
    if let Some(s) = shown.take() {
        let _ = window.send(Cmd::Drop(s.id));
    }
    done
}

/// What the service says, for the window.
fn told(v: &Value) -> Option<Cmd> {
    if let Some(n) = v["n"].as_u64() {
        return Some(Cmd::Count(n as usize));
    }
    if v["take"] == true {
        return Some(Cmd::More { label: String::new(), shown: false });
    }
    if v["again"] == true {
        return Some(Cmd::More { label: "Ещё раз тот же код".into(), shown: false });
    }
    if v["check"] == true {
        return Some(Cmd::Checking);
    }
    let left = v["left"].as_u64();
    // The fingerprint reader, listened to beside the pad.
    match (v["finger"].as_str(), left) {
        (Some("ready"), _) => return Some(Cmd::Print(true)),
        (Some("off"), _) => return Some(Cmd::Print(false)),
        (Some("wrong"), Some(n)) => return Some(Cmd::Say(format!("Палец не подошёл. Осталось попыток: {n}"))),
        _ => {}
    }
    Some(Cmd::Wrong(match (v["wrong"].as_str()?, left) {
        ("code", Some(0)) => "Неверный код. Теперь только обычный пароль".into(),
        ("code", Some(n)) => format!("Неверный код. Осталось попыток: {n}"),
        ("short", _) => "Слишком коротко: нужно хотя бы 6 нажатий".into(),
        ("simple", _) => "Слишком просто: нужны хотя бы 3 разные кнопки".into(),
        ("differ", _) => "Коды не совпали, начните сначала".into(),
        _ => "Не подошло".into(),
    }))
}

async fn ask(window: &Sender<Cmd>, v: &Value, id: String) -> Result<mpsc::UnboundedReceiver<Answer>> {
    let s = crate::actions::finger_setup(&mut Hypr::new()).await?;
    let new = v["new"] == true;
    let text = |k: &str, n| v[k].as_str().map(|t| crate::polkit::plain(t, n));
    let (tx, rx) = mpsc::unbounded_channel();
    window
        .send(Cmd::Ask(Ask {
            id,
            kind: Kind::Code { new },
            output: s.output,
            ui: s.ui,
            message: if new {
                "Придумайте код от 6 до 16 нажатий: крестовина, A, B, X, Y, LB, RB, LT и RT. Им можно будет отвечать sudo вместо пароля.".into()
            } else {
                text("message", 300).unwrap_or_else(|| "Команда sudo ждёт подтверждения".into())
            },
            who: text("who", 40),
            command: text("command", 400),
            user: String::new(),
            answer: tx,
        }))
        .ok()
        .context("no window")?;
    Ok(rx)
}

/// One question to the service, one answer.
fn ask_service(q: &Value) -> Option<Value> {
    use std::io::{BufRead, Write};
    let mut s = std::os::unix::net::UnixStream::connect(SOCKET).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.write_all(format!("{q}\n").as_bytes()).ok()?;
    let mut l = String::new();
    std::io::BufReader::new(s).read_line(&mut l).ok()?;
    serde_json::from_str(&l).ok()
}

/// For the settings: is the service there, is a code set, tries left.
pub fn status() -> Option<(bool, u64)> {
    let v = ask_service(&json!({ "op": "status" }))?;
    Some((v["set"].as_bool()?, v["left"].as_u64()?))
}

/// How asking the caller's own code went.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Right,
    Wrong,
    /// Put aside (B): nothing wanted now.
    Cancelled,
    /// The password instead: Xbox pressed, or no code to ask.
    Password,
}

/// The caller's own code, asked on its screen (the shell chooser).
pub fn verify(message: &str) -> Verdict {
    use std::io::{BufRead, Write};
    if !matches!(status(), Some((true, left)) if left > 0) {
        return Verdict::Password;
    }
    let ask = || -> Result<Value> {
        let mut s = std::os::unix::net::UnixStream::connect(SOCKET)?;
        // As long as the window may stay up.
        s.set_read_timeout(Some(Duration::from_secs(600)))?;
        s.write_all(format!("{}\n", json!({ "op": "verify", "message": message })).as_bytes())?;
        let mut l = String::new();
        std::io::BufReader::new(s).read_line(&mut l)?;
        Ok(serde_json::from_str(&l)?)
    };
    match ask() {
        Ok(v) if v["ok"] == true => Verdict::Right,
        Ok(v) => {
            let e = v["error"].as_str().unwrap_or_default();
            log::info!("gamepad code: {e}");
            if e.contains("password instead") || e.contains("too many") || e.contains("no code") || e.contains("no screen") {
                Verdict::Password
            } else if e.contains("wrong code") {
                Verdict::Wrong
            } else {
                Verdict::Cancelled
            }
        }
        Err(e) => {
            log::warn!("gamepad code: {e:#}");
            Verdict::Password
        }
    }
}

/// The polkit agent: a code may answer what comes next. False: it can't
/// (no code, no tries left, the service or the window not there).
pub fn expect(who: Option<&str>, command: Option<&str>, message: &str) -> bool {
    if !matches!(status(), Some((true, left)) if left > 0) {
        return false;
    }
    let v = ask_service(&json!({ "op": "expect", "who": who, "command": command, "message": message }));
    v.is_some_and(|v| v["ok"] == true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_is_understood() {
        assert!(matches!(told(&json!({ "n": 3 })), Some(Cmd::Count(3))));
        assert!(matches!(told(&json!({ "check": true })), Some(Cmd::Checking)));
        assert!(matches!(told(&json!({ "wrong": "code", "left": 2 })), Some(Cmd::Wrong(t)) if t.ends_with(": 2")));
        assert!(matches!(told(&json!({ "finger": "ready" })), Some(Cmd::Print(true))));
        assert!(matches!(told(&json!({ "finger": "wrong", "left": 1 })), Some(Cmd::Say(_))));
        assert!(told(&json!({ "hello": 1 })).is_none());
    }
}
