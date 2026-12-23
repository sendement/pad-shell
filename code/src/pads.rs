//! The real pads, all of them ours for a while; one turned on meanwhile too.

use crate::entry::{Axes, In};
use crate::steam;
use anyhow::{Result, bail};
use evdev::{AbsoluteAxisCode as Abs, Device, KeyCode as Key};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// New ones are looked for so often.
pub const LOOK: Duration = Duration::from_millis(300);
/// The first report of one that talks all the time comes sooner.
const FRESH: Duration = Duration::from_millis(250);

enum From {
    /// Grabbed. `turned`: its driver names X and Y by where they are, the
    /// Xbox pads' the other way round.
    Kernel { dev: Device, axes: Axes, turned: bool },
    Steam { file: File, held: steam::Held, sure: bool, since: Instant },
}

pub struct Pads {
    all: Vec<(PathBuf, From)>,
    /// Looked at: no pads.
    others: HashSet<PathBuf>,
    looked: Instant,
}

/// On a bus of this machine, not made by a program. Bluetooth's come through
/// uhid, which is root's alone.
fn real(node: &Path, class: &str) -> bool {
    let Some(n) = node.file_name() else { return false };
    std::fs::canonicalize(Path::new("/sys/class").join(class).join(n)).is_ok_and(|p| on_a_bus(&p))
}

fn on_a_bus(sys: &Path) -> bool {
    sys.starts_with("/sys/devices") && (!sys.starts_with("/sys/devices/virtual") || sys.starts_with("/sys/devices/virtual/misc/uhid"))
}

/// In a trial: only the trial's own.
fn ours(event: &Path, d: &Device) -> bool {
    if cfg!(feature = "try") { d.name() == Some("pad-shell trial pad") } else { real(event, "input") }
}

fn list(dir: &str, begins: &str) -> Vec<PathBuf> {
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    all.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(begins))).collect()
}

/// Ok(None): no pad.
fn kernel(path: &Path) -> std::io::Result<Option<From>> {
    let mut d = Device::open(path)?;
    let has = |k| d.supported_keys().is_some_and(|s| s.contains(k));
    if !has(Key::BTN_SOUTH) || !has(Key::BTN_START) || !has(Key::BTN_MODE) || !ours(path, &d) {
        return Ok(None);
    }
    d.grab()?;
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
    let turned = matches!(d.input_id().vendor(), 0x054c | 0x057e);
    Ok(Some(From::Kernel { dev: d, axes: x, turned }))
}

fn steams(node: &Path) -> std::io::Result<Option<From>> {
    let Some(n) = node.file_name() else { return Ok(None) };
    let about = std::fs::read_to_string(Path::new("/sys/class/hidraw").join(n).join("device/uevent"))?;
    let Some(sure) = steam::is(&about).filter(|_| real(node, "hidraw")) else { return Ok(None) };
    let file = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(node)?;
    Ok(Some(From::Steam { file, held: Default::default(), sure, since: Instant::now() }))
}

impl From {
    /// What was pressed; an error: it is gone.
    fn pressed(&mut self) -> std::io::Result<Vec<In>> {
        let mut out = Vec::new();
        let done = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => Ok(()),
            _ => Err(e),
        };
        match self {
            From::Kernel { dev, axes, turned } => match dev.fetch_events() {
                Ok(evs) => out.extend(evs.filter_map(|e| axes.feed(e)).map(|i| match i {
                    In::Sym(6) if *turned => In::Sym(7),
                    In::Sym(7) if *turned => In::Sym(6),
                    i => i,
                })),
                Err(e) => done(e)?,
            },
            From::Steam { file, held, since, .. } => {
                let mut b = [0u8; 128];
                loop {
                    match file.read(&mut b) {
                        Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                        Ok(n) => out.extend(held.feed(&b[..n], since.elapsed() < FRESH)),
                        Err(e) => {
                            done(e)?;
                            break;
                        }
                    }
                }
                zeroize::Zeroize::zeroize(&mut b);
            }
        }
        Ok(out)
    }

    /// A puck alone is no pad yet.
    fn there(&self) -> bool {
        match self {
            From::Kernel { .. } => true,
            From::Steam { held, sure, .. } => *sure || held.heard(),
        }
    }

    fn fd(&self) -> i32 {
        match self {
            From::Kernel { dev, .. } => dev.as_raw_fd(),
            From::Steam { file, .. } => file.as_raw_fd(),
        }
    }
}

impl Pads {
    /// The shell lets go of its pads just before: it may take a moment.
    pub fn grab(wait: Duration) -> Result<Pads> {
        let t = Instant::now();
        let mut p = Pads { all: Vec::new(), others: HashSet::new(), looked: t };
        loop {
            let busy = p.find();
            // What a puck says shows whether anything is behind it.
            p.all.retain_mut(|p| p.1.there() || p.1.pressed().is_ok());
            if p.all.iter().any(|p| p.1.there()) && (!busy || t.elapsed() > LOOK) {
                return Ok(p);
            }
            if t.elapsed() > wait {
                bail!("no pad, or another program holds it");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Those turned on since, and those others held.
    pub fn look(&mut self) {
        if self.looked.elapsed() >= LOOK {
            self.find();
        }
    }

    /// True: another program holds one.
    fn find(&mut self) -> bool {
        self.looked = Instant::now();
        let mut busy = false;
        let events = list("/dev/input", "event");
        let raws = if cfg!(feature = "try") { Vec::new() } else { list("/dev", "hidraw") };
        // A number may come again as something else.
        self.others.retain(|o| events.contains(o) || raws.contains(o));
        for (paths, open) in [(events, kernel as fn(&Path) -> _), (raws, steams)] {
            for path in paths {
                if self.others.contains(&path) || self.all.iter().any(|p| p.0 == path) {
                    continue;
                }
                match open(&path) {
                    Ok(Some(f)) => self.all.push((path, f)),
                    Ok(None) => drop(self.others.insert(path)),
                    Err(e) => busy |= e.raw_os_error() == Some(libc::EBUSY),
                }
            }
        }
        busy
    }

    pub fn fds(&self) -> Vec<i32> {
        self.all.iter().map(|p| p.1.fd()).collect()
    }

    pub fn pressed(&mut self) -> Result<Vec<In>> {
        let mut out = Vec::new();
        self.all.retain_mut(|p| match p.1.pressed() {
            Ok(new) => {
                out.extend(new);
                true
            }
            Err(_) => false,
        });
        if !self.all.iter().any(|p| p.1.there()) {
            bail!("the pad is gone");
        }
        Ok(out)
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        for (_, p) in &mut self.all {
            if let From::Kernel { dev, .. } = p {
                let _ = dev.ungrab();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_by_programs_or_not() {
        let on = |p: &str| on_a_bus(Path::new(p));
        assert!(on("/sys/devices/pci0000:00/0000:00:08.3/usb1/1-4/input/input13/event6"));
        assert!(on("/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0009/input/input70/event20"));
        assert!(!on("/sys/devices/virtual/input/input57/event18"));
        assert!(!on("/sys/devices/virtual/misc/uhidden/event18"));
    }
}
