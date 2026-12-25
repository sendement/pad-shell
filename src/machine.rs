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
    /// Two threads on a core, where it has them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smt: Option<bool>,
    /// Cores on or off, and how fast each may go.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cores: Option<Vec<CoreWant>>,
    /// The highest graphics frequency, MHz.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<u32>,
    /// Charge the battery up to, %.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge: Option<u32>,
    /// Fan curves; one with no points gives that fan back to the firmware.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fans: Option<Vec<FanCurve>>,
    /// A USB controller that died (on waking, with the pad on it): its PCI
    /// address. Unbound and bound again, and only if nothing is on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revive: Option<String>,
    /// The colour round the ROG Ally's sticks, where its LED does not take
    /// one (see `lights_node`): red, green, blue as bright as they are to be.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lights: Option<[u8; 3]>,
}

/// The device the ROG Ally's stick lights listen on. From 7.4 on the kernel
/// takes no more than 255 for a part of an LED's colour, and her driver has
/// the whole colour in one: it all came out blue.
pub fn lights_node(root: &Path) -> Option<PathBuf> {
    let pad = |d: &PathBuf| d.file_name().is_some_and(|n| ["0003:0B05:1B4C.", "0003:0B05:1ABE."].iter().any(|p| n.to_string_lossy().starts_with(p)));
    let d = dirs(root.join("sys/bus/hid/devices")).into_iter().filter(pad).find(|d| d.join("leds/ally:rgb:joystick_rings").exists())?;
    let node = dirs(d.join("hidraw")).into_iter().next()?;
    Some(root.join("dev").join(node.file_name()?))
}

/// As her driver sends it: one colour for each of the four lights.
fn lights_report([r, g, b]: [u8; 3]) -> [u8; 16] {
    let mut m = [0; 16];
    m[..4].copy_from_slice(&[0x5a, 0xd1, 0x08, 0x0c]);
    for l in m[4..].chunks_mut(3) {
        l.copy_from_slice(&[r, g, b]);
    }
    m
}

fn send_lights(node: &Path, c: [u8; 3]) -> Result<()> {
    use std::os::fd::AsRawFd;
    let mut m = lights_report(c);
    let f = std::fs::OpenOptions::new().read(true).write(true).open(node).with_context(|| node.display().to_string())?;
    // HIDIOCSFEATURE(len) = _IOC(_IOC_WRITE | _IOC_READ, 'H', 6, len)
    let ask = (3 << 30) | ((m.len() as libc::c_ulong) << 16) | (0x48 << 8) | 6;
    // SAFETY: the kernel reads m.len() bytes of m, which outlives the call.
    if unsafe { libc::ioctl(f.as_raw_fd(), ask as _, m.as_mut_ptr()) } < 0 {
        return Err(std::io::Error::last_os_error()).context("the lights");
    }
    Ok(())
}

/// What a core is to do; `cpu` is its first thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreWant {
    pub cpu: u32,
    pub on: bool,
    /// No faster than this; the core's own highest: no limit.
    pub mhz: u32,
}

/// A core as it is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Core {
    /// Its threads, as the system numbers them; the first one names it.
    pub threads: Vec<u32>,
    pub min: u32,
    pub max: u32,
}

/// A core as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreNow {
    pub core: Core,
    pub on: bool,
    /// Its limit, MHz; 0: its threads have different ones.
    pub mhz: u32,
    /// The highest it can have now: lower than its own without boost.
    pub top: u32,
}

impl CoreNow {
    pub fn cpu(&self) -> u32 {
        self.core.threads[0]
    }

    /// Is it as wanted?
    pub fn is(&self, w: &CoreWant) -> bool {
        self.on == w.on && (!w.on || self.mhz.abs_diff(w.mhz.min(self.top)) <= 1)
    }
}

/// At least so many stay on.
pub const CORES_LEAST: usize = 2;
const CPUS: &str = "sys/devices/system/cpu";
/// The cores as they were when all were on: the system tells nothing of one
/// that is off.
const CORES: &str = "run/pad-shell-power/cores";

