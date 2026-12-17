//! The machine's power settings: what they are, and changing them.
//!
//! Shared by the shell, which only reads, and the root helper (`helper/`),
//! which does what a `Change` asks. A `Change` names no files and no
//! commands: only these settings, every value checked against the limits
//! the machine itself tells before anything is written.

use crate::power::{self, Limits, Range};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What to change; the rest stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tdp: Option<Limits>,
    /// The processor above its base frequency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boost: Option<bool>,
    /// The highest processor frequency, % of each core's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u32>,
    /// The highest graphics frequency, MHz.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<u32>,
    /// Charge the battery up to, %.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge: Option<u32>,
}

impl Change {
    pub fn empty(&self) -> bool {
        *self == Change::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// Plugged in.
    pub ac: bool,
    /// How the limits are set, their range, and what they are now.
    pub way: Option<&'static str>,
    pub range: Option<Range>,
    pub tdp: Option<Limits>,
    /// The maker's own, where it tells.
    pub usual: Option<Limits>,
    pub boost: Option<bool>,
    pub cpu: Option<u32>,
    /// Now, and the range.
    pub gpu: Option<(u32, u32, u32)>,
    pub charge: Option<u32>,
}

pub const CPU: (u32, u32) = (30, 100);
pub const CHARGE: (u32, u32) = (50, 100);

fn read(p: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned())
}

fn write(p: &Path, v: &str) -> Result<()> {
    std::fs::write(p, v).with_context(|| format!("{} = {v}", p.display()))
}

fn dirs(p: PathBuf) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

fn supplies(root: &Path, kind: &str) -> Vec<PathBuf> {
    let all = dirs(root.join("sys/class/power_supply"));
    // A pad's or a headset's battery is not the machine's.
    all.into_iter()
        .filter(|d| read(d.join("type")).as_deref() == Some(kind) && read(d.join("scope")).as_deref() != Some("Device"))
        .collect()
}

pub fn plugged_in(root: &Path) -> bool {
    let online = |k: &str| supplies(root, k).iter().any(|d| read(d.join("online")).as_deref() == Some("1"));
    // No battery: a desktop.
    online("Mains") || online("USB") || supplies(root, "Battery").is_empty()
}

fn charge_file(root: &Path) -> Option<PathBuf> {
    supplies(root, "Battery").into_iter().map(|d| d.join("charge_control_end_threshold")).find(|f| f.exists())
}

fn boost_file(root: &Path) -> PathBuf {
    root.join("sys/devices/system/cpu/cpufreq/boost")
}

/// Some kernels have one for each core besides; the power profiles use those.
fn core_boosts(root: &Path) -> Vec<PathBuf> {
    policies(root).into_iter().map(|d| d.join("boost")).filter(|f| f.exists()).collect()
}

/// Off for all at once: then no core's own can be changed.
pub fn boost_locked(root: &Path) -> bool {
    read(boost_file(root)).as_deref() == Some("0") && !core_boosts(root).is_empty()
}

fn policies(root: &Path) -> Vec<PathBuf> {
    let all = dirs(root.join("sys/devices/system/cpu/cpufreq"));
    all.into_iter().filter(|d| d.join("scaling_max_freq").exists()).collect()
}

/// Lowest and highest frequency a core has, kHz.
fn core_range(p: &Path) -> Option<(u64, u64)> {
    let n = |f: &str| read(p.join(f))?.parse::<u64>().ok();
    let (lo, hi) = (n("cpuinfo_min_freq")?, n("cpuinfo_max_freq")?);
    (lo > 0 && hi > lo).then_some((lo, hi))
}

/// The graphics' clock table: its folder, the highest now, the range.
fn gpu(root: &Path) -> Option<(PathBuf, u32, u32, u32)> {
    dirs(root.join("sys/class/drm")).into_iter().map(|d| d.join("device")).find_map(|d| {
        let (now, lo, hi) = clocks(&read(d.join("pp_od_clk_voltage"))?)?;
        d.join("power_dpm_force_performance_level").exists().then_some((d, now, lo, hi))
    })
}

/// "OD_SCLK: / 0: 600Mhz / 1: 2900Mhz / OD_RANGE: / SCLK: 600Mhz 2900Mhz"
fn clocks(table: &str) -> Option<(u32, u32, u32)> {
    let mhz = |w: &str| w.to_lowercase().strip_suffix("mhz")?.parse::<u32>().ok();
    let mut part = "";
    let (mut now, mut range) = (None, None);
    for l in table.lines().map(str::trim) {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            [p] => part = p,
            ["1:", v] if part == "OD_SCLK:" => now = mhz(v),
            ["SCLK:", a, b] if part == "OD_RANGE:" => range = mhz(a).zip(mhz(b)),
            _ => {}
        }
    }
    let (lo, hi) = range.filter(|(a, b)| a < b)?;
    Some((now?, lo, hi))
}

