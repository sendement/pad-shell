//! install.sh at work in a terminal of its own: what it says, its steps,
//! sudo's question answered.

use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// What sudo asks with, told from all else that is said.
const ASKS: &str = "\u{1f}pad-shell-sudo\u{1f}";
/// Lines of the journal kept for the screen.
const KEPT: usize = 2000;

pub struct Run {
    child: Child,
    master: std::fs::File,
    rx: Receiver<Vec<u8>>,
    word: Option<Zeroizing<String>>,
    /// Not known to be right: when sudo asked last. Asked again at once, it
    /// was wrong, and is not said a second time.
    unsure: bool,
    asked: Option<Instant>,
    pub out: Out,
    log: Option<std::fs::File>,
}

/// What was said so far.
#[derive(Default)]
pub struct Out {
    raw: Vec<u8>,
    pub lines: Vec<String>,
    /// The line being written (or written over: a progress bar).
    pub now: String,
    pub step: Option<String>,
    pub count: Option<Share>,
}

pub fn journal() -> std::path::PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    std::env::var_os("XDG_STATE_HOME").map_or_else(|| std::path::Path::new(&home).join(".local/state"), Into::into).join("pad-shell/install.log")
}

impl Out {
    /// Takes what came; how often sudo asked in it.
    pub fn feed(&mut self, bytes: &[u8]) -> (u32, Vec<String>) {
        self.raw.extend_from_slice(bytes);
        let mut asked = 0;
        let mut said = Vec::new();
        // sudo's question ends no line.
        while let Some(i) = find(&self.raw, ASKS.as_bytes()) {
            self.raw.drain(i..i + ASKS.len());
            asked += 1;
        }
        while let Some(i) = self.raw.iter().position(|b| matches!(b, b'\n' | b'\r')) {
            let end = self.raw[i];
            // "\r\n" is one end; "\r" last may be half of it.
            if end == b'\r' && i + 1 == self.raw.len() {
                break;
            }
            let two = end == b'\r' && self.raw[i + 1] == b'\n';
            let line: Vec<u8> = self.raw.drain(..i + 1 + two as usize).collect();
            let text = plain(&line[..i]);
            if end == b'\r' && !two {
                if !text.trim().is_empty() {
                    self.count = count(&text).or(self.count);
                    self.now = text;
                }
                continue;
            }
            self.now.clear();
            if let Some(s) = line[..i].strip_prefix(b"\x1e") {
                self.step = Some(plain(s));
                self.count = None;
                continue;
            }
            self.count = count(&text).or(self.count);
            if text.trim().is_empty() {
                continue;
            }
            said.push(text.clone());
            self.lines.push(text);
            if self.lines.len() > KEPT {
                self.lines.drain(..KEPT / 4);
            }
        }
        (asked, said)
    }
}

fn find(all: &[u8], what: &[u8]) -> Option<usize> {
    all.windows(what.len()).position(|w| w == what)
}

/// Without colours and the cursor's orders.
fn plain(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.next() {
                Some('[') => while it.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => while it.next().is_some_and(|c| c != '\x07' && c != '\\') {},
                Some('(' | ')') => {
                    it.next();
                }
                _ => {}
            },
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// pacman's "(12/340) installing …", and "Total (7/9) … [###---]" of what
/// it downloads.
fn count(line: &str) -> Option<Share> {
    let line = line.trim_start();
    let (at, total) = match line.split_once(" (") {
        _ if line.starts_with('(') => (&line[1..], false),
        // ("Total" in the user's language: by the bar at its end.)
        Some((w, rest)) if !w.contains(' ') && line.contains('[') => (rest, true),
        _ => return None,
    };
    let (a, b) = at.split_once(')')?.0.split_once('/')?;
    let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    if a > b || b == 0 {
        return None;
    }
    let done = if total {
        let bar = line.rsplit_once('[')?.1.split(']').next()?;
        bar.matches('#').count() as f64 / bar.chars().count().max(1) as f64
    } else {
        a as f64 / b as f64
    };
    Some(Share { n: a, of: b, done, total })
}

/// How far it is: `total` of a download, else of what is done one by one.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Share {
    pub n: u32,
    pub of: u32,
    pub done: f64,
    pub total: bool,
}