/// "0-2,8" as numbers.
fn list(s: &str) -> Vec<u32> {
    s.split(',')
        .filter_map(|p| {
            let (a, b) = p.trim().split_once('-').unwrap_or((p.trim(), p.trim()));
            Some(a.parse::<u32>().ok()?..=b.parse::<u32>().ok()?.min(4096))
        })
        .flatten()
        .collect()
}

/// The cores that are on.
fn cores_seen(root: &Path) -> Vec<Core> {
    let cpus = root.join(CPUS);
    let online = list(&read(cpus.join("online")).unwrap_or_default());
    let one = |c: &u32| {
        let d = cpus.join(format!("cpu{c}"));
        let threads = list(&read(d.join("topology/thread_siblings_list"))?);
        let p = cpus.join(format!("cpufreq/policy{c}"));
        let mhz = |f: &str| read(p.join(f))?.parse::<u32>().ok().map(|k| k / 1000);
        // `cpuinfo_max_freq` is lower while boost is off.
        let max = mhz("amd_pstate_max_freq").or_else(|| mhz("cpuinfo_max_freq"))?;
        (threads.first() == Some(c)).then_some(Core { threads, min: mhz("cpuinfo_min_freq")?, max })
    };
    online.iter().filter_map(one).filter(|c| c.min > 0 && c.max > c.min).collect()
}

/// All of them, the ones that are off too if it is known how they were.
fn all_cores(root: &Path) -> Vec<Core> {
    let seen = cores_seen(root);
    let of = |f: &str| read(root.join(CPUS).join(f));
    if of("online") == of("present") {
        return seen;
    }
    let noted: Option<Vec<Core>> = read(root.join(CORES)).and_then(|t| serde_json::from_str(&t).ok());
    noted.filter(|n| n.len() >= seen.len() && n.iter().all(|c| !c.threads.is_empty())).unwrap_or(seen)
}

fn cpu_on(root: &Path, cpu: u32) -> bool {
    // The first one often has no switch: always on.
    read(root.join(CPUS).join(format!("cpu{cpu}/online"))).is_none_or(|v| v == "1")
}

pub fn cores(root: &Path) -> Vec<CoreNow> {
    let khz = |cpu: u32, f: &str| read(root.join(CPUS).join(format!("cpufreq/policy{cpu}/{f}")))?.parse::<u32>().ok();
    all_cores(root)
        .into_iter()
        .map(|core| {
            let on = cpu_on(root, core.threads[0]);
            let mut all = core.threads.iter().filter(|c| cpu_on(root, **c)).filter_map(|c| khz(*c, "scaling_max_freq"));
            let first = all.next().unwrap_or(0);
            let mhz = if all.all(|k| k == first) { first / 1000 } else { 0 };
            let top = khz(core.threads[0], "cpuinfo_max_freq").map_or(core.max, |k| k / 1000);
            CoreNow { core, on, mhz, top }
        })
        .collect()
}