pub fn state(root: &Path) -> State {
    let t = power::find_at(root);
    let cpu = policies(root).first().and_then(|p| {
        let (_, hi) = core_range(p)?;
        let now = read(p.join("scaling_max_freq"))?.parse::<u64>().ok()?;
        Some(((now * 100 + hi / 2) / hi).min(100) as u32)
    });
    State {
        ac: plugged_in(root),
        way: t.as_ref().map(|t| t.name()),
        range: t.as_ref().map(|t| t.range),
        tdp: t.as_ref().and_then(|t| t.now()),
        usual: t.as_ref().and_then(|t| t.usual()),
        boost: read(boost_file(root)).map(|b| b == "1" && core_boosts(root).iter().all(|f| read(f).as_deref() == Some("1"))),
        cpu,
        gpu: gpu(root).map(|g| (g.1, g.2, g.3)),
        charge: charge_file(root).and_then(|f| read(f)?.parse().ok()),
    }
}

/// Is all of it here and allowed? Nothing is written if not.
fn check(root: &Path, c: &Change) -> Result<()> {
    let within = |what: &str, v: u32, (lo, hi): (u32, u32)| {
        if (lo..=hi).contains(&v) { Ok(()) } else { bail!("{what}: {v} is outside {lo}..{hi}") }
    };
    if let Some(l) = &c.tdp {
        let t = power::find_at(root).context("no known way to set the power limits here")?;
        if !t.range.allows(l) {
            bail!("{l:?} is outside {:?}", t.range);
        }
    }
    if c.boost.is_some() && !boost_file(root).exists() {
        bail!("boost cannot be switched here");
    }
    if let Some(p) = c.cpu {
        within("cpu", p, CPU)?;
        if policies(root).is_empty() {
            bail!("no processor frequencies here");
        }
    }
    if let Some(m) = c.gpu {
        let g = gpu(root).context("no graphics frequencies here")?;
        within("gpu", m, (g.2, g.3))?;
    }
    if let Some(p) = c.charge {
        within("charge", p, CHARGE)?;
        charge_file(root).context("no charge limit here")?;
    }
    Ok(())
}

/// Do it (root). All of it is checked first; then each is tried, and what
/// went wrong is told together.
pub fn apply(root: &Path, c: &Change) -> Result<()> {
    check(root, c)?;
    let mut bad: Vec<String> = Vec::new();
    let mut note = |r: Result<()>| {
        if let Err(e) = r {
            bad.push(format!("{e:#}"));
        }
    };
    if let Some(l) = c.tdp {
        note(power::find_at(root).context("gone").and_then(|t| t.set(l)));
    }
    if let Some(b) = c.boost {
        let v = if b { "1" } else { "0" };
        let cores = core_boosts(root);
        // Off for all at once, power-profiles-daemon could not change its
        // profile any more: core by core where that can be.
        if b || cores.is_empty() {
            note(write(&boost_file(root), v));
        }
        for f in cores {
            if read(&f).as_deref() != Some(v) {
                note(write(&f, v));
            }
        }
    }
    if let Some(pct) = c.cpu {
        // After boost: it moves the highest frequency.
        for p in policies(root) {
            if let Some((lo, hi)) = core_range(&p) {
                let f = if pct >= 100 { hi } else { (hi * pct as u64 / 100).max(lo) };
                note(write(&p.join("scaling_max_freq"), &f.to_string()));
            }
        }
    }
    if let Some(m) = c.gpu
        && let Some((d, _, _, hi)) = gpu(root)
    {
        let (level, table) = (d.join("power_dpm_force_performance_level"), d.join("pp_od_clk_voltage"));
        if m >= hi {
            // All of it: back to the driver's own ways.
            note(write(&table, "r\n").and_then(|_| write(&table, "c\n")).and_then(|_| write(&level, "auto")));
        } else {
            note(write(&level, "manual").and_then(|_| write(&table, &format!("s 1 {m}\n"))).and_then(|_| write(&table, "c\n")));
        }
    }
    if let (Some(p), Some(f)) = (c.charge, charge_file(root)) {
        note(write(&f, &p.to_string()));
    }
    if bad.is_empty() { Ok(()) } else { bail!("{}", bad.join("; ")) }
}

