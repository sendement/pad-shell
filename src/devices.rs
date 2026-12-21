//! Which input devices the machine has, from udev's database: real ones
//! only (not the virtual devices we, InputPlumber or Steam make), and also
//! those hidden from us (InputPlumber leaves their database entry alone).
//! Settings and tiles for what isn't there are left out.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A gamepad is plugged in or paired (and on).
pub fn pad() -> bool {
    // The Steam Controller of 2026 is read past the kernel (hidraw).
    cached(0, || real("ID_INPUT_JOYSTICK") || crate::steampad::here())
}

/// The machine has a touchscreen.
pub fn touchscreen() -> bool {
    cached(1, || real("ID_INPUT_TOUCHSCREEN"))
}

/// Back paddles: the Ally's (on its keyboard device), the Steam
/// Controller's.
pub fn paddles() -> bool {
    ally() || crate::steampad::here()
}

/// An ASUS ROG Ally (or Ally X): what is measured or named for it alone.
pub fn ally() -> bool {
    std::fs::read_to_string("/sys/class/dmi/id/product_name").is_ok_and(|p| p.contains("ROG Ally"))
}

/// Pages and the bar ask many times a second: looked at anew every 2 s.
fn cached(i: usize, look: impl FnOnce() -> bool) -> bool {
    static SEEN: Mutex<[Option<(Instant, bool)>; 2]> = Mutex::new([None; 2]);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, v)) = seen[i]
        && at.elapsed() < Duration::from_secs(2)
    {
        return v;
    }
    let v = look();
    seen[i] = Some((Instant::now(), v));
    v
}

fn real(prop: &str) -> bool {
    any(Path::new("/sys/class/input"), Path::new("/run/udev/data"), prop)
}

fn any(class: &Path, udev: &Path, prop: &str) -> bool {
    let want = format!("E:{prop}=1");
    std::fs::read_dir(class).into_iter().flatten().flatten().any(|e| {
        if !e.file_name().to_string_lossy().starts_with("event") {
            return false;
        }
        let real = std::fs::canonicalize(e.path()).unwrap_or_default();
        if real.to_string_lossy().contains("/devices/virtual/") {
            return false;
        }
        let Ok(dev) = std::fs::read_to_string(e.path().join("dev")) else { return false };
        std::fs::read_to_string(udev.join(format!("c{}", dev.trim()))).is_ok_and(|t| t.lines().any(|l| l == want))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_devices_count() {
        let t = std::env::temp_dir().join(format!("pad-shell-devices-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (class, udev) = (t.join("class"), t.join("udev"));
        for (name, dir, dev, props) in [
            ("event1", "devices/virtual/input/input1/event1", "13:65", "E:ID_INPUT_JOYSTICK=1\n"),
            ("event2", "devices/pci0000:00/usb1/input/input2/event2", "13:66", "E:ID_INPUT_KEY=1\n"),
            ("event3", "devices/pci0000:00/i2c/input/input3/event3", "13:67", "E:ID_INPUT=1\nE:ID_INPUT_TOUCHSCREEN=1\n"),
        ] {
            let d = t.join(dir);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("dev"), format!("{dev}\n")).unwrap();
            std::fs::create_dir_all(&class).unwrap();
            std::os::unix::fs::symlink(&d, class.join(name)).unwrap();
            std::fs::create_dir_all(&udev).unwrap();
            std::fs::write(udev.join(format!("c{dev}")), props).unwrap();
        }
        assert!(!any(&class, &udev, "ID_INPUT_JOYSTICK"), "a virtual pad is not a pad");
        assert!(any(&class, &udev, "ID_INPUT_TOUCHSCREEN"));
        std::fs::write(udev.join("c13:66"), "E:ID_INPUT_JOYSTICK=1\n").unwrap();
        assert!(any(&class, &udev, "ID_INPUT_JOYSTICK"));
        let _ = std::fs::remove_dir_all(&t);
    }
}
