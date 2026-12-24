//! The processor's power limits (TDP), whatever the machine sets them with:
//!
//! 1. the maker's firmware attributes (`asus-armoury`, Lenovo's
//!    `lenovo-wmi-other`), which also tell the allowed range. Their driver
//!    keeps the peaks well above the sustained limit (after waking the
//!    processor runs at the peak for minutes). Below that they go by the
//!    driver before it (`asus-nb-wmi`: the same firmware, without that
//!    least) on a ROG Ally, else by `ryzenadj`, if installed;
//! 2. the Steam Deck's, in the GPU's hwmon;
//! 3. `ryzenadj` on other mobile Ryzens, with a careful range of our own,
//!    as it knows none.
//!
//! Reading the first two needs no rights, changing anything needs root.
//! Nothing here starts by itself: see `pad-shell tdp`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Watts: held for long, for a while (minutes), for moments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub sustained: u32,
    pub slow: u32,
    pub fast: u32,
}

impl Limits {
    fn each(&self) -> [u32; 3] {
        [self.sustained, self.slow, self.fast]
    }
}

/// What each limit may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub min: Limits,
    pub max: Limits,
}

impl Range {
    /// The peaks that go with a sustained limit: in the same part of their
    /// own range, and never below it.
    pub fn with_peaks(&self, sustained: u32) -> Limits {
        let (a, b) = (self.min.sustained, self.max.sustained);
        let w = sustained.clamp(a, b);
        let k = if b > a { (w - a) as f32 / (b - a) as f32 } else { 1.0 };
        let at = |lo: u32, hi: u32| (lo as f32 + hi.saturating_sub(lo) as f32 * k).round() as u32;
        let slow = at(self.min.slow, self.max.slow).max(w);
        let fast = at(self.min.fast, self.max.fast).max(slow);
        Limits { sustained: w, slow, fast }
    }