/// One line asked of the helper, one answered: a `Change` in, {"ok": true}
/// or {"error": "…"} out.
#[allow(dead_code)] // the helper's
pub fn answer(root: &Path, line: &str) -> String {
    let done = serde_json::from_str::<Change>(line).context("not a change").and_then(|c| apply(root, &c));
    match done {
        Ok(()) => serde_json::json!({ "ok": true }),
        Err(e) => serde_json::json!({ "error": format!("{e:#}") }),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::tests::{Fake, asus};

    const GPU: &str = "sys/class/drm/card1/device";
    const BAT: &str = "sys/class/power_supply/BAT0";

    fn ally(name: &str) -> Fake {
        let f = Fake::new(name);
        asus(&f);
        f.file("sys/class/power_supply/AC0/type", "Mains\n");
        f.file("sys/class/power_supply/AC0/online", "0\n");
        f.file(&format!("{BAT}/type"), "Battery\n");
        f.file(&format!("{BAT}/charge_control_end_threshold"), "100\n");
        f.file("sys/devices/system/cpu/cpufreq/boost", "1\n");
        for (p, hi) in [("policy0", "5000000"), ("policy3", "3300000")] {
            for (n, v) in [("cpuinfo_min_freq", "600000"), ("cpuinfo_max_freq", hi), ("scaling_max_freq", hi)] {
                f.file(&format!("sys/devices/system/cpu/cpufreq/{p}/{n}"), v);
            }
        }
        f.file(&format!("{GPU}/power_dpm_force_performance_level"), "auto\n");
        f.file(
            &format!("{GPU}/pp_od_clk_voltage"),
            "OD_SCLK:\n0:        600Mhz\n1:       2900Mhz\nOD_RANGE:\nSCLK:     600Mhz       2900Mhz\n",
        );
        f
    }

    #[test]
    fn reads_the_machine() {
        let f = ally("state");
        let s = state(&f.0);
        assert!(!s.ac);
        assert_eq!(s.tdp.map(|t| t.sustained), Some(17));
        assert_eq!((s.boost, s.cpu, s.gpu, s.charge), (Some(true), Some(100), Some((2900, 600, 2900)), Some(100)));
        f.file("sys/class/power_supply/AC0/online", "1\n");
        assert!(state(&f.0).ac);
    }

    #[test]
    fn changes_what_is_asked() {
        let f = ally("apply");
        let a = answer(&f.0, r#"{"tdp":{"sustained":20,"slow":25,"fast":30},"boost":false,"cpu":50,"charge":80}"#);
        assert_eq!(a, r#"{"ok":true}"#);
        let s = state(&f.0);
        assert_eq!(s.tdp, Some(Limits { sustained: 20, slow: 25, fast: 30 }));
        assert_eq!((s.boost, s.cpu, s.charge), (Some(false), Some(50), Some(80)));
        // Each core by its own highest.
        assert_eq!(f.text("sys/devices/system/cpu/cpufreq/policy3/scaling_max_freq"), "1650000");
        assert_eq!(f.text(&format!("{GPU}/power_dpm_force_performance_level")), "auto\n");
        apply(&f.0, &Change { gpu: Some(1800), ..Change::default() }).unwrap();
        assert_eq!(f.text(&format!("{GPU}/power_dpm_force_performance_level")), "manual");
    }

    #[test]
    fn boost_of_each_core() {
        let f = ally("cores");
        let core = "sys/devices/system/cpu/cpufreq/policy3/boost";
        f.file(core, "0\n");
        assert_eq!(state(&f.0).boost, Some(false));
        apply(&f.0, &Change { boost: Some(true), ..Change::default() }).unwrap();
        assert_eq!((f.text(core).as_str(), state(&f.0).boost), ("1", Some(true)));
        apply(&f.0, &Change { boost: Some(false), ..Change::default() }).unwrap();
        assert_eq!((f.text(core).as_str(), state(&f.0).boost), ("0", Some(false)));
        assert!(!boost_locked(&f.0));
        f.file("sys/devices/system/cpu/cpufreq/boost", "0\n");
        assert!(boost_locked(&f.0));
    }

    #[test]
    fn one_bad_value_and_nothing_is_written() {
        let f = ally("refuse");
        for bad in [
            r#"{"tdp":{"sustained":20,"slow":25,"fast":30},"charge":5}"#,
            r#"{"boost":false,"tdp":{"sustained":90,"slow":90,"fast":90}}"#,
            r#"{"boost":false,"gpu":9000}"#,
            r#"{"boost":false,"cpu":1}"#,
            r#"{"boost":false,"file":"/etc/passwd"}"#,
            r#"{"boost":false,"cpu":-5}"#,
            "rm -rf /",
            "",
        ] {
            assert!(answer(&f.0, bad).contains("error"), "{bad}");
        }
        assert_eq!(f.text("sys/devices/system/cpu/cpufreq/boost"), "1\n");
        assert_eq!(state(&f.0).tdp.map(|t| t.sustained), Some(17));
    }

    #[test]
    fn a_machine_without_any_of_it() {
        let f = Fake::new("bare");
        f.file("proc/cpuinfo", "vendor_id\t: GenuineIntel\n");
        let s = state(&f.0);
        assert!(s.ac && s.range.is_none() && s.gpu.is_none() && s.charge.is_none());
        assert!(answer(&f.0, r#"{"boost":true}"#).contains("error"));
        assert_eq!(answer(&f.0, "{}"), r#"{"ok":true}"#);
    }
}