/// On or off; `None`: the processor has no second threads, or they cannot
/// be switched.
pub fn smt(root: &Path) -> Option<bool> {
    match read(root.join(CPUS).join("smt/control"))?.as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

fn check_cores(root: &Path, want: &[CoreWant]) -> Result<()> {
    let now = cores(root);
    for w in want {
        let c = now.iter().find(|c| c.cpu() == w.cpu).with_context(|| format!("no core {} here", w.cpu))?;
        if !(c.core.min..=c.core.max).contains(&w.mhz) {
            bail!("core {}: {} MHz is outside {}..{}", w.cpu, w.mhz, c.core.min, c.core.max);
        }
        if !w.on && !root.join(CPUS).join(format!("cpu{}/online", w.cpu)).exists() {
            bail!("core {} is always on", w.cpu);
        }
    }
    let on = now.iter().filter(|c| want.iter().rfind(|w| w.cpu == c.cpu()).map_or(c.on, |w| w.on)).count();
    if on < CORES_LEAST.min(now.len()) {
        bail!("at least {CORES_LEAST} cores stay on");
    }
    Ok(())
}

fn apply_cores(root: &Path, c: &Change, note: &mut impl FnMut(Result<()>)) {
    let cpus = root.join(CPUS);
    let all = all_cores(root);
    let of = |f: &str| read(cpus.join(f));
    if of("online") == of("present")
        && let (Some(d), Ok(t)) = (root.join(CORES).parent(), serde_json::to_string(&all))
    {
        // For when some are off; the shell reads it too.
        let f = root.join(CORES);
        let _ = std::fs::create_dir_all(d);
        note(write(&f, &t).and_then(|()| Ok(std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o644))?)));
    }
    let switch = |cpu: u32, on: bool| -> Result<()> {
        if cpu_on(root, cpu) == on { Ok(()) } else { write(&cpus.join(format!("cpu{cpu}/online")), if on { "1" } else { "0" }) }
    };
    if let Some(on) = c.smt {
        note(write(&cpus.join("smt/control"), if on { "on" } else { "off" }));
    }
    let threads = smt(root) != Some(false);
    let want = c.cores.as_deref().unwrap_or_default();
    // On first: some always are.
    for on in [true, false] {
        for core in &all {
            let first = core.threads[0];
            let is = want.iter().rfind(|w| w.cpu == first).map_or_else(|| cpu_on(root, first), |w| w.on);
            if is == on {
                for (i, t) in core.threads.iter().enumerate() {
                    // The second ones go by the switch of them all.
                    if i == 0 || !on || threads {
                        note(switch(*t, on));
                    }
                }
            }
        }
    }
    for w in want.iter().filter(|w| w.on) {
        let Some(core) = all.iter().find(|k| k.threads[0] == w.cpu) else { continue };
        for t in core.threads.iter().filter(|t| cpu_on(root, **t)) {
            let p = cpus.join(format!("cpufreq/policy{t}"));
            // All of it: to the last kHz.
            let whole = || ["amd_pstate_max_freq", "cpuinfo_max_freq"].iter().find_map(|f| read(p.join(f)));
            let khz = if w.mhz >= core.max { whole() } else { None }.unwrap_or_else(|| (w.mhz as u64 * 1000).to_string());
            note(write(&p.join("scaling_max_freq"), &khz));
        }
    }
}

/// The kernel's thermal guard keeps the highest frequency there was when it
/// last looked: without boost then, it holds the processor to its base
/// frequency after boost is on again. Told anew what it says already (no
/// slowing down), it looks again.
fn thermal_looks_again(root: &Path) {
    for d in dirs(root.join("sys/class/thermal")) {
        let f = d.join("cur_state");
        if read(d.join("type")).as_deref() == Some("Processor") && read(&f).as_deref() == Some("0") {
            let _ = std::fs::write(&f, "0");
        }
    }
}

/// A PCI address as the kernel writes it: 0000:66:00.0.
fn pci_address(a: &str) -> bool {
    let b = a.as_bytes();
    let hex = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_hexdigit);
    b.len() == 12 && hex(0..4) && b[4] == b':' && hex(5..7) && b[7] == b':' && hex(8..10) && b[10] == b'.' && (b'0'..=b'7').contains(&b[11])
}

/// A USB controller (xhci) with no device on any of its buses: dead, or
/// empty. `None`: no such controller.
pub fn usb_empty(root: &Path, addr: &str) -> Option<bool> {
    if !pci_address(addr) {
        return None;
    }
    let dev = root.join("sys/bus/pci/devices").join(addr);
    let driver = std::fs::read_link(dev.join("driver")).ok()?;
    if driver.file_name()? != "xhci_hcd" {
        return None;
    }
    let buses: Vec<PathBuf> = dirs(dev.clone()).into_iter().filter(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("usb"))).collect();
    // Devices on a bus are "1-4", "1-4.2": a dash in the name.
    let on = |bus: &PathBuf| dirs(bus.clone()).iter().any(|d| d.file_name().is_some_and(|n| n.to_string_lossy().contains('-') && !n.to_string_lossy().contains(':')));
    Some(!buses.iter().any(on))
}

