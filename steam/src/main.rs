//! Steam's notifications for pad-shell. Steam gives them to nobody, but the
//! debugging port of its interface can be asked; it has no password, so a
//! rule of the kernel (pad-shell-steam.nft) lets only this program's user in.
//!
//! systemd starts it when the shell connects to /run/pad-shell-steam.sock.
//! While somebody is connected Steam's own cards are kept away, and each is
//! sent as one line (`Toast`). The only thing it can be told is `open N`: do
//! what a click on the card N does. Nothing else reaches Steam from outside:
//! this is not a way around the guard.

mod cdp;

use anyhow::{Result, bail};
use cdp::Page;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

const SCRIPT: &str = include_str!("toasts.js");
/// How the page reaches us.
const NAME: &str = "__padShellSend";
/// The page is told we live; it waits for 12 s at most.
const BEAT: Duration = Duration::from_secs(4);
const AGAIN: Duration = Duration::from_secs(3);
const IDLE_MS: i32 = 30_000;

/// What the page says of one, cut to a sane size.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Toast {
    id: u32,
    /// Steam's own number of the kind.
    kind: u32,
    /// Shown inside a game.
    game: bool,
    minor: bool,
    title: String,
    body: String,
    /// PNG, base64.
    pic: String,
    opens: bool,
}

fn toast(payload: &str) -> Option<String> {
    let mut t: Toast = serde_json::from_str(payload).ok()?;
    let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    (t.title, t.body) = (cut(&t.title, 300), cut(&t.body, 2000));
    if t.pic.len() > 100_000 || !t.pic.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) {
        t.pic.clear();
    }
    serde_json::to_string(&t).ok()
}

fn main() -> Result<()> {
    let var = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    if var("LISTEN_PID") != Some(std::process::id()) || var("LISTEN_FDS") != Some(1) {
        bail!("started by pad-shell-steam.socket, not by hand");
    }
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    while ready(&[listener.as_raw_fd()], IDLE_MS)[0] {
        let (s, _) = listener.accept()?;
        s.set_nonblocking(false)?;
        s.set_write_timeout(Some(Duration::from_secs(5)))?;
        serve(s);
    }
    Ok(())
}

/// Which of them have something to say (or are gone).
fn ready(fds: &[RawFd], ms: i32) -> Vec<bool> {
    let mut p: Vec<libc::pollfd> = fds.iter().map(|fd| libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 }).collect();
    unsafe { libc::poll(p.as_mut_ptr(), p.len() as libc::nfds_t, ms) };
    p.iter().map(|p| p.revents != 0).collect()
}

/// One listener, till it leaves. Steam may come and go meanwhile.
fn serve(mut to: UnixStream) {
    let mut said = String::new();
    let mut asked = Vec::new();
    loop {
        match attach() {
            Ok(mut page) => {
                eprintln!("listening to Steam");
                let r = listen(&mut page, &mut to, &mut asked);
                // Steam's own cards are back.
                let _ = page.eval("window.__padShell && window.__padShell.stop()");
                match r {
                    Ok(()) => return,
                    Err(e) => said = format!("{e:#}"),
                }
                eprintln!("Steam is gone: {said}");
            }
            Err(e) => {
                let e = format!("{e:#}");
                if e != said {
                    eprintln!("no Steam: {e}");
                    said = e;
                }
            }
        }
        if ready(&[to.as_raw_fd()], AGAIN.as_millis() as i32)[0] && !hear(&mut to, &mut asked, |_| ()) {
            return;
        }
    }
}

fn attach() -> Result<Page> {
    let mut p = Page::open(&cdp::page()?)?;
    p.send("Runtime.enable", json!({}))?;
    p.send("Runtime.addBinding", json!({ "name": NAME }))?;
    let id = p.eval(SCRIPT)?;
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if let Some(m) = p.read()?
            && m["id"] == id
        {
            return match m["result"]["result"]["value"].as_str() {
                Some("ok") => Ok(p),
                // Not ready yet, or another Steam than we know.
                v => bail!("its interface is not as we know it: {v:?} {}", m["result"]["exceptionDetails"]["text"]),
            };
        }
    }
    bail!("no answer");
}

