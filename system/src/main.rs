//! The part of pad-shell that sets up compressed memory (zram) and disk
//! compression (btrfs). Run as root by pkexec, so each time it asks for the
//! password; it does its work and leaves.
//!
//!   pad-shell-system apply [zram=off|zram=<% of memory>:<algorithm>]
//!                          [compress=no|lzo|zstd:<1..15>]
//!                          [usbcheck=on|off]
//!   pad-shell-system reset
//!
//! It owns three files and changes no others (not fstab: a mistake there
//! leaves a machine that does not start): a zram-generator drop-in, and a
//! unit that sets the disk's compression on every start, and a udev rule in
//! the place of the one that checks (fsck) USB disks as they are plugged in.

use std::path::Path;
use std::process::{Command, exit};

type Res<T> = Result<T, String>;

const ZRAM: &str = "/etc/systemd/zram-generator.conf.d/90-pad-shell.conf";
const UNIT: &str = "/etc/systemd/system/pad-shell-compress.service";
const UNIT_NAME: &str = "pad-shell-compress.service";
const GENERATOR: &str = "/usr/lib/systemd/system-generators/zram-generator";
const SWAP: &str = "dev-zram0.swap";
const SETUP: &str = "systemd-zram-setup@zram0.service";
/// The handhelds' package mounts what is plugged in, and checks it first:
/// hours on a big hard disk. A file of the same name in /etc is read
/// instead of it.
const PLUGGED: &str = "/usr/lib/udev/rules.d/99-holo-automount.rules";
const PLUGGED_OURS: &str = "/etc/udev/rules.d/99-holo-automount.rules";
/// Our file's first line: one without it is the user's own.
const OURS: &str = "# Written by pad-shell (settings, \"Memory and disk\").";
/// Memory to be left over when what is in zram comes back into it, KiB.
const SPARE: u64 = 512 * 1024;

#[derive(Debug, Clone, PartialEq)]
enum Zram {
    Off,
    On(u32, String),
}

fn zram(v: &str) -> Res<Zram> {
    if v == "off" {
        return Ok(Zram::Off);
    }
    let bad = || format!("zram={v}: not a size and an algorithm");
    let (size, algo) = v.split_once(':').ok_or_else(bad)?;
    let size: u32 = size.parse().map_err(|_| bad())?;
    if !(10..=300).contains(&size) || !["zstd", "lz4", "lzo-rle"].contains(&algo) {
        return Err(bad());
    }
    Ok(Zram::On(size, algo.to_owned()))
}

fn compress(v: &str) -> Res<String> {
    let level = v.strip_prefix("zstd:").and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=15).contains(n));
    match (v, level) {
        ("no" | "lzo", _) => Ok(v.to_owned()),
        // As the number is written, no "+3" or "03".
        (_, Some(n)) => Ok(format!("zstd:{n}")),
        _ => Err(format!("compress={v}: not known")),
    }
}

fn zram_conf(z: &Zram) -> String {
    let body = match z {
        Zram::Off => "zram-size = 0\n".to_owned(),
        Zram::On(size, algo) => format!("zram-size = ram * {size} / 100\ncompression-algorithm = {algo}\n"),
    };
    format!("# Written by pad-shell (settings, \"Memory and disk\").\n[zram0]\n{body}")
}

fn unit(opt: &str, at: &str) -> String {
    format!(
        "# Written by pad-shell (settings, \"Memory and disk\").\n[Unit]\nDescription=Disk compression chosen in pad-shell\nAfter=local-fs.target systemd-remount-fs.service\n\n[Service]\nType=oneshot\nExecStart=/usr/bin/mount -o remount,compress={opt} {at}\n\n[Install]\nWantedBy=multi-user.target\n"
    )
}

/// The btrfs the system is on, else the one with the homes.
fn btrfs(mountinfo: &str) -> Option<&'static str> {
    let is = |at: &str| {
        mountinfo.lines().any(|l| {
            let Some((a, b)) = l.split_once(" - ") else { return false };
            a.split(' ').nth(4) == Some(at) && b.starts_with("btrfs ")
        })
    };
    ["/", "/home"].into_iter().find(|at| is(at))
}

fn kib(text: &str, key: &str) -> u64 {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}