impl Run {
    /// `word`: sudo's password, where it wants one.
    pub fn start(program: &str, args: &[String], ru: bool, word: Option<Zeroizing<String>>, unsure: bool) -> Result<Run> {
        let (mut m, mut s) = (0, 0);
        let size = libc::winsize { ws_row: 40, ws_col: 100, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: two descriptors out, both checked and owned below.
        if unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), &size) } != 0 {
            return Err(std::io::Error::last_os_error()).context("openpty");
        }
        // SAFETY: just opened, nobody else's.
        let (master, slave) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
        // SAFETY: a flag on our own descriptor.
        unsafe { libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC) };
        // Not to fall asleep in the middle of an update.
        const AWAKE: [&str; 4] = ["--what=idle:sleep", "--who=pad-shell", "--why=pad-shell is being installed", "--mode=block"];
        let mut c = if may_stay_awake(&AWAKE) {
            let mut c = Command::new("systemd-inhibit");
            c.args(AWAKE).arg(program);
            c
        } else {
            Command::new(program)
        };
        c.args(args).env("SUDO_PROMPT", ASKS).env("TERM", "xterm");
        if !ru {
            c.env("LC_MESSAGES", "C.UTF-8");
        }
        c.stdin(slave.try_clone()?).stdout(slave.try_clone()?).stderr(slave);
        // SAFETY: only calls allowed between fork and exec.
        unsafe {
            c.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = c.spawn().with_context(|| program.to_owned())?;
        // Its copies of the terminal go with it: the reading ends then.
        drop(c);
        let master = std::fs::File::from(master);
        let mut from = master.try_clone()?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut b = [0; 8192];
            while let Ok(n @ 1..) = from.read(&mut b) {
                if tx.send(b[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let log = open_log();
        Ok(Run { child, master, rx, word, unsure, asked: None, out: Out::default(), log })
    }

    /// What came since; did anything?
    pub fn look(&mut self) -> bool {
        let mut any = false;
        while let Ok(b) = self.rx.try_recv() {
            any = true;
            let (asked, said) = self.out.feed(&b);
            if let Some(l) = &mut self.log {
                for t in said {
                    let _ = writeln!(l, "{t}");
                }
            }
            for _ in 0..asked {
                let again = self.asked.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_secs(10));
                if self.word.is_none() || (self.unsure && again) {
                    self.stop();
                    continue;
                }
                let mut line = Zeroizing::new(self.word.as_ref().map_or(String::new(), |w| w.to_string()));
                line.push('\n');
                let _ = self.master.write_all(line.as_bytes());
            }
        }
        any
    }

    /// Some(it went well), once it ended and all it said was read.
    pub fn ended(&mut self) -> Option<bool> {
        let s = self.child.try_wait().ok()??;
        // What it started may go on holding the terminal: a little patience.
        std::thread::sleep(std::time::Duration::from_millis(150));
        self.look();
        Some(s.success())
    }

    /// As Ctrl+C in its terminal: pacman ends what it is at, cleanly.
    pub fn stop(&mut self) {
        let _ = self.master.write_all(b"\x03");
    }
}

/// Without asking: far away (ssh) systemd wants a password for it, and would
/// ask for it across our screen. It has no terminal to do that on.
fn may_stay_awake(how: &[&str]) -> bool {
    let mut c = Command::new("systemd-inhibit");
    c.args(how).arg("true").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: only a call allowed between fork and exec.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    c.status().is_ok_and(|s| s.success())
}

fn open_log() -> Option<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let p = journal();
    std::fs::create_dir_all(p.parent()?).ok()?;
    std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(p).ok()
}