/// Until the listener leaves; an error when Steam does.
fn listen(page: &mut Page, to: &mut UnixStream, asked: &mut Vec<u8>) -> Result<()> {
    let mut beat = Instant::now();
    loop {
        let left = BEAT.saturating_sub(beat.elapsed()).as_millis() as i32;
        let r = ready(&[to.as_raw_fd(), page.socket().as_raw_fd()], if page.waiting() { 0 } else { left });
        if r[0] {
            let mut open = Vec::new();
            if !hear(to, asked, |n| open.push(n)) {
                return Ok(());
            }
            for n in open {
                page.eval(&format!("window.__padShell && window.__padShell.open({n})"))?;
            }
        }
        if (r[1] || page.waiting())
            && let Some(m) = page.read()?
        {
            if let Some(t) = note(&m)
                && writeln!(to, "{t}").is_err()
            {
                return Ok(());
            }
            // The page was loaded anew: our script went with the old one.
            if m["method"] == "Runtime.executionContextsCleared" {
                bail!("its interface started anew");
            }
        }
        if beat.elapsed() >= BEAT {
            page.eval("window.__padShell && window.__padShell.beat()")?;
            beat = Instant::now();
        }
    }
}

fn note(m: &Value) -> Option<String> {
    (m["method"] == "Runtime.bindingCalled" && m["params"]["name"] == NAME).then(|| toast(m["params"]["payload"].as_str()?)).flatten()
}

/// What the listener asks. False: it left, or talks nonsense.
fn hear(from: &mut UnixStream, rest: &mut Vec<u8>, mut open: impl FnMut(u32)) -> bool {
    let mut b = [0; 256];
    match from.read(&mut b) {
        Ok(n) if n > 0 => rest.extend(&b[..n]),
        _ => return false,
    }
    while let Some(i) = rest.iter().position(|b| *b == b'\n') {
        let l: Vec<u8> = rest.drain(..=i).collect();
        let n = std::str::from_utf8(&l).ok().and_then(|l| l.trim_end().strip_prefix("open ")?.parse().ok());
        match n {
            Some(n) => open(n),
            None => return false,
        }
    }
    rest.len() < 64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_open_and_a_number() {
        let ask = |s: &str| {
            let (mut a, mut b) = UnixStream::pair().unwrap();
            a.write_all(s.as_bytes()).unwrap();
            drop(a);
            let (mut rest, mut out) = (Vec::new(), Vec::new());
            let ok = hear(&mut b, &mut rest, |n| out.push(n));
            (ok, out)
        };
        assert_eq!(ask("open 5\nopen 7\n"), (true, vec![5, 7]));
        assert_eq!(ask("open 5"), (true, vec![]));
        assert_eq!(ask("open 1);alert(1\n"), (false, vec![]));
        assert_eq!(ask("eval x\n"), (false, vec![]));
        assert_eq!(ask(""), (false, vec![]));
        assert!(!ask(&"x".repeat(100)).0);
    }

    #[test]
    fn a_toast_is_one_sane_line() {
        let p = |title: &str, pic: &str| json!({ "id": 1, "kind": 5, "game": false, "minor": false, "title": title, "body": "a\nb", "pic": pic, "opens": true }).to_string();
        let t = toast(&p("Победа", "QUJD")).unwrap();
        assert!(!t.contains('\n') && t.contains("Победа") && t.contains("QUJD"));
        assert!(toast(&p(&"x".repeat(5000), "<svg>")).unwrap().len() < 500);
        assert_eq!(toast("{}"), None);
        let m = json!({ "method": "Runtime.bindingCalled", "params": { "name": NAME, "payload": p("t", "") } });
        assert!(note(&m).is_some());
        assert!(note(&json!({ "method": "Runtime.bindingCalled", "params": { "name": "other", "payload": p("t", "") } })).is_none());
    }
}