/// Is there room for what is in the swap now?
fn fits(meminfo: &str) -> bool {
    let used = kib(meminfo, "SwapTotal").saturating_sub(kib(meminfo, "SwapFree"));
    kib(meminfo, "MemAvailable") > used + SPARE
}

fn run(cmd: &str, args: &[&str]) -> Res<()> {
    let out = Command::new(cmd).args(args).env_clear().env("LC_ALL", "C").output().map_err(|e| format!("{cmd}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
}

fn systemctl(args: &[&str]) -> Res<()> {
    run("/usr/bin/systemctl", args)
}

/// Whole or not at all; `None` takes it away.
fn put(path: &str, text: Option<&str>) -> Res<()> {
    let say = |e: std::io::Error| format!("{path}: {e}");
    let Some(text) = text else {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(say(e)),
            _ => Ok(()),
        };
    };
    if let Some(dir) = Path::new(path).parent() {
        std::fs::create_dir_all(dir).map_err(say)?;
    }
    let new = format!("{path}.new");
    std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, path)).map_err(say)
}

/// The zram as the files say: now if there is room, else from the next
/// start. True when it is done already.
fn set_zram(text: Option<&str>) -> Res<bool> {
    let was = std::fs::read_to_string(ZRAM).ok();
    if was.as_deref() == text {
        return Ok(true);
    }
    if !Path::new(GENERATOR).exists() {
        return Err("zram-generator is not installed".into());
    }
    put(ZRAM, text)?;
    if !fits(&std::fs::read_to_string("/proc/meminfo").unwrap_or_default()) {
        systemctl(&["daemon-reload"])?;
        return Ok(false);
    }
    let again = || -> Res<()> {
        // Not there when it was off: no matter.
        let _ = systemctl(&["stop", SWAP]);
        let _ = systemctl(&["stop", SETUP]);
        if std::fs::read_to_string("/proc/swaps").is_ok_and(|s| s.contains("/dev/zram0")) {
            return Err("the old zram would not go".into());
        }
        systemctl(&["daemon-reload"])?;
        // With no zram wanted the generator makes no such unit.
        if Path::new("/run/systemd/generator").join(SWAP).exists() { systemctl(&["start", SWAP]) } else { Ok(()) }
    };
    if let Err(e) = again() {
        put(ZRAM, was.as_deref())?;
        let back = again().err().map(|b| format!("; putting it back: {b}")).unwrap_or_default();
        return Err(format!("{e}{back}"));
    }
    Ok(true)
}

fn set_compress(opt: Option<&str>) -> Res<()> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string())?;
    let at = btrfs(&info).ok_or("no btrfs here")?;
    let Some(opt) = opt else {
        if Path::new(UNIT).exists() {
            systemctl(&["disable", UNIT_NAME])?;
            put(UNIT, None)?;
            systemctl(&["daemon-reload"])?;
            // Back to what fstab says.
            run("/usr/bin/mount", &["-o", "remount", at])?;
        }
        return Ok(());
    };
    // First see that the kernel takes it.
    run("/usr/bin/mount", &["-o", &format!("remount,compress={opt}"), at])?;
    put(UNIT, Some(&unit(opt, at)))?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT_NAME])
}

/// The package's rule with USB disks passed over; SD cards as they were.
fn no_usb(rule: &str) -> Res<String> {
    let end = "holo_automount_end";
    if !rule.lines().any(|l| l.trim() == format!("LABEL=\"{end}\"")) {
        return Err(format!("{PLUGGED}: not the rule known here"));
    }
    Ok(format!("{OURS}\n# USB disks are not checked and mounted as they are plugged in.\nKERNEL==\"sd*\", GOTO=\"{end}\"\n\n{rule}"))
}

fn set_usbcheck(on: bool) -> Res<()> {
    let there = std::fs::read_to_string(PLUGGED_OURS).ok();
    if there.as_ref().is_some_and(|t| !t.starts_with(OURS)) {
        return Err(format!("{PLUGGED_OURS} is not ours, left as it is"));
    }
    if on && there.is_none() {
        return Ok(());
    }
    let text = if on { None } else { Some(no_usb(&std::fs::read_to_string(PLUGGED).map_err(|e| format!("{PLUGGED}: {e}"))?)?) };
    put(PLUGGED_OURS, text.as_deref())?;
    run("/usr/bin/udevadm", &["control", "--reload"])
}

