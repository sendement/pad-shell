//! Which input devices the machine has, from udev's database: real ones
//! only (not the virtual devices we, InputPlumber or Steam make), and also
//! those hidden from us (InputPlumber leaves their database entry alone).
//! Settings and tiles for what isn't there are left out.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A gamepad is plugged in or paired (and on).
pub fn pad() -> bool {
    // The Steam Controller of 2026 is read past the kernel (hidraw). Tests
    // make a pad by hand.
    cached(0, || real("ID_INPUT_JOYSTICK") || crate::steampad::here() || std::env::var_os("PAD_SHELL_TRY_PAD").is_some())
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
    std::fs::read_to_string("/sys/class/dmi/id/product_name").is_ok_and(|p| is_ally(&p))
}

/// Pages and the bar ask many times a second: looked at anew every 2 s.
fn cached(i: usize, look: impl FnOnce() -> bool) -> bool {
    static SEEN: Mutex<[Option<(Instant, bool)>; 3]> = Mutex::new([None; 3]);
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
    real_devices(class, udev).iter().any(|d| d.props.lines().any(|l| l == want))
}

/// A real input device: where it is in sysfs, its udev properties.
struct Dev {
    path: String,
    props: String,
}

fn real_devices(class: &Path, udev: &Path) -> Vec<Dev> {
    std::fs::read_dir(class)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
        .filter_map(|e| {
            let path = std::fs::canonicalize(e.path()).ok()?.to_string_lossy().into_owned();
            if path.contains("/devices/virtual/") {
                return None;
            }
            let dev = std::fs::read_to_string(e.path().join("dev")).ok()?;
            let props = std::fs::read_to_string(udev.join(format!("c{}", dev.trim()))).ok()?;
            Some(Dev { path, props })
        })
        .collect()
}

/// A keyboard to type on is there: not the keys of a pad (on the same USB
/// device as one, or the Ally's buttons), not media or power keys (udev
/// calls a keyboard only what has the letters).
pub fn keyboard() -> bool {
    cached(2, || typing(Path::new("/sys/class/input"), Path::new("/run/udev/data"), ally()))
}

/// Our own fields leave the on-screen keyboard down: there is a real one
/// (and the setting for it), and no pad in the hands just now.
pub fn at_keys() -> bool {
    crate::pad::used_ago() >= Duration::from_secs(20) && crate::config::Config::load().osk_auto_keys && keyboard()
}

/// "ROG Ally X RC72LA", "ROG Xbox Ally X RC73XA".
fn is_ally(product: &str) -> bool {
    product.contains("ROG") && product.contains("Ally")
}

/// `no_ps2`: a PS/2 keyboard is only the firmware's word (the Ally's tells
/// of one that is not there).
fn typing(class: &Path, udev: &Path, no_ps2: bool) -> bool {
    let all = real_devices(class, udev);
    let has = |d: &Dev, p: &str| d.props.lines().any(|l| l == format!("E:{p}=1"));
    let pads: Vec<&str> = all.iter().filter(|d| has(d, "ID_INPUT_JOYSTICK")).filter_map(|d| usb_device(&d.path)).collect();
    all.iter().filter(|d| has(d, "ID_INPUT_KEYBOARD")).any(|d| {
        let name = std::fs::read_to_string(Path::new(&d.path).join("device/name")).unwrap_or_default();
        !name.contains("N-KEY") && !(no_ps2 && d.path.contains("/i8042/")) && !usb_device(&d.path).is_some_and(|u| pads.contains(&u))
    })
}

/// The USB device (not its interface) a sysfs path is under: ".../usb3/3-7".
fn usb_device(path: &str) -> Option<&str> {
    let mut end = None;
    let mut at = 0;
    for part in path.split('/') {
        at += part.len() + 1;
        let usb = part.split_once('-').is_some_and(|(bus, port)| {
            bus.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit() || c == '.')
        });
        if usb {
            end = Some(at - 1);
        }
    }
    end.map(|e| &path[..e])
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

    #[test]
    fn the_allys_ps2_keyboard_is_not_there() {
        let t = std::env::temp_dir().join(format!("pad-shell-ps2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (class, udev) = (t.join("class"), t.join("udev"));
        let add = |name: &str, dir: &str, dev: &str| {
            let d = t.join(dir);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("dev"), format!("{dev}\n")).unwrap();
            std::fs::create_dir_all(&class).unwrap();
            std::os::unix::fs::symlink(&d, class.join(name)).unwrap();
            std::fs::create_dir_all(&udev).unwrap();
            std::fs::write(udev.join(format!("c{dev}")), "E:ID_INPUT_KEYBOARD=1\n").unwrap();
        };
        add("event1", "devices/platform/i8042/serio0/input/input1/event1", "13:65");
        assert!(typing(&class, &udev, false), "a laptop's own keyboard");
        assert!(!typing(&class, &udev, true), "the Ally has none");
        add("event2", "devices/pci0000:00/usb1/1-2/1-2:1.0/input/input2/event2", "13:66");
        assert!(typing(&class, &udev, true), "one plugged into the Ally");
        let _ = std::fs::remove_dir_all(&t);
        assert!(is_ally("ROG Xbox Ally X RC73XA_RC73XA") && is_ally("ROG Ally X RC72LA_RC72LA"));
        assert!(!is_ally("ROG Strix G16") && !is_ally("G1618-04"));
    }

    #[test]
    fn the_usb_device_of_a_path() {
        let p = "/sys/devices/pci0000:80/0000:80:14.0/usb3/3-7/3-7:1.1/0003:25A7:FA70.0005/input/input12/event12";
        assert_eq!(usb_device(p), Some("/sys/devices/pci0000:80/0000:80:14.0/usb3/3-7"));
        assert_eq!(usb_device("/sys/devices/pci0000:00/usb1/1-2/1-2.4/1-2.4:1.0/input/input5/event5"), Some("/sys/devices/pci0000:00/usb1/1-2/1-2.4"));
        assert_eq!(usb_device("/sys/devices/platform/i8042/serio0/input/input3/event3"), None);
    }
}
