//! The fingerprint reader beside the pad: fprintd's own program asks it, we
//! read what it says. Not there, taken, or no finger of the user's in it:
//! the code alone, as before.

use anyhow::{Context, Result};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// Strange fingers in one window, then the code only.
const TRIES: u32 = 3;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Said {
    /// It waits for a finger.
    Ready,
    Right,
    /// So many tries are left.
    Wrong(u32),
    /// No more of it in this window.
    Off,
}

pub struct Print {
    program: PathBuf,
    user: String,
    run: Option<(Child, ChildStdout)>,
    buf: Vec<u8>,
    left: u32,
    /// A strange finger: it is asked again then, once it is lifted.
    due: Option<Instant>,
    /// It has waited for a finger in this window.
    ready: bool,
}

const PROGRAM: &str = "/usr/bin/fprintd-verify";

impl Print {
    pub fn start(user: String) -> Print {
        Print::with(PROGRAM.into(), user)
    }

    fn with(program: PathBuf, user: String) -> Print {
        let mut p = Print { program, user, run: None, buf: Vec::new(), left: TRIES, due: None, ready: false };
        p.again();
        p
    }

    /// One finger is one run of it.
    fn again(&mut self) {
        self.end();
        self.run = self.spawn().map_err(|e| eprintln!("fingerprint: {e:#}")).ok();
    }

    fn spawn(&self) -> Result<(Child, ChildStdout)> {
        anyhow::ensure!(!self.user.is_empty() && !self.user.starts_with('-'), "a strange name");
        let mut c = Command::new(&self.program)
            .arg(&self.user)
            .env_clear()
            .env("LC_ALL", "C")
            .current_dir("/")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let out = c.stdout.take().context("no output")?;
        Ok((c, out))
    }

    fn end(&mut self) {
        self.buf.clear();
        // Gone, fprintd lets go of the reader by itself.
        if let Some((mut c, _)) = self.run.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// For poll(); -1, which it passes over, when there is nothing to hear.
    pub fn fd(&self) -> i32 {
        self.run.as_ref().map_or(-1, |r| r.1.as_raw_fd())
    }

    /// Called every now and then.
    pub fn tick(&mut self) {
        if self.due.is_some_and(|t| Instant::now() >= t) {
            self.due = None;
            self.again();
        }
    }

    /// There is something to read.
    pub fn hear(&mut self) -> Option<Said> {
        let (_, out) = self.run.as_mut()?;
        let mut b = [0u8; 1024];
        let n = out.read(&mut b).unwrap_or(0);
        self.buf.extend_from_slice(&b[..n]);
        if n == 0 || self.buf.len() > 8192 {
            self.end();
            // Never there: nothing to take back (the lock may have it).
            return self.ready.then_some(Said::Off);
        }
        let mut said = None;
        while let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=i).collect();
            match told(&String::from_utf8_lossy(&line)) {
                Some(Said::Right) => {
                    self.end();
                    return Some(Said::Right);
                }
                Some(Said::Wrong(_)) => {
                    self.left -= 1;
                    if self.left == 0 {
                        self.end();
                        return Some(Said::Off);
                    }
                    self.end();
                    self.due = Some(Instant::now() + Duration::from_millis(900));
                    return Some(Said::Wrong(self.left));
                }
                Some(s) => {
                    self.ready = true;
                    said = Some(s);
                }
                None => {}
            }
        }
        said
    }
}

impl Drop for Print {
    fn drop(&mut self) {
        self.end();
    }
}

/// A line of fprintd-verify's. Only the whole line counts.
fn told(line: &str) -> Option<Said> {
    match line.trim_end() {
        "Verify started!" => Some(Said::Ready),
        "Verify result: verify-match (done)" => Some(Said::Right),
        "Verify result: verify-no-match (done)" => Some(Said::Wrong(0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up fprintd-verify that says `says` and ends.
    fn heard(name: &str, says: &str) -> Vec<Said> {
        use std::os::unix::fs::PermissionsExt;
        let f = std::env::temp_dir().join(format!("pad-print-{}-{name}", std::process::id()));
        std::fs::write(&f, format!("#!/bin/sh\nprintf '{says}'\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut p = Print::with(f.clone(), "someone".into());
        let mut all = Vec::new();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(8) && (p.run.is_some() || p.due.is_some()) {
            p.tick();
            if crate::talk::poll(&[p.fd()], Duration::from_millis(50)).unwrap()[0] {
                all.extend(p.hear());
            }
        }
        std::fs::remove_file(f).unwrap();
        // Heard by itself or along with the answer, as the pipe has it.
        all.retain(|s| *s != Said::Ready);
        all
    }

    #[test]
    fn one_window_of_it() {
        assert_eq!(heard("right", "Verify started!\\nVerify result: verify-match (done)\\n"), [Said::Right]);
        // The lock has the reader, or there is none: nothing is said.
        assert_eq!(heard("none", "failed to claim device\\n"), []);
        let no = heard("wrong", "Verify started!\\nVerify result: verify-no-match (done)\\n");
        assert_eq!(no, [Said::Wrong(2), Said::Wrong(1), Said::Off]);
    }

    #[test]
    fn only_a_match_is_a_match() {
        assert_eq!(told("Verify started!\n"), Some(Said::Ready));
        assert_eq!(told("Verify result: verify-match (done)\n"), Some(Said::Right));
        assert_eq!(told("Verify result: verify-no-match (done)\n"), Some(Said::Wrong(0)));
        assert_eq!(told("Verify result: verify-retry-scan (not done)\n"), None);
        assert_eq!(told("Listing enrolled fingers: verify-match"), None);
        assert_eq!(told(" - #0: Verify result: verify-match (done)"), None);
    }
}
