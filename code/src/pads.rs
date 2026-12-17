//! The real pads, all of them ours for a while.

use crate::entry::{Axes, In};
use anyhow::{Result, bail};
use evdev::{AbsoluteAxisCode as Abs, Device, KeyCode as Key};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

pub struct Pads(Vec<(Device, Axes)>);

/// On a bus of this machine, not made by a program.
fn real(event: &Path) -> bool {
    let Some(n) = event.file_name() else { return false };
    let at = std::fs::canonicalize(Path::new("/sys/class/input").join(n));
    at.is_ok_and(|p| p.starts_with("/sys/devices") && !p.starts_with("/sys/devices/virtual"))
}

/// In a trial: only the trial's own.
fn ours(event: &Path, d: &Device) -> bool {
    if cfg!(feature = "try") { d.name() == Some("pad-shell trial pad") } else { real(event) }
}

fn all() -> Vec<Device> {
    let dir = std::fs::read_dir("/dev/input").into_iter().flatten().flatten().map(|e| e.path());
    dir.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")))
        .filter_map(|p| Device::open(&p).ok().filter(|d| ours(&p, d)))
        .filter(|d| {
            let has = |k| d.supported_keys().is_some_and(|s| s.contains(k));
            has(Key::BTN_SOUTH) && has(Key::BTN_START) && has(Key::BTN_MODE)
        })
        .collect()
}

impl Pads {
    /// The shell lets go of its pad just before: it may take a moment.
    pub fn grab(wait: Duration) -> Result<Pads> {
        let t = Instant::now();
        loop {
            let pads = Self::once()?;
            if !pads.0.is_empty() {
                return Ok(pads);
            }
            if t.elapsed() > wait {
                bail!("no pad, or another program holds it");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn once() -> Result<Pads> {
        let mut got = Vec::new();
        for mut d in all() {
            if d.grab().is_err() {
                continue;
            }
            d.set_nonblocking(true)?;
            // Pressed before: not part of the code.
            while d.fetch_events().is_ok_and(|e| e.count() > 0) {}
            let mut x = Axes { range: [(0, 255); 2], pulled: [false; 2], hat: (0, 0) };
            for (a, i) in d.get_absinfo()? {
                match a {
                    Abs::ABS_Z | Abs::ABS_RZ => {
                        let n = (a == Abs::ABS_RZ) as usize;
                        x.range[n] = (i.minimum(), i.maximum());
                        x.pulled[n] = x.pull(n, i.value());
                    }
                    Abs::ABS_HAT0X => x.hat.0 = i.value().signum(),
                    Abs::ABS_HAT0Y => x.hat.1 = i.value().signum(),
                    _ => {}
                }
            }
            got.push((d, x));
        }
        Ok(Pads(got))
    }

    pub fn fds(&self) -> Vec<i32> {
        self.0.iter().map(|p| p.0.as_raw_fd()).collect()
    }

    pub fn pressed(&mut self) -> Result<Vec<In>> {
        let mut out = Vec::new();
        for (d, x) in &mut self.0 {
            match d.fetch_events() {
                Ok(evs) => out.extend(evs.filter_map(|e| x.feed(e))),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => bail!("the pad is gone: {e}"),
            }
        }
        Ok(out)
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        for (d, _) in &mut self.0 {
            let _ = d.ungrab();
        }
    }
}
