//! The brightness of a monitor by its cable (DDC/CI): one of its own has no
//! backlight in /sys. It is asked over the I2C bus of the connector it is
//! on, so whichever graphics card that is of is of no matter.

use anyhow::{Context, Result, bail, ensure};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ADDRESS: libc::c_ulong = 0x37;
const BRIGHTNESS: u8 = 0x10;

/// What it takes to find its place among those of `/sys/class/drm`: the
/// connector's directory is "card1-DP-1" for the monitor "DP-1".
fn bus(drm: &Path, monitor: &str) -> Option<PathBuf> {
    let number = |p: &Path| Some(p.file_name()?.to_str()?.strip_prefix("i2c-")?.parse::<u32>().ok()?);
    let dir = std::fs::read_dir(drm).ok()?.flatten().map(|e| e.path()).find(|p| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        // Two cards may both have a DP-1: the one with a monitor.
        name.split_once('-').is_some_and(|(card, port)| card.starts_with("card") && port == monitor)
            && std::fs::read_to_string(p.join("status")).is_ok_and(|s| s.trim() == "connected")
    })?;
    // DisplayPort has a bus of its own, the others a link to one.
    let own = std::fs::read_dir(&dir).ok()?.flatten().find_map(|e| number(&e.path()));
    let n = own.or_else(|| number(&std::fs::canonicalize(dir.join("ddc")).ok()?))?;
    Some(format!("/dev/i2c-{n}").into())
}

/// The bytes to send: from us, how many, they, and the sum.
fn message(body: &[u8]) -> Vec<u8> {
    let mut m = vec![0x51, 0x80 | body.len() as u8];
    m.extend(body);
    m.push(m.iter().fold(0x6e, |a, b| a ^ b));
    m
}

/// Its answer about the brightness: now, at most.
fn answer(r: &[u8; 11]) -> Result<(u16, u16)> {
    ensure!(r[..10].iter().fold(0x50, |a, b| a ^ b) == r[10], "a garbled answer");
    ensure!(r[1] == 0x88 && r[2] == 2 && r[4] == BRIGHTNESS, "another answer");
    ensure!(r[3] == 0, "it has no such setting");
    let (max, now) = (u16::from_be_bytes([r[6], r[7]]), u16::from_be_bytes([r[8], r[9]]));
    ensure!(max > 0, "no scale");
    Ok((now, max))
}

pub struct Monitor {
    pub name: String,
    bus: File,
    now: u16,
    max: u16,
}

impl Monitor {
    /// Finds and asks it: some 50 ms, several times that if it is silent.
    pub fn open(name: &str) -> Result<Monitor> {
        let path = bus(Path::new("/sys/class/drm"), name).context("no bus of its own")?;
        let file = File::options().read(true).write(true).open(&path).with_context(|| path.display().to_string())?;
        const I2C_SLAVE: libc::c_ulong = 0x0703;
        // SAFETY: a number is all it takes.
        if unsafe { libc::ioctl(file.as_raw_fd(), I2C_SLAVE as _, ADDRESS) } < 0 {
            bail!("{}: {}", path.display(), std::io::Error::last_os_error());
        }
        let mut m = Monitor { name: name.into(), bus: file, now: 0, max: 0 };
        let mut last = None;
        for _ in 0..4 {
            match m.ask() {
                Ok((now, max)) => {
                    (m.now, m.max) = (now, max);
                    return Ok(m);
                }
                Err(e) => last = Some(e),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(last.unwrap()).with_context(|| path.display().to_string())
    }

    fn ask(&mut self) -> Result<(u16, u16)> {
        self.bus.write_all(&message(&[0x01, BRIGHTNESS]))?;
        // As long as the standard gives it to think.
        std::thread::sleep(Duration::from_millis(40));
        let mut r = [0; 11];
        self.bus.read_exact(&mut r)?;
        answer(&r)
    }

    pub fn level(&self) -> f32 {
        (self.now as f32 / self.max as f32).min(1.0)
    }

    pub fn set(&mut self, level: f32) -> Result<()> {
        let to = (self.max as f32 * level).round() as u16;
        if to == self.now {
            return Ok(());
        }
        let [hi, lo] = to.to_be_bytes();
        let m = message(&[0x03, BRIGHTNESS, hi, lo]);
        if self.bus.write_all(&m).is_err() {
            std::thread::sleep(Duration::from_millis(50));
            self.bus.write_all(&m)?;
        }
        self.now = to;
        // It takes no other for so long.
        std::thread::sleep(Duration::from_millis(50));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_speaks_ddc() {
        assert_eq!(message(&[0x01, 0x10]), [0x51, 0x82, 0x01, 0x10, 0xac]);
        assert_eq!(message(&[0x03, 0x10, 0, 50]), [0x51, 0x84, 0x03, 0x10, 0, 50, 0x9a]);
        let mut r = [0x6e, 0x88, 2, 0, 0x10, 0, 0, 100, 0, 35, 0];
        assert!(answer(&r).is_err());
        r[10] = r[..10].iter().fold(0x50, |a, b| a ^ b);
        assert_eq!(answer(&r).unwrap(), (35, 100));
    }

    #[test]
    fn its_bus_is_found() {
        let drm = std::env::temp_dir().join(format!("pad-shell-ddc-{}", std::process::id()));
        // Two cards with a DP-1, a monitor on the second; HDMI by a link.
        for (dir, status) in [("card0-DP-1", "disconnected"), ("card1-DP-1", "connected"), ("card1-HDMI-A-1", "connected"), ("card1-DP-11", "connected")] {
            std::fs::create_dir_all(drm.join(dir)).unwrap();
            std::fs::write(drm.join(dir).join("status"), format!("{status}\n")).unwrap();
        }
        for d in ["card0-DP-1/i2c-3", "card1-DP-1/i2c-14", "i2c-7"] {
            std::fs::create_dir_all(drm.join(d)).unwrap();
        }
        std::os::unix::fs::symlink(drm.join("i2c-7"), drm.join("card1-HDMI-A-1/ddc")).unwrap();
        assert_eq!(bus(&drm, "DP-1"), Some("/dev/i2c-14".into()));
        assert_eq!(bus(&drm, "HDMI-A-1"), Some("/dev/i2c-7".into()));
        assert_eq!((bus(&drm, "DP-11"), bus(&drm, "DP-2")), (None, None));
        std::fs::remove_dir_all(&drm).unwrap();
    }
}