/// A fan's curve: its number (as the kernel counts, from 1) and points
/// "at this many °C, this much of its speed (%)".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanCurve {
    pub fan: u8,
    pub points: Vec<[u8; 2]>,
}

/// Points a curve has in the hardware (ASUS: 8).
pub const FAN_POINTS: usize = 8;
/// The hottest point may not have the fan slower than this, %.
pub const FAN_HOT_LEAST: u8 = 20;
pub const FAN_TEMPS: (u8, u8) = (20, 105);

/// The firmware's own fan curves (asus-wmi), each fan's files.
pub fn fan_curves(root: &Path) -> Option<PathBuf> {
    dirs(root.join("sys/class/hwmon")).into_iter().find(|d| read(d.join("name")).as_deref() == Some("asus_custom_fan_curve"))
}

/// The fans that have a curve: 1, 2, …
pub fn curve_fans(dir: &Path) -> Vec<u8> {
    (1..=3).filter(|n| dir.join(format!("pwm{n}_auto_point1_temp")).exists()).collect()
}

/// A curve as the hardware has it: always eight points, the last one
/// repeated; speed out of 255.
pub fn hw_points(points: &[[u8; 2]]) -> Vec<[u8; 2]> {
    let last = points.last().copied().unwrap_or([FAN_TEMPS.1, 100]);
    (0..FAN_POINTS)
        .map(|i| {
            let [t, p] = points.get(i).copied().unwrap_or(last);
            [t, ((p.min(100) as u32 * 255 + 50) / 100) as u8]
        })
        .collect()
}

/// What the hardware has: on (a curve of ours), and its points.
pub fn fan_now(dir: &Path, fan: u8) -> (bool, Vec<[u8; 2]>) {
    let n = |k: String| read(dir.join(k)).and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
    let on = read(dir.join(format!("pwm{fan}_enable"))).as_deref() == Some("1");
    let points = (1..=FAN_POINTS).map(|i| [n(format!("pwm{fan}_auto_point{i}_temp")), n(format!("pwm{fan}_auto_point{i}_pwm"))]).collect();
    (on, points)
}

fn check_fan(root: &Path, c: &FanCurve) -> Result<()> {
    let dir = fan_curves(root).context("no fan curves here")?;
    if !curve_fans(&dir).contains(&c.fan) {
        bail!("no fan {} here", c.fan);
    }
    if c.points.is_empty() {
        return Ok(());
    }
    if !(2..=FAN_POINTS).contains(&c.points.len()) {
        bail!("a curve has 2 to {FAN_POINTS} points");
    }
    for w in c.points.windows(2) {
        if w[1][0] < w[0][0] || w[1][1] < w[0][1] {
            bail!("a curve may not go down: {:?}", c.points);
        }
    }
    let (lo, hi) = FAN_TEMPS;
    if c.points.iter().any(|p| !(lo..=hi).contains(&p[0]) || p[1] > 100) {
        bail!("points are at {lo}..{hi} °C and 0..100 %");
    }
    if c.points.last().is_some_and(|p| p[1] < FAN_HOT_LEAST) {
        bail!("the fan would hardly turn when hot: at least {FAN_HOT_LEAST} % at the last point");
    }
    Ok(())
}

