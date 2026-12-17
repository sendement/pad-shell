//! The part of pad-shell that runs as root: it changes the machine's power
//! settings and nothing else. systemd starts it when something connects to
//! /run/pad-shell-power.sock (open to the wheel group) and it leaves when
//! nobody asks for a while.
//!
//! A question is one line, a `machine::Change`; see there for what is
//! checked. It takes no arguments, reads no config and runs no commands but
//! /usr/bin/ryzenadj, on machines without a driver of their own.

#[path = "../../src/machine.rs"]
#[allow(dead_code)]
mod machine;
#[path = "../../src/power.rs"]
#[allow(dead_code)]
mod power;

use anyhow::{Result, bail};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

/// Nobody asks for this long: leave (systemd starts us again).
const IDLE_MS: i32 = 60_000;
const LONGEST: u64 = 1024;

fn main() -> Result<()> {
    // The socket systemd hands over, as sd_listen_fds tells it.
    let var = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    if var("LISTEN_PID") != Some(std::process::id()) || var("LISTEN_FDS") != Some(1) {
        bail!("started by pad-shell-power.socket, not by hand");
    }
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    loop {
        let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, IDLE_MS) } == 0 {
            return Ok(());
        }
        let (s, _) = listener.accept()?;
        if let Err(e) = serve(s) {
            eprintln!("{e:#}");
        }
    }
}

fn serve(mut s: UnixStream) -> Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    BufReader::new((&s).take(LONGEST)).read_line(&mut line)?;
    let a = machine::answer(Path::new("/"), line.trim());
    println!("{} -> {a}", line.trim().escape_debug());
    writeln!(s, "{a}")?;
    Ok(())
}