    /// Is every limit allowed, and no peak below what it is a peak of?
    pub fn allows(&self, l: &Limits) -> bool {
        let (a, b) = (&self.min, &self.max);
        (a.sustained..=b.sustained).contains(&l.sustained)
            && (a.slow..=b.slow).contains(&l.slow)
            && (a.fast..=b.fast).contains(&l.fast)
            && l.sustained <= l.slow
            && l.slow <= l.fast
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    /// The attributes folder, and what sets the peaks below its least.
    Firmware(PathBuf, Option<Peaks>),
    /// The GPU's hwmon folder.
    Deck(PathBuf),
    /// The program.
    RyzenAdj(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Peaks {
    /// The older driver's folder. What it shows is only what was written to
    /// it last, not what holds.
    Wmi(PathBuf),
    RyzenAdj(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Tdp {
    way: Way,
    pub range: Range,
    /// The least that holds with every core busy: below it the processor is
    /// at its lowest frequency already. The ready profiles keep above it.
    pub held: u32,
    root: PathBuf,
}

const ATTRS: [&str; 3] = ["ppt_pl1_spl", "ppt_pl2_sppt", "ppt_pl3_fppt"];
/// The same in the older driver.
const OLD: &str = "sys/devices/platform/asus-nb-wmi";
const OLD_ATTRS: [&str; 3] = ["ppt_pl1_spl", "ppt_pl2_sppt", "ppt_fppt"];
/// The least the older driver takes. An Ally X keeps 5 W with four threads
/// busy, and draws 7 with all sixteen.
const OLD_LEAST: u32 = 5;

fn read(p: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned())
}

fn number(p: impl AsRef<Path>) -> Option<u32> {
    read(p)?.parse().ok()
}

fn three(f: impl Fn(&str) -> Option<u32>) -> Option<Limits> {
    Some(Limits { sustained: f(ATTRS[0])?, slow: f(ATTRS[1])?, fast: f(ATTRS[2])? })
}

/// The way this machine has, the best first.
pub fn find() -> Option<Tdp> {
    find_at(Path::new("/"))
}

/// The same with the system's files under `root`. `ryzenadj` is taken only
/// from where packages or our installer put it (root's): the helper runs it
/// as root.
pub fn find_at(root: &Path) -> Option<Tdp> {
    let adj = ["usr/bin/ryzenadj", "usr/local/lib/pad-shell/ryzenadj"].into_iter().map(|p| root.join(p)).find(|f| f.is_file());
    find_in(root, adj)
}

/// Where the helper notes the peaks set past the firmware's attributes, after
/// how many sleeps and in which profile (both take them away).
const NOTE: &str = "run/pad-shell-power/tdp";
const SLEEPS: &str = "sys/power/suspend_stats/success";
const PROFILE: &str = "sys/firmware/acpi/platform_profile";
/// The firmware carries out what it was told a moment later, over what
/// `ryzenadj` set meanwhile (seen on an Ally X).
const FIRMWARE_TAKES: std::time::Duration = std::time::Duration::from_secs(2);

/// More than any of the limits explains, for a while: they do not hold,
/// whatever the files say.
pub fn beyond(l: &Limits, watts: f32) -> bool {
    watts > l.fast as f32 * 1.15 + 1.5
}

fn find_in(root: &Path, ryzenadj: Option<PathBuf>) -> Option<Tdp> {
    firmware(root, ryzenadj.clone()).or_else(|| deck(root)).or_else(|| {
        let range = ryzen_range(&read(root.join("proc/cpuinfo"))?)?;
        Some(Tdp { way: Way::RyzenAdj(ryzenadj?), range, held: range.min.sustained, root: root.to_owned() })
    })
}

fn firmware(root: &Path, ryzenadj: Option<PathBuf>) -> Option<Tdp> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root.join("sys/class/firmware-attributes"))
        .ok()?
        .flatten()
        .map(|e| e.path().join("attributes"))
        .collect();
    dirs.sort();
    dirs.into_iter().find_map(|d| {
        let mut range = Range {
            min: three(|a| number(d.join(a).join("min_value")))?,
            max: three(|a| number(d.join(a).join("max_value")))?,
        };
        let held = range.min.sustained;
        // Tried on an Ally only: other machines' firmwares may mean it.
        let old = root.join(OLD);
        let ally = d.parent().is_some_and(|p| p.ends_with("asus-armoury"))
            && read(root.join("sys/class/dmi/id/board_name")).is_some_and(|b| b.starts_with("RC7"))
            && OLD_ATTRS.iter().all(|a| old.join(a).exists());
        // Only AMD's: ryzenadj on anything else would do nothing good.
        let amd = || read(root.join("proc/cpuinfo")).is_some_and(|c| c.contains("AuthenticAMD"));
        let peaks = if ally { Some(Peaks::Wmi(old)) } else { ryzenadj.clone().filter(|_| amd()).map(Peaks::RyzenAdj) };
        if peaks.is_some() {
            if ally {
                range.min.sustained = range.min.sustained.min(OLD_LEAST);
            }
            range.min.slow = range.min.sustained;
            range.min.fast = range.min.sustained;
        }
        // Some firmwares have the attributes but nothing in them.
        (range.min.sustained > 0 && range.max.sustained > range.min.sustained)
            .then(|| Tdp { way: Way::Firmware(d, peaks), range, held, root: root.to_owned() })
    })
}

fn deck(root: &Path) -> Option<Tdp> {
    // Graphics cards have the same files with another meaning: only a Deck.
    let product = read(root.join("sys/class/dmi/id/product_name"))?;
    if read(root.join("sys/class/dmi/id/sys_vendor"))? != "Valve" || !matches!(product.as_str(), "Jupiter" | "Galileo") {
        return None;
    }
    let dir = std::fs::read_dir(root.join("sys/class/hwmon"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| read(p.join("name")).as_deref() == Some("amdgpu") && p.join("power1_cap").exists() && p.join("power2_cap").exists())?;
    let all = |w| Limits { sustained: w, slow: w, fast: w };
    Some(Tdp { way: Way::Deck(dir), held: 3, range: Range { min: all(3), max: all(15) }, root: root.to_owned() })
}

/// Careful limits for a mobile Ryzen, by the class in its name; `None` for
/// desktop ones and those we cannot tell.
fn ryzen_range(cpuinfo: &str) -> Option<Range> {
    let field = |k: &str| {
        cpuinfo.lines().find_map(|l| l.split_once(':').filter(|(n, _)| n.trim() == k).map(|(_, v)| v.trim()))
    };
    if field("vendor_id")? != "AuthenticAMD" {
        return None;
    }
    let name = field("model name")?;
    if !name.contains("Ryzen") {
        return None;
    }
    // "AMD Ryzen 7 7840U w/ Radeon 780M Graphics", "AMD Ryzen Z1 Extreme",
    // "AMD Ryzen AI 9 HX 370 w/ …"
    let words: Vec<&str> = name.split(" w/").next()?.split(" with").next()?.split_whitespace().collect();
    // The class letters of a model number: "7840U" → "U".
    let class = |w: &str| {
        let digits = w.chars().take_while(char::is_ascii_digit).count();
        (digits >= 3).then(|| w[digits..].to_owned())
    };
    let handheld = words.iter().any(|w| matches!(*w, "Z1" | "Z2"));
    let (max, peak) = if handheld {
        (30, 35)
    } else if words.contains(&"AI") {
        // 15–54 W by design; the number carries no class.
        (45, 54)
    } else {
        match words.iter().find_map(|w| class(w)).as_deref() {
            Some("U") => (28, 33),
            Some("HS" | "H" | "HX") => (45, 54),
            _ => return None,
        }
    };
    let min = Limits { sustained: 5, slow: 5, fast: 5 };
    Some(Range { min, max: Limits { sustained: max, slow: peak, fast: peak } })
}

/// Limits out of `ryzenadj -i`'s table: "| STAPM LIMIT | 15.000 | … |".
fn ryzenadj_table(text: &str) -> Option<Limits> {
    let get = |name: &str| {
        text.lines().find_map(|l| {
            let mut c = l.split('|').map(str::trim).filter(|c| !c.is_empty());
            (c.next()? == name).then_some(())?;
            c.next()?.parse::<f32>().ok().map(|w| w.round() as u32)
        })
    };
    Some(Limits { sustained: get("STAPM LIMIT")?, slow: get("PPT LIMIT SLOW")?, fast: get("PPT LIMIT FAST")? })
}

fn ryzenadj_args(l: &Limits) -> [String; 3] {
    [
        format!("--stapm-limit={}", l.sustained * 1000),
        format!("--slow-limit={}", l.slow * 1000),
        format!("--fast-limit={}", l.fast * 1000),
    ]
}

impl Tdp {
    pub fn name(&self) -> &'static str {
        match self.way {
            Way::Firmware(_, None) => "firmware attributes",
            Way::Firmware(_, Some(Peaks::Wmi(_))) => "firmware attributes + asus-nb-wmi",
            Way::Firmware(_, Some(Peaks::RyzenAdj(_))) => "firmware attributes + ryzenadj",
            Way::Deck(_) => "Steam Deck",
            Way::RyzenAdj(_) => "ryzenadj",
        }
    }

    /// The limits now. `ryzenadj` tells them only to root.
    pub fn now(&self) -> Option<Limits> {
        match &self.way {
            Way::Firmware(d, peaks) => {
                let fw = three(|a| number(d.join(a).join("current_value")))?;
                // What was set past it, while the firmware shows what it was
                // given of it and neither a sleep nor a profile came since.
                let noted = peaks.as_ref().and_then(|_| {
                    let (l, sleeps, profile) = serde_json::from_str::<(Limits, u64, String)>(&read(self.root.join(NOTE))?).ok()?;
                    (sleeps == self.sleeps()? && profile == self.profile() && self.firmwares(&l) == fw).then_some(l)
                });
                Some(noted.unwrap_or(fw))
            }
            Way::Deck(d) => {
                let w = |f: &str| read(d.join(f))?.parse::<u64>().ok().map(|u| (u / 1_000_000) as u32);
                let slow = w("power1_cap")?;
                Some(Limits { sustained: slow, slow, fast: w("power2_cap")? })
            }
            Way::RyzenAdj(p) => {
                let out = Command::new(p).arg("-i").output().ok()?;
                ryzenadj_table(&String::from_utf8_lossy(&out.stdout))
            }
        }
    }

    /// The same, only where files tell it: to ask often.
    pub fn told(&self) -> Option<Limits> {
        if matches!(self.way, Way::RyzenAdj(_)) { None } else { self.now() }
    }

    /// What the maker sets by itself (it may differ plugged in and not).
    pub fn usual(&self) -> Option<Limits> {
        match &self.way {
            Way::Firmware(d, _) => three(|a| number(d.join(a).join("default_value"))),
            Way::Deck(_) => Some(self.range.max),
            Way::RyzenAdj(_) => None,
        }
    }

    /// Set them (root). Nothing outside the range is ever written.
    pub fn set(&self, l: Limits) -> Result<()> {
        if !self.range.allows(&l) {
            bail!("{l:?} is outside {:?}", self.range);
        }
        match &self.way {
            Way::Firmware(d, peaks) => {
                let note = self.root.join(NOTE);
                let _ = std::fs::remove_file(&note);
                // The attributes get what they allow, the other way the rest.
                let fw = self.firmwares(&l);
                // The order keeps a peak from being below what it is a peak
                // of: raising from the top down, lowering from below.
                let mut order = [2, 1, 0];
                if self.now().is_some_and(|n| n.sustained > l.sustained) {
                    order.reverse();
                }
                let write = |f: PathBuf, w: u32| std::fs::write(&f, w.to_string()).with_context(|| f.display().to_string());
                for i in order {
                    write(d.join(ATTRS[i]).join("current_value"), fw.each()[i])?;
                }
                if let Some(p) = peaks
                    && fw != l
                {
                    match p {
                        Peaks::Wmi(old) => {
                            for i in 0..3 {
                                write(old.join(OLD_ATTRS[i]), l.each()[i])?;
                            }
                        }
                        Peaks::RyzenAdj(p) => {
                            if self.root == Path::new("/") {
                                std::thread::sleep(FIRMWARE_TAKES);
                            }
                            ryzenadj(p, &l)?;
                        }
                    }
                    if let Some(sleeps) = self.sleeps() {
                        let _ = std::fs::create_dir_all(note.parent().expect("a folder"));
                        std::fs::write(&note, serde_json::to_string(&(l, sleeps, self.profile()))?).context("note")?;
                        // The shell reads it to know what holds.
                        std::fs::set_permissions(&note, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
                    }
                }
            }
            Way::Deck(d) => {
                for (f, w) in [("power1_cap", l.slow), ("power2_cap", l.fast)] {
                    let f = d.join(f);
                    std::fs::write(&f, (w as u64 * 1_000_000).to_string()).with_context(|| f.display().to_string())?;
                }
            }
            Way::RyzenAdj(p) => ryzenadj(p, &l)?,
        }
        Ok(())
    }

    /// What of `l` the attributes take: nothing lower than their own least.
    fn firmwares(&self, l: &Limits) -> Limits {
        let Way::Firmware(d, _) = &self.way else { return *l };
        let least = three(|a| number(d.join(a).join("min_value"))).unwrap_or(self.range.min);
        Limits { sustained: l.sustained.max(least.sustained), slow: l.slow.max(least.slow), fast: l.fast.max(least.fast) }
    }

    fn profile(&self) -> String {
        read(self.root.join(PROFILE)).unwrap_or_default()
    }

    fn sleeps(&self) -> Option<u64> {
        read(self.root.join(SLEEPS))?.parse().ok()
    }
}

fn ryzenadj(p: &Path, l: &Limits) -> Result<()> {
    let out = Command::new(p).args(ryzenadj_args(l)).output().with_context(|| p.display().to_string())?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        bail!("ryzenadj: {}", e.trim().lines().last().unwrap_or("failed"));
    }
    Ok(())
}

/// `pad-shell tdp`: what there is; `pad-shell tdp <watts>` (root): set it.
pub fn command(watts: Option<&str>) -> Result<()> {
    let t = find().context("no known way to set the power limits here")?;
    println!("{}: {:?}", t.name(), t.range);
    if let Some(w) = watts {
        let w: u32 = w.parse().context("watts")?;
        if !(t.range.min.sustained..=t.range.max.sustained).contains(&w) {
            bail!("{w} W is outside {}..{}", t.range.min.sustained, t.range.max.sustained);
        }
        t.set(t.range.with_peaks(w))?;
    }
    println!("now: {:?}", t.now());
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub struct Fake(pub PathBuf);

    impl Fake {
        pub fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("pad-shell-power-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            Fake(d)
        }
        pub fn file(&self, path: &str, text: &str) {
            let p = self.0.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        fn cpu(&self, name: &str) {
            self.file("proc/cpuinfo", &format!("vendor_id\t: AuthenticAMD\nmodel name\t: {name}\n"));
        }
        pub fn text(&self, path: &str) -> String {
            std::fs::read_to_string(self.0.join(path)).unwrap()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const ASUS: &str = "sys/class/firmware-attributes/asus-armoury/attributes";

    pub fn asus(f: &Fake) {
        for (a, lo, hi, now) in [("ppt_pl1_spl", 7, 35, 17), ("ppt_pl2_sppt", 14, 45, 21), ("ppt_pl3_fppt", 19, 55, 26)] {
            f.file(&format!("{ASUS}/{a}/min_value"), &lo.to_string());
            f.file(&format!("{ASUS}/{a}/max_value"), &hi.to_string());
            f.file(&format!("{ASUS}/{a}/current_value"), &now.to_string());
        }
    }

    #[test]
    fn the_makers_way_comes_first() {
        let f = Fake::new("asus");
        asus(&f);
        f.cpu("AMD Ryzen Z1 Extreme");
        let t = find_in(&f.0, Some("/usr/bin/ryzenadj".into())).unwrap();
        assert_eq!(t.name(), "firmware attributes + ryzenadj");
        assert_eq!(t.now(), Some(Limits { sustained: 17, slow: 21, fast: 26 }));
        t.set(t.range.with_peaks(35)).unwrap();
        assert_eq!(t.now(), Some(Limits { sustained: 35, slow: 45, fast: 55 }));
    }

    #[test]
    fn ryzenadj_takes_the_peaks_below_the_firmwares() {
        let f = Fake::new("asus-adj");
        asus(&f);
        f.cpu("AMD Ryzen Z2 Extreme");
        f.file(SLEEPS, "3");
        // A stand-in that notes what it was asked.
        let adj = f.0.join("ryzenadj");
        f.file("ryzenadj", &format!("#!/bin/sh\necho \"$@\" > {}/asked\n", f.0.display()));
        std::fs::set_permissions(&adj, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let t = find_in(&f.0, Some(adj)).unwrap();
        assert_eq!(t.name(), "firmware attributes + ryzenadj");
        let low = t.range.with_peaks(7);
        assert_eq!(low, Limits { sustained: 7, slow: 7, fast: 7 });
        t.set(low).unwrap();
        assert_eq!(f.text(&format!("{ASUS}/ppt_pl2_sppt/current_value")), "14");
        assert_eq!(f.text("asked").trim(), "--stapm-limit=7000 --slow-limit=7000 --fast-limit=7000");
        assert_eq!(t.now(), Some(low));
        // A sleep since: the firmware's again, so it is set anew.
        f.file(SLEEPS, "4");
        assert_eq!(t.now(), Some(Limits { sustained: 7, slow: 14, fast: 19 }));
        // Within the firmware's own range: no ryzenadj.
        std::fs::remove_file(f.0.join("asked")).unwrap();
        t.set(t.range.with_peaks(35)).unwrap();
        assert!(!f.0.join("asked").exists());
        assert_eq!(t.now(), Some(Limits { sustained: 35, slow: 45, fast: 55 }));
        // Not on Intel.
        f.file("proc/cpuinfo", "vendor_id\t: GenuineIntel\n");
        assert_eq!(find_in(&f.0, Some(f.0.join("ryzenadj"))).unwrap().name(), "firmware attributes");
    }

    #[test]
    fn an_allys_peaks_go_by_the_older_driver() {
        let f = Fake::new("ally");
        asus(&f);
        f.cpu("AMD Ryzen AI Z2 Extreme");
        f.file(SLEEPS, "3");
        f.file(PROFILE, "balanced");
        for a in OLD_ATTRS {
            f.file(&format!("{OLD}/{a}"), "5");
        }
        let adj = || Some(PathBuf::from("/nowhere/ryzenadj"));
        // Another Asus: not tried there.
        f.file("sys/class/dmi/id/board_name", "GA403UV");
        assert_eq!(find_in(&f.0, None).unwrap().name(), "firmware attributes");
        f.file("sys/class/dmi/id/board_name", "RC73XA");
        let t = find_in(&f.0, adj()).unwrap();
        assert_eq!(t.name(), "firmware attributes + asus-nb-wmi");
        let low = Limits { sustained: 7, slow: 7, fast: 7 };
        t.set(low).unwrap();
        assert_eq!(f.text(&format!("{ASUS}/ppt_pl3_fppt/current_value")), "19");
        for a in OLD_ATTRS {
            assert_eq!(f.text(&format!("{OLD}/{a}")), "7");
        }
        assert_eq!(t.now(), Some(low));
        // Lower than the attributes go.
        assert_eq!((t.range.min.sustained, t.held), (5, 7));
        let five = Limits { sustained: 5, slow: 5, fast: 5 };
        t.set(five).unwrap();
        assert_eq!((f.text(&format!("{ASUS}/ppt_pl1_spl/current_value")), f.text(&format!("{OLD}/ppt_pl1_spl"))), ("7".into(), "5".into()));
        assert_eq!((t.now(), t.told()), (Some(five), Some(five)));
        assert!(t.set(Limits { sustained: 4, slow: 5, fast: 5 }).is_err());
        t.set(low).unwrap();
        // A profile sets limits of its own.
        f.file(PROFILE, "performance");
        assert_eq!(t.now(), Some(Limits { sustained: 7, slow: 14, fast: 19 }));
    }

    #[test]
    fn a_draw_the_limits_do_not_explain() {
        let l = Limits { sustained: 7, slow: 7, fast: 7 };
        assert!(!beyond(&l, 7.5) && !beyond(&l, 9.4) && beyond(&l, 13.0));
        assert!(!beyond(&Limits { sustained: 7, slow: 14, fast: 19 }, 19.4));
    }

    #[test]
    fn nothing_out_of_range_is_written() {
        let f = Fake::new("range");
        asus(&f);
        let t = find_in(&f.0, None).unwrap();
        assert!(t.set(Limits { sustained: 60, slow: 60, fast: 60 }).is_err());
        assert!(t.set(Limits { sustained: 30, slow: 20, fast: 40 }).is_err());
        assert_eq!(f.text(&format!("{ASUS}/ppt_pl1_spl/current_value")), "17");
    }

    #[test]
    fn only_a_deck_is_a_deck() {
        let f = Fake::new("deck");
        for (n, v) in [("name", "amdgpu"), ("power1_cap", "15000000"), ("power2_cap", "15000000")] {
            f.file(&format!("sys/class/hwmon/hwmon4/{n}"), v);
        }
        f.file("sys/class/dmi/id/sys_vendor", "ASUS");
        f.file("sys/class/dmi/id/product_name", "Desktop with a graphics card");
        assert!(find_in(&f.0, None).is_none());
        f.file("sys/class/dmi/id/sys_vendor", "Valve");
        f.file("sys/class/dmi/id/product_name", "Galileo");
        let t = find_in(&f.0, None).unwrap();
        assert_eq!(t.name(), "Steam Deck");
        t.set(t.range.with_peaks(8)).unwrap();
        assert_eq!(f.text("sys/class/hwmon/hwmon4/power1_cap"), "8000000");
    }

    #[test]
    fn ryzenadj_for_other_mobile_ryzens() {
        let f = Fake::new("adj");
        f.cpu("AMD Ryzen 7 7840U w/ Radeon 780M Graphics");
        // Not installed: no way.
        assert!(find_in(&f.0, None).is_none());
        let t = find_in(&f.0, Some("/usr/bin/ryzenadj".into())).unwrap();
        assert_eq!((t.name(), t.range.max.sustained), ("ryzenadj", 28));
        // Desktop and Intel ones are left alone.
        f.cpu("AMD Ryzen 7 7800X3D 8-Core Processor");
        assert!(find_in(&f.0, Some("/usr/bin/ryzenadj".into())).is_none());
        f.file("proc/cpuinfo", "vendor_id\t: GenuineIntel\nmodel name\t: Intel(R) Core(TM) Ultra 9 275HX\n");
        assert!(find_in(&f.0, Some("/usr/bin/ryzenadj".into())).is_none());
    }

    #[test]
    fn ryzen_classes() {
        let max = |n: &str| ryzen_range(&format!("vendor_id : AuthenticAMD\nmodel name : {n}\n")).map(|r| r.max.sustained);
        assert_eq!(max("AMD Ryzen 5 5600H with Radeon Graphics"), Some(45));
        assert_eq!(max("AMD Ryzen 9 8945HS w/ Radeon 780M Graphics"), Some(45));
        assert_eq!(max("AMD Ryzen AI 9 HX 370 w/ Radeon 890M"), Some(45));
        assert_eq!(max("AMD Ryzen Z2 Go"), Some(30));
        assert_eq!(max("AMD Ryzen 7 5700G with Radeon Graphics"), None);
        assert_eq!(max("AMD EPYC 7543 32-Core Processor"), None);
    }

    #[test]
    fn ryzenadj_talk() {
        let table = "CPU Family: Phoenix Point\n|        Name         |   Value   |     Parameter      |\n\
                     | STAPM LIMIT         |    15.000 | stapm-limit        |\n| STAPM VALUE         |     3.211 |                    |\n\
                     | PPT LIMIT FAST      |    25.000 | fast-limit         |\n| PPT LIMIT SLOW      |    20.000 | slow-limit         |\n";
        let l = ryzenadj_table(table).unwrap();
        assert_eq!(l, Limits { sustained: 15, slow: 20, fast: 25 });
        assert_eq!(ryzenadj_args(&l), ["--stapm-limit=15000", "--slow-limit=20000", "--fast-limit=25000"]);
    }
}
