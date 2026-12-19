//! The gyroscope of the handheld itself: the kernel shows it as an "iio"
//! device, files with the latest reading. Read while a game has a use for it
//! and the built-in pad is the one in hand.
//!
//! How often the sensor measures is a file as well, root's, unless the udev
//! rule of packaging/ gave it to the group "input". Left as it is (25 times a
//! second on the ROG Ally X) aiming works, but goes by steps.

use crate::gyro::{self, Motion};
use crate::steampad::Ev;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// Measurements a second, while it is in use.
const RATE: f32 = 200.0;
const RATES: [&str; 2] = ["in_anglvel_sampling_frequency", "in_accel_sampling_frequency"];
const G: f32 = 9.80665;

fn dir() -> Option<PathBuf> {
    // For tests: plain files instead.
    if let Some(p) = std::env::var_os("PAD_SHELL_IIO") {
        return Some(p.into());
    }
    let all = std::fs::read_dir("/sys/bus/iio/devices").ok()?.flatten().map(|e| e.path());
    all.filter(|d| ["in_anglvel_x_raw", "in_accel_x_raw"].iter().all(|f| d.join(f).exists())).min()
}

pub fn here() -> bool {
    dir().is_some()
}

fn number(f: &Path) -> Option<f32> {
    std::fs::read_to_string(f).ok()?.trim().parse().ok()
}

/// Does it measure often enough, or can it be made to?
pub fn fast() -> bool {
    dir().is_some_and(|d| {
        let f = d.join(RATES[0]);
        number(&f).is_none_or(|r| r >= 100.0) || File::options().write(true).open(&f).is_ok()
    })
}

/// "1, 0, 0; 0, -1, 0; 0, 0, -1": how the chip is turned in the device.
fn matrix(t: &str) -> Option<[[f32; 3]; 3]> {
    let all: Vec<f32> = t.split([',', ';']).map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    (all.len() == 9).then(|| std::array::from_fn(|r| std::array::from_fn(|c| all[r * 3 + c])))
}

/// One kind of readings: the three files, what is one of it, how it is turned.
struct Axes {
    files: [File; 3],
    unit: f32,
    mount: [[f32; 3]; 3],
}

impl Axes {
    fn open(d: &Path, kind: &str, unit: f32) -> Option<Axes> {
        let f = |a: &str| File::open(d.join(format!("in_{kind}_{a}_raw"))).ok();
        let mount = [format!("in_{kind}_mount_matrix"), "in_mount_matrix".into()].iter().find_map(|f| matrix(&std::fs::read_to_string(d.join(f)).ok()?));
        Some(Axes {
            files: [f("x")?, f("y")?, f("z")?],
            unit: number(&d.join(format!("in_{kind}_scale")))? * unit,
            mount: mount.unwrap_or([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
        })
    }

    fn read(&self) -> Option<[f32; 3]> {
        let mut raw = [0.0; 3];
        for (v, f) in raw.iter_mut().zip(&self.files) {
            let mut b = [0u8; 16];
            let n = f.read_at(&mut b, 0).ok()?;
            *v = std::str::from_utf8(&b[..n]).ok()?.trim().parse::<f32>().ok()? * self.unit;
        }
        Some(as_pad(self.mount.map(|r| r[0] * raw[0] + r[1] * raw[1] + r[2] * raw[2])))
    }
}

/// A screen's axes (up along it, out of it) as those of a pad on a table.
fn as_pad([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x, z, -y]
}

struct Sensor {
    dir: PathBuf,
    gyro: Axes,
    accel: Axes,
    /// How often it measured before.
    were: [Option<String>; 2],
    sense: Motion,
    weight: [f32; 3],
    at: Instant,
    /// Weight changes slowly: read every so many times.
    turn: u32,
}

impl Sensor {
    fn open() -> Option<Sensor> {
        let dir = dir()?;
        let gyro = Axes::open(&dir, "anglvel", 1f32.to_degrees())?;
        let accel = Axes::open(&dir, "accel", 1.0 / G)?;
        let were = RATES.map(|f| {
            let f = dir.join(f);
            let was = std::fs::read_to_string(&f).ok()?.trim().to_owned();
            match std::fs::write(&f, format!("{RATE}")) {
                Ok(()) => Some(was),
                Err(e) => {
                    log::info!("gyroscope: {} stays {was}: {e}", f.display());
                    None
                }
            }
        });
        log::info!("gyroscope: {} is in use", dir.display());
        Some(Sensor { weight: accel.read()?, dir, gyro, accel, were, sense: Motion::default(), at: Instant::now(), turn: 0 })
    }

    fn read(&mut self, aims: bool) -> Option<(f32, f32, f32)> {
        let w = self.gyro.read()?;
        self.turn += 1;
        if !aims || self.turn.is_multiple_of(5) {
            self.weight = self.accel.read()?;
        }
        let now = Instant::now();
        let dt = (now - std::mem::replace(&mut self.at, now)).as_secs_f32();
        let (x, y) = self.sense.read(w, self.weight, dt, aims);
        Some((x, y, dt))
    }
}

impl Drop for Sensor {
    fn drop(&mut self) {
        for (f, was) in RATES.iter().zip(&self.were) {
            if let Some(was) = was {
                let _ = std::fs::write(self.dir.join(f), was);
            }
        }
    }
}

/// Tells of the turns in the same channel as the pads beside do.
pub fn spawn(tx: UnboundedSender<Ev>) {
    if let Err(e) = std::thread::Builder::new().name("gyroscope".into()).spawn(move || run(tx)) {
        log::warn!("gyroscope: {e}");
    }
}

fn run(tx: UnboundedSender<Ev>) {
    let mut sensor: Option<Sensor> = None;
    while !tx.is_closed() {
        let wanted = gyro::WANTED.load(Ordering::SeqCst) && gyro::OWN.load(Ordering::SeqCst);
        let aims = wanted && gyro::AIM.load(Ordering::SeqCst);
        if !wanted {
            sensor = None;
        } else if sensor.is_none() {
            sensor = Sensor::open();
        }
        let Some(s) = &mut sensor else {
            // Nothing to read, or nobody to read it for.
            std::thread::sleep(Duration::from_millis(if wanted { 2000 } else { 250 }));
            continue;
        };
        match s.read(aims) {
            Some((x, y, dt)) if aims => _ = tx.send(Ev::Turn(x, y, dt)),
            Some(_) => {}
            None => {
                log::warn!("gyroscope: it cannot be read");
                sensor = None;
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        }
        // Between two aims only its nought is looked after.
        std::thread::sleep(Duration::from_millis(if aims { 4 } else { 16 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chip_is_turned_in_the_device() {
        let m = matrix("1, 0, 0; 0, -1, 0; 0, 0, -1\n").unwrap();
        assert_eq!(m[1], [0.0, -1.0, 0.0]);
        assert!(matrix("1, 0; 0, 1").is_none());
        // As the Ally X stands in its dock: up is along the screen and out of it.
        let d = std::env::temp_dir().join(format!("pad-shell-iio-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (f, v) in [("x_raw", "-233"), ("y_raw", "-3246"), ("z_raw", "-2544"), ("scale", "0.002394"), ("mount_matrix", "1, 0, 0; 0, -1, 0; 0, 0, -1")] {
            std::fs::write(d.join(format!("in_accel_{f}")), format!("{v}\n")).unwrap();
        }
        let up = Axes::open(&d, "accel", 1.0 / G).unwrap().read().unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 0.02;
        assert!(near(up[0], -0.06) && near(up[1], 0.62) && near(up[2], -0.79), "{up:?}");
    }
}