/// Does sudo go without a password? (-k: not only just now, in this terminal.)
pub fn free() -> bool {
    Command::new("sudo").args(["-k", "-n", "true"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Is it the user's password? Not asked of sudo: that counts the wrong ones,
/// and after three the account is locked for ten minutes. An account that is
/// not in /etc/passwd cannot be told: sudo will.
pub fn right(word: Zeroizing<String>) -> Receiver<Checked> {
    let (tx, rx): (Sender<Checked>, _) = channel();
    std::thread::spawn(move || {
        let ask = || -> Option<Checked> {
            let me = Command::new("id").arg("-un").output().ok()?;
            let me = String::from_utf8(me.stdout).ok()?.trim().to_owned();
            let users = std::fs::read_to_string("/etc/passwd").ok()?;
            let local = users.lines().any(|l| l.split(':').next() == Some(&me));
            if !local {
                return None;
            }
            let mut c = Command::new("/usr/bin/unix_chkpwd").args([me.as_str(), "nullok"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
            if let Some(mut i) = c.stdin.take() {
                let mut b = Zeroizing::new(Vec::with_capacity(word.len() + 1));
                b.extend_from_slice(word.as_bytes());
                b.push(0);
                let _ = i.write_all(&b);
            }
            Some(if c.wait().ok()?.success() { Checked::Right } else { Checked::Wrong })
        };
        let _ = tx.send(ask().unwrap_or(Checked::Unknown));
    });
    rx
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Checked {
    Right,
    Wrong,
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_steps_and_progress() {
        let mut o = Out::default();
        assert_eq!(o.feed("\r\n\x1esystem\r\n\x1b[1;34m:: \x1b[0mСинхро".as_bytes()).0, 0);
        assert_eq!(o.step.as_deref(), Some("system"));
        o.feed("низация\r\n( 3/12) installing foo  [###   ] 20%\r( 3/12) installing foo [######] 100%\r".as_bytes());
        assert_eq!(o.lines, [":: Синхронизация"]);
        assert_eq!((o.count.map(|c| (c.n, c.of, c.done)), o.now.contains("20%")), (Some((3, 12, 0.25)), true));
        o.feed(b"\n");
        assert!(o.lines[1].ends_with("100%") && o.now.is_empty());
        o.feed(" Total (7/9)   18,8 MiB  2029 KiB/s 01:16 [###---------]\r foo-1.2 (x)\r\n".as_bytes());
        assert_eq!(o.count, Some(Share { n: 7, of: 9, done: 0.25, total: true }));
        // The question may come in halves, with no line's end.
        let (a, b) = ASKS.split_at(5);
        assert_eq!((o.feed(a.as_bytes()).0, o.feed(b.as_bytes()).0), (0, 1));
    }

    fn whole(script: &str, word: Option<&str>) -> (bool, Vec<String>) {
        let mut r = Run::start("bash", &["-c".into(), script.into()], true, word.map(|w| Zeroizing::new(w.into())), true).unwrap();
        r.log = None;
        let t = Instant::now();
        loop {
            r.look();
            if let Some(ok) = r.ended() {
                return (ok, r.out.lines);
            }
            assert!(t.elapsed() < Duration::from_secs(10), "{:?}", r.out.lines);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// As a wrong one goes: it is said once.
    #[test]
    fn a_wrong_password_is_said_once() {
        let (ok, said) = whole(r#"for i in 1 2 3; do read -rsp "$SUDO_PROMPT" a </dev/tty; echo "got $i"; done"#, Some("x"));
        assert!(!ok && said.contains(&"got 1".to_owned()) && !said.contains(&"got 2".to_owned()), "{said:?}");
    }

    #[test]
    fn answers_what_sudo_asks() {
        // As sudo does: the echo off, then the question.
        let (ok, said) = whole(r#"[ -t 0 ] && read -rsp "$SUDO_PROMPT" a </dev/tty; echo; echo "len ${#a}"; exit 3"#, Some("se cret"));
        assert!(!ok);
        assert!(said.contains(&"len 7".to_owned()), "{said:?}");
        assert!(!said.concat().contains("se cret"));
    }
}