fn work(args: &[String]) -> Res<bool> {
    match args.split_first() {
        Some((a, [])) if a == "reset" => {
            // Each on its own: one gone wrong does not keep the other.
            let u = if Path::new(PLUGGED_OURS).exists() { set_usbcheck(true) } else { Ok(()) };
            let (z, c) = (set_zram(None), set_compress(None));
            let z = z?;
            c?;
            u?;
            Ok(z)
        }
        Some((a, rest)) if a == "apply" && !rest.is_empty() => {
            // All of it is read before any of it is done.
            let (mut z, mut c, mut u) = (None, None, None);
            for r in rest {
                match r.split_once('=') {
                    Some(("zram", v)) => z = Some(zram(v)?),
                    Some(("compress", v)) => c = Some(compress(v)?),
                    Some(("usbcheck", v @ ("on" | "off"))) => u = Some(v == "on"),
                    _ => return Err(format!("{r}: not known")),
                }
            }
            if let Some(u) = u {
                set_usbcheck(u)?;
            }
            if let Some(c) = c {
                set_compress(Some(&c))?;
            }
            z.map_or(Ok(true), |z| set_zram(Some(&zram_conf(&z))))
        }
        _ => Err("apply [zram=…] [compress=…] [usbcheck=…] | reset".into()),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match work(&args) {
        Ok(true) => println!("done"),
        Ok(false) => println!("later"),
        Err(e) => {
            eprintln!("{e}");
            exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_known() {
        assert_eq!(zram("off"), Ok(Zram::Off));
        assert_eq!(zram("150:lz4"), Ok(Zram::On(150, "lz4".into())));
        for v in ["", "on", "100", "0:zstd", "1000:zstd", "100:zstd\n[x]", "100:842", "-5:lz4"] {
            assert!(zram(v).is_err(), "{v:?}");
        }
        assert_eq!(compress("zstd:3").as_deref(), Ok("zstd:3"));
        assert_eq!(compress("zstd:+3").as_deref(), Ok("zstd:3"));
        for v in ["", "zstd", "zstd:0", "zstd:16", "lzo,ro", "zstd:3 /boot", "yes"] {
            assert!(compress(v).is_err(), "{v:?}");
        }
        for a in [&[][..], &["apply"], &["apply", "swap=1"], &["reset", "x"], &["zram=off"], &["apply", "usbcheck=no"]] {
            assert!(work(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).is_err(), "{a:?}");
        }
    }

    #[test]
    fn usb_disks_passed_over() {
        let rule = "KERNEL!=\"mmcblk*|sd*\", GOTO=\"holo_automount_end\"\nRUN+=\"x\"\nLABEL=\"holo_automount_end\"\n";
        let t = no_usb(rule).unwrap();
        assert!(t.starts_with(OURS) && t.ends_with(rule));
        assert!(t.find("KERNEL==\"sd*\", GOTO=\"holo_automount_end\"\n").unwrap() < t.find("KERNEL!=").unwrap());
        // Another rule under this name: a GOTO to nowhere would be ignored.
        assert!(no_usb("RUN+=\"x\"\n").is_err());
    }

    #[test]
    fn the_files() {
        assert!(zram_conf(&Zram::Off).ends_with("[zram0]\nzram-size = 0\n"));
        assert!(zram_conf(&Zram::On(50, "zstd".into())).ends_with("[zram0]\nzram-size = ram * 50 / 100\ncompression-algorithm = zstd\n"));
        assert!(unit("zstd:3", "/").contains("ExecStart=/usr/bin/mount -o remount,compress=zstd:3 /\n"));
    }

    #[test]
    fn what_the_kernel_says() {
        let m = "43 1 0:37 /@ / rw shared:1 - ext4 /dev/a rw\n44 43 0:38 /@home /home rw - btrfs /dev/b rw,compress=lzo\n";
        assert_eq!(btrfs(m), Some("/home"));
        assert_eq!(btrfs(&m.replace("ext4", "btrfs")), Some("/"));
        assert_eq!(btrfs("1 2 0:1 / /mnt rw - btrfs /dev/b rw"), None);
        let mem = |free: u64| format!("MemAvailable: 3000000 kB\nSwapTotal: 9000000 kB\nSwapFree: {free} kB\n");
        assert!(fits(&mem(8_000_000)) && !fits(&mem(6_200_000)));
    }
}