fn apply_fan(root: &Path, c: &FanCurve) -> Result<()> {
    let dir = fan_curves(root).context("gone")?;
    let f = |k: &str| dir.join(format!("pwm{}_{k}", c.fan));
    if c.points.is_empty() {
        return write(&f("enable"), "2");
    }
    for (i, [t, p]) in hw_points(&c.points).into_iter().enumerate() {
        write(&f(&format!("auto_point{}_temp", i + 1)), &t.to_string())?;
        write(&f(&format!("auto_point{}_pwm", i + 1)), &p.to_string())?;
    }
    // Written points leave it off till it is turned on, and checked.
    write(&f("enable"), "1")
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
    /// The least that holds with every core busy, W.
    pub held: Option<u32>,
    pub tdp: Option<Limits>,
    /// The maker's own, where it tells.
    pub usual: Option<Limits>,
    pub boost: Option<bool>,
    pub cpu: Option<u32>,
    pub smt: Option<bool>,
    /// None: it is not known how they are.
    pub cores: Vec<CoreNow>,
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
    // A core that is off keeps its files, but they cannot be read.
    all.into_iter().filter(|d| read(d.join("scaling_max_freq")).is_some()).collect()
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
        held: t.as_ref().map(|t| t.held),
        tdp: t.as_ref().and_then(|t| t.now()),
        usual: t.as_ref().and_then(|t| t.usual()),
        boost: read(boost_file(root)).map(|b| b == "1" && core_boosts(root).iter().all(|f| read(f).as_deref() == Some("1"))),
        cpu,
        smt: smt(root),
        cores: cores(root),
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
    if c.smt.is_some() && smt(root).is_none() {
        bail!("threads cannot be switched here");
    }
    check_cores(root, c.cores.as_deref().unwrap_or_default())?;
    if let Some(m) = c.gpu {
        let g = gpu(root).context("no graphics frequencies here")?;
        within("gpu", m, (g.2, g.3))?;
    }
    if let Some(p) = c.charge {
        within("charge", p, CHARGE)?;
        charge_file(root).context("no charge limit here")?;
    }
    for f in c.fans.iter().flatten() {
        check_fan(root, f)?;
    }
    if let Some(a) = &c.revive {
        match usb_empty(root, a) {
            None => bail!("{a}: not a USB controller"),
            Some(false) => bail!("{a}: devices are on it, it is alive"),
            Some(true) => {}
        }
    }
    if c.lights.is_some() {
        lights_node(root).context("no such lights here")?;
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
    if c.boost == Some(true) || c.cpu.is_some() || c.cores.is_some() {
        thermal_looks_again(root);
    }
    if c.smt.is_some() || c.cores.is_some() {
        apply_cores(root, c, &mut note);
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
    for f in c.fans.iter().flatten() {
        note(apply_fan(root, f));
    }
    if let Some(a) = &c.revive {
        let d = root.join("sys/bus/pci/drivers/xhci_hcd");
        note(write(&d.join("unbind"), a).and_then(|()| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            write(&d.join("bind"), a)
        }));
    }
    if let (Some(l), Some(n)) = (c.lights, lights_node(root)) {
        note(send_lights(&n, l));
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

    /// Two fast cores and one slow, two threads each.
    fn with_cores(f: &Fake) {
        let c = |n: &str| format!("{CPUS}/{n}");
        for (n, v) in [("present", "0-5"), ("online", "0-5"), ("smt/control", "on")] {
            f.file(&c(n), v);
        }
        for t in 0..6 {
            let hi = if t % 3 == 2 { "3324676" } else { "5090910" };
            f.file(&c(&format!("cpu{t}/topology/thread_siblings_list")), &format!("{},{}", t % 3, t % 3 + 3));
            if t > 0 {
                f.file(&c(&format!("cpu{t}/online")), "1");
            }
            for (n, v) in [("cpuinfo_min_freq", "623377"), ("cpuinfo_max_freq", hi), ("amd_pstate_max_freq", hi), ("scaling_max_freq", hi)] {
                f.file(&c(&format!("cpufreq/policy{t}/{n}")), v);
            }
        }
    }

    #[test]
    fn stick_lights() {
        assert_eq!(lights_report([1, 2, 3]), [0x5a, 0xd1, 8, 12, 1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3]);
        let f = Fake::new("lights");
        let c = Change { lights: Some([1, 2, 3]), ..Change::default() };
        assert!(apply(&f.0, &c).unwrap_err().to_string().contains("no such lights"));
        f.file("sys/bus/hid/devices/0003:0B05:1B4C.0002/hidraw/hidraw1/dev", "");
        f.file("sys/bus/hid/devices/0003:0B05:1B4C.0003/hidraw/hidraw4/dev", "");
        f.file("sys/bus/hid/devices/0003:0B05:1B4C.0003/leds/ally:rgb:joystick_rings/brightness", "0");
        assert_eq!(lights_node(&f.0), Some(f.0.join("dev/hidraw4")));
    }

    #[test]
    fn cores_off_and_slower() {
        let f = ally("cores-off");
        with_cores(&f);
        let c = |n: &str| f.text(&format!("{CPUS}/{n}")).trim().to_owned();
        let now = cores(&f.0);
        assert_eq!(now.iter().map(|c| (c.cpu(), c.on, c.mhz, c.core.max)).collect::<Vec<_>>(), [(0, true, 5090, 5090), (1, true, 5090, 5090), (2, true, 3324, 3324)]);
        let w = |cpu, on, mhz| CoreWant { cpu, on, mhz };
        let ask = |v: &[CoreWant]| apply(&f.0, &Change { cores: Some(v.to_vec()), ..Change::default() });
        // The first one, too few, no such core, no such speed.
        for bad in [&[w(0, false, 5090)][..], &[w(1, false, 5090), w(2, false, 3324)], &[w(3, false, 5090)], &[w(1, true, 100)], &[w(2, true, 5000)]] {
            assert!(ask(bad).is_err(), "{bad:?}");
        }
        assert_eq!(c("cpu1/online"), "1");
        ask(&[w(0, true, 2000), w(1, false, 5090), w(2, true, 3324)]).unwrap();
        assert_eq!((c("cpu1/online"), c("cpu4/online"), c("cpu2/online"), c("cpu5/online")), ("0".into(), "0".into(), "1".into(), "1".into()));
        assert_eq!((c("cpufreq/policy0/scaling_max_freq"), c("cpufreq/policy3/scaling_max_freq"), c("cpufreq/policy2/scaling_max_freq")), ("2000000".into(), "2000000".into(), "3324676".into()));
        // The system forgets what a core that is off was: it was noted.
        f.file(&format!("{CPUS}/online"), "0,2-3,5");
        std::fs::remove_dir_all(f.0.join(format!("{CPUS}/cpu1/topology"))).unwrap();
        let now = cores(&f.0);
        assert_eq!((now.len(), now[1].on, now[1].core.threads.clone()), (3, false, vec![1, 4]));
        assert!(now[0].is(&w(0, true, 2000)) && now[1].is(&w(1, false, 5090)) && !now[1].is(&w(1, true, 5090)));
        // One thread each: the second ones are left to the switch of them all.
        f.file(&format!("{CPUS}/cpu3/online"), "0");
        f.file(&format!("{CPUS}/cpu5/online"), "0");
        apply(&f.0, &Change { smt: Some(false), cores: Some(vec![w(1, true, 5090)]), ..Change::default() }).unwrap();
        assert_eq!((c("smt/control"), c("cpu1/online"), c("cpu4/online"), c("cpu3/online")), ("off".into(), "1".into(), "0".into(), "0".into()));
        f.file(&format!("{CPUS}/smt/control"), "notsupported");
        assert!(apply(&f.0, &Change { smt: Some(true), ..Change::default() }).is_err());
    }

    #[test]
    fn a_limit_above_what_boost_leaves_is_kept() {
        let c = |mhz, top| CoreNow { core: Core { threads: vec![0], min: 623, max: 5090 }, on: true, mhz, top };
        let whole = CoreWant { cpu: 0, on: true, mhz: 5090 };
        // Without boost it cannot have more; with it, it is held back.
        assert!(c(2000, 2000).is(&whole) && !c(2000, 5090).is(&whole));
        assert_eq!(list("0-2,8,10-11"), [0, 1, 2, 8, 10, 11]);
        assert!(list("").is_empty() && list("x-3").is_empty());
    }

    #[test]
    fn only_a_dead_usb_controller() {
        let root = std::env::temp_dir().join(format!("pad-shell-usb-{}", std::process::id()));
        let drv = root.join("sys/bus/pci/drivers");
        let dev = |a: &str| root.join("sys/bus/pci/devices").join(a);
        for (a, d) in [("0000:66:00.0", "xhci_hcd"), ("0000:64:00.0", "amdgpu")] {
            std::fs::create_dir_all(dev(a).join("usb1/1-0:1.0")).unwrap();
            std::fs::create_dir_all(drv.join(d)).unwrap();
            std::os::unix::fs::symlink(drv.join(d), dev(a).join("driver")).unwrap();
        }
        for f in ["unbind", "bind"] {
            std::fs::write(drv.join("xhci_hcd").join(f), "").unwrap();
        }
        let revive = |a: &str| Change { revive: Some(a.into()), ..Change::default() };
        assert_eq!(usb_empty(&root, "0000:66:00.0"), Some(true));
        for bad in ["0000:64:00.0", "0000:99:00.0", "../../x", "0000:66:00.0\n"] {
            assert!(apply(&root, &revive(bad)).is_err(), "{bad}");
        }
        std::fs::create_dir_all(dev("0000:66:00.0").join("usb1/1-4")).unwrap();
        assert!(apply(&root, &revive("0000:66:00.0")).is_err());
        std::fs::remove_dir(dev("0000:66:00.0").join("usb1/1-4")).unwrap();
        apply(&root, &revive("0000:66:00.0")).unwrap();
        assert_eq!(std::fs::read_to_string(drv.join("xhci_hcd/bind")).unwrap(), "0000:66:00.0");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fan_curves_checked_and_written() {
        let root = std::env::temp_dir().join(format!("pad-shell-fans-{}", std::process::id()));
        let d = root.join("sys/class/hwmon/hwmon8");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("name"), "asus_custom_fan_curve\n").unwrap();
        for f in 1..=2 {
            std::fs::write(d.join(format!("pwm{f}_enable")), "2").unwrap();
            for i in 1..=8 {
                for k in ["temp", "pwm"] {
                    std::fs::write(d.join(format!("pwm{f}_auto_point{i}_{k}")), "0").unwrap();
                }
            }
        }
        assert_eq!(curve_fans(&d), [1, 2]);
        let curve = |fan, points: &[[u8; 2]]| Change { fans: Some(vec![FanCurve { fan, points: points.to_vec() }]), ..Change::default() };
        let good = [[40, 0], [60, 30], [80, 100]];
        for bad in [curve(3, &good), curve(1, &[[40, 50], [60, 30]]), curve(1, &[[60, 0], [40, 30]]), curve(1, &[[40, 0], [90, 10]]),
            curve(1, &[[40, 0]]), curve(1, &[[10, 0], [90, 50]]), curve(1, &[[40, 0], [90, 150]])] {
            assert!(apply(&root, &bad).is_err(), "{bad:?}");
        }
        apply(&root, &curve(1, &good)).unwrap();
        let (on, pts) = fan_now(&d, 1);
        assert!(on);
        assert_eq!(pts, [[40, 0], [60, 77], [80, 255], [80, 255], [80, 255], [80, 255], [80, 255], [80, 255]]);
        assert_eq!(pts, hw_points(&good));
        assert!(!fan_now(&d, 2).0);
        apply(&root, &curve(1, &[])).unwrap();
        assert!(!fan_now(&d, 1).0);
        // The old helper said no to it.
        assert!(serde_json::from_str::<Change>(r#"{"fanz":[]}"#).is_err());
        let _ = std::fs::remove_dir_all(&root);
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
