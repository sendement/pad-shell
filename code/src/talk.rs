//! Lines of JSON over a socket, and who is at the other end.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const LONGEST: usize = 8192;

pub struct Talk {
    s: UnixStream,
    buf: Vec<u8>,
}

impl Talk {
    pub fn new(s: UnixStream) -> Result<Talk> {
        s.set_write_timeout(Some(Duration::from_secs(2)))?;
        Ok(Talk { s, buf: Vec::new() })
    }

    pub fn fd(&self) -> i32 {
        self.s.as_raw_fd()
    }

    pub fn say(&mut self, v: &Value) -> Result<()> {
        let mut line = v.to_string();
        line.push('\n');
        Ok(self.s.write_all(line.as_bytes())?)
    }

    /// The next line, if one is here or comes within `ms`. An end is an error.
    pub fn heard(&mut self, ms: u64) -> Result<Option<Value>> {
        let t = Instant::now();
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=i).collect();
                return Ok(Some(serde_json::from_slice(&line).context("not JSON")?));
            }
            if self.buf.len() > LONGEST {
                bail!("too long");
            }
            let left = Duration::from_millis(ms).saturating_sub(t.elapsed());
            if !poll(&[self.fd()], left)?[0] {
                return Ok(None);
            }
            let mut b = [0u8; 1024];
            let n = self.s.read(&mut b)?;
            if n == 0 {
                bail!("the other side left");
            }
            self.buf.extend_from_slice(&b[..n]);
        }
    }

    pub fn hear(&mut self, wait: Duration) -> Result<Option<Value>> {
        self.heard(wait.as_millis() as u64)
    }
}

/// Which of these have something (or have ended).
pub fn poll(fds: &[i32], wait: Duration) -> Result<Vec<bool>> {
    let mut p: Vec<libc::pollfd> = fds.iter().map(|fd| libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 }).collect();
    let ms = wait.as_millis().min(i32::MAX as u128) as i32;
    let n = unsafe { libc::poll(p.as_mut_ptr(), p.len() as libc::nfds_t, ms) };
    if n < 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e.into());
        }
        return Ok(vec![false; fds.len()]);
    }
    Ok(p.iter().map(|p| p.revents != 0).collect())
}

/// The user at the other end, as the kernel knows it.
pub fn peer(s: &UnixStream) -> Result<u32> {
    let mut c = libc::ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut n = size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut c).cast(), &mut n) };
    if r != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(c.uid)
}

pub fn name_of(uid: u32) -> Option<String> {
    let all = std::fs::read_to_string("/etc/passwd").ok()?;
    all.lines().find_map(|l| {
        let mut f = l.split(':');
        let name = f.next()?;
        (f.nth(1)?.parse() == Ok(uid)).then(|| name.to_owned())
    })
}

pub fn uid_of(user: &str) -> Option<u32> {
    let all = std::fs::read_to_string("/etc/passwd").ok()?;
    all.lines().find_map(|l| {
        let mut f = l.split(':');
        (f.next()? == user).then(|| f.nth(1)?.parse().ok()).flatten()
    })
}

/// Is this process of a session of `uid` at this machine, not over ssh?
pub fn local(pid: u32, uid: u32) -> bool {
    let Some(id) = std::fs::read_to_string(format!("/proc/{pid}/sessionid")).ok() else { return false };
    let Ok(text) = std::fs::read_to_string(format!("/run/systemd/sessions/{}", id.trim())) else { return false };
    here(&text, uid)
}

/// Is this sudo the shell's update's (a service of the user's own manager)?
pub fn updating(pid: u32, uid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|c| of_update(&c, uid))
}

fn of_update(cgroup: &str, uid: u32) -> bool {
    let whole = format!("0::/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/pad-shell-update.service");
    cgroup.lines().any(|l| l == whole)
}

fn here(session: &str, uid: u32) -> bool {
    let get = |k: &str| session.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('='));
    get("UID") == Some(uid.to_string().as_str()) && get("REMOTE") == Some("0")
}

pub fn parent(pid: u32) -> Option<u32> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    s.lines().find_map(|l| l.strip_prefix("PPid:"))?.trim().parse().ok().filter(|p| *p > 1)
}

pub fn comm(pid: u32) -> Option<String> {
    Some(std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim().to_owned())
}

/// The words of a command line; those with spaces quoted.
pub fn cmdline(pid: u32) -> Option<String> {
    let all = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let text = String::from_utf8_lossy(all.strip_suffix(b"\0")?).into_owned();
    let quote = |w: &str| if w.is_empty() || w.contains(char::is_whitespace) { format!("'{w}'") } else { w.to_owned() };
    let words: Vec<String> = text.split('\0').map(quote).collect();
    let line = words.join(" ");
    Some(if line.chars().count() > 600 { line.chars().take(600).chain(['…']).collect() } else { line })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_update_and_nothing_else() {
        let own = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/pad-shell-update.service\n";
        assert!(of_update(own, 1000));
        assert!(!of_update(own, 1001));
        assert!(!of_update("0::/user.slice/user-1000.slice/session-3.scope/pad-shell-update.service\n", 1000));
    }

    #[test]
    fn at_the_machine_or_not() {
        assert!(here("UID=1000\nREMOTE=0\n", 1000));
        assert!(!here("UID=1000\nREMOTE=1\n", 1000));
        assert!(!here("UID=1001\nREMOTE=0\n", 1000));
        assert!(!here("UID=1000\n", 1000));
    }

    #[test]
    fn lines_come_whole() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut a = Talk::new(a).unwrap();
        b.write_all(b"{\"n\":1}\n{\"n\"").unwrap();
        assert_eq!(a.heard(0).unwrap().unwrap()["n"], 1);
        assert!(a.heard(0).unwrap().is_none());
        b.write_all(b":2}\n").unwrap();
        assert_eq!(a.heard(100).unwrap().unwrap()["n"], 2);
        drop(b);
        assert!(a.heard(100).is_err());
    }
}
