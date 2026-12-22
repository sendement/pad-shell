//! What else the HUD can tell of the machine: clocks, each core, disks,
//! fans, the battery. In a thread of its own (some of these take a while to
//! answer), once a second, and only what is shown now.

use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sensed {
    /// Each thread of the processor: how busy (0..1), MHz.
    pub cores: Vec<(f32, u32)>,
    /// The graphics', MHz: the core, the memory. NVIDIA's are in nvml.rs.
    pub gpu_clock: Option<u32>,
    pub gpu_memory_clock: Option<u32>,
    /// Bytes: the swap in use, the game's own memory.
    pub swap: Option<u64>,
    pub game: Option<u64>,
    /// Bytes a second: read, written.
    pub disk: Option<(f32, f32)>,
    /// Bytes a second: in, out.
    pub net: Option<(f32, f32)>,
    /// Rpm, those that turn.
    pub fans: Vec<u32>,
    pub battery: Option<Battery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Battery {
    /// Into it: more than 0; out of it: less.
    pub watts: f32,
    /// Till it is empty (or full).
    pub minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Want {
    pub items: Vec<&'static str>,
    pub pid: u32,
}

static WANT: Mutex<Option<Want>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();
static LAST: Mutex<Option<Sensed>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What is to be measured from now on; None: nothing.
pub fn want(w: Option<Want>) {
    let mut now = lock(&WANT);
    if *now != w {
        *now = w;
        WAKE.notify_all();
    }
}

pub fn now() -> Sensed {
    lock(&LAST).clone().unwrap_or_default()
}

pub fn spawn() {
    let _ = std::thread::Builder::new().name("hud-sense".into()).spawn(|| {
        let mut m = Meter::default();
        loop {
            let want = {
                let mut w = lock(&WANT);
                while w.is_none() {
                    *lock(&LAST) = None;
                    m = Meter::default();
                    w = WAKE.wait(w).unwrap_or_else(|e| e.into_inner());
                }
                w.clone()
            };
            let Some(want) = want else { continue };
            let s = m.look(&want);
            *lock(&LAST) = Some(s);
            let until = Instant::now() + Duration::from_secs(1);
            let mut w = lock(&WANT);
            // What is wanted anew is measured at once.
            while w.as_ref() == Some(&want) {
                let Some(left) = until.checked_duration_since(Instant::now()) else { break };
                w = WAKE.wait_timeout(w, left).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
    });
}

fn text(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

fn num(p: impl AsRef<Path>) -> Option<f64> {
    text(p).trim().parse().ok()
}

/// Two of a kind counted up: how fast they grow.
#[derive(Default)]
struct Pace(Option<(Instant, u64, u64)>);

impl Pace {
    fn next(&mut self, a: u64, b: u64) -> Option<(f32, f32)> {
        let (t, was_a, was_b) = self.0.replace((Instant::now(), a, b))?;
        let gap = t.elapsed().as_secs_f32();
        (gap > 0.05 && gap < 5.0).then(|| (a.saturating_sub(was_a) as f32 / gap, b.saturating_sub(was_b) as f32 / gap))
    }
}

#[derive(Default)]
struct Meter {
    ticks: Vec<(u64, u64)>,
    disk: Pace,
    net: Pace,
    card: Option<Option<PathBuf>>,
}

impl Meter {
    fn look(&mut self, w: &Want) -> Sensed {
        let any = |ids: &[&str]| ids.iter().any(|i| w.items.contains(i));
        let mut s = Sensed::default();
        if any(&["cores", "cpu_clock"]) {
            let now = each(&text("/proc/stat"));
            let was = std::mem::replace(&mut self.ticks, now.clone());
            s.cores = now
                .iter()
                .enumerate()
                .map(|(i, (busy, all))| {
                    let (b, a) = was.get(i).copied().unwrap_or((*busy, *all));
                    let mhz = num(format!("/sys/devices/system/cpu/cpu{i}/cpufreq/scaling_cur_freq")).unwrap_or(0.0) / 1000.0;
                    (busy.saturating_sub(b) as f32 / all.saturating_sub(a).max(1) as f32, mhz as u32)
                })
                .collect();
        }
        if any(&["gpu_clock"])
            && let Some(d) = self.card.get_or_insert_with(card)
        {
            (s.gpu_clock, s.gpu_memory_clock) = clocks(d);
        }
        if any(&["swap"]) {
            s.swap = swap(&text("/proc/meminfo"));
        }
        if any(&["game"]) {
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
            s.game = text(format!("/proc/{}/statm", w.pid)).split(' ').nth(1).and_then(|p| p.parse::<u64>().ok()).map(|p| p * page);
        }
        if any(&["disk"]) {
            let (r, w) = sectors(&text("/proc/diskstats"), |n| Path::new("/sys/block").join(n).join("device").exists());
            s.disk = self.disk.next(r * 512, w * 512);
        }
        if any(&["net"]) {
            let (i, o) = crate::load::traffic(&text("/proc/net/dev"));
            s.net = self.net.next(i, o);
        }
        if any(&["fans"]) {
            s.fans = fans();
        }
        if any(&["power"]) {
            s.battery = battery(Path::new("/sys/class/power_supply"));
        }
        s
    }
}

/// "cpu0 user nice system idle iowait …" of each: busy, all.
fn each(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .skip(1)
        .take_while(|l| l.starts_with("cpu"))
        .map(|l| {
            let v: Vec<u64> = l.split_whitespace().skip(1).take(8).filter_map(|x| x.parse().ok()).collect();
            let all: u64 = v.iter().sum();
            (all - v.get(3).unwrap_or(&0) - v.get(4).unwrap_or(&0), all)
        })
        .collect()
}

fn swap(info: &str) -> Option<u64> {
    let get = |k: &str| info.lines().find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse::<u64>().ok());
    let all = get("SwapTotal:").filter(|a| *a > 0)?;
    Some(all.saturating_sub(get("SwapFree:")?) * 1024)
}

/// Read and written since the start, of whole disks (not of their parts,
/// nor of what lies on them, as dm-crypt).
fn sectors(stats: &str, disk: impl Fn(&str) -> bool) -> (u64, u64) {
    stats.lines().fold((0, 0), |sum, l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        match (f.get(2), f.get(5).and_then(|v| v.parse::<u64>().ok()), f.get(9).and_then(|v| v.parse::<u64>().ok())) {
            (Some(n), Some(r), Some(w)) if disk(n) => (sum.0 + r, sum.1 + w),
            _ => sum,
        }
    })
}

/// AMD's or Intel's, as the kernel shows it: AMD's first.
fn card() -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir("/sys/class/drm").ok()?.flatten().map(|e| e.path()).filter(|p| p.join("device/vendor").exists() && !p.file_name().is_some_and(|n| n.to_string_lossy().contains('-'))).collect();
    all.sort();
    let of = |v: &str| all.iter().find(|p| text(p.join("device/vendor")).trim() == v).cloned();
    of("0x1002").or_else(|| of("0x8086"))
}

fn clocks(card: &Path) -> (Option<u32>, Option<u32>) {
    // Hz there, MHz here.
    let hw = std::fs::read_dir(card.join("device/hwmon")).ok().and_then(|mut d| d.next()?.ok()).map(|e| e.path());
    let hz = |f: &str| hw.as_ref().and_then(|d| num(d.join(f))).map(|v| (v / 1e6) as u32);
    let core = hz("freq1_input").or_else(|| ["gt/gt0/rps_act_freq_mhz", "device/tile0/gt0/freq0/act_freq"].iter().find_map(|f| num(card.join(f))).map(|v| v as u32));
    (core, hz("freq2_input").or_else(|| starred(&text(card.join("device/pp_dpm_mclk")))))
}

/// "0: 400Mhz\n1: 800Mhz *": the one it is at.
fn starred(levels: &str) -> Option<u32> {
    let l = levels.lines().find(|l| l.trim_end().ends_with('*'))?;
    l.split_once(':')?.1.trim().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

fn fans() -> Vec<u32> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir("/sys/class/hwmon").into_iter().flatten().flatten().map(|e| e.path()).collect();
    dirs.sort();
    let of = |d: &PathBuf| -> Vec<u32> { (1..=4).filter_map(|n| num(d.join(format!("fan{n}_input")))).map(|v| v as u32).filter(|v| *v > 0).collect() };
    // The same ones may be told of twice (acpi_fan): the fullest account.
    dirs.iter().map(of).max_by_key(Vec::len).unwrap_or_default()
}

fn battery(dir: &Path) -> Option<Battery> {
    let d = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|d| text(d.join("type")).trim() == "Battery" && text(d.join("scope")).trim() != "Device")?;
    let get = |f: &str| num(d.join(f)).map(|v| v.abs() / 1e6);
    let volts = get("voltage_now");
    let watts = get("power_now").or_else(|| Some(get("current_now")? * volts?))?;
    let left = |f: &str, f2: &str| get(f).or_else(|| Some(get(f2)? * volts?));
    let (now, full) = (left("energy_now", "charge_now"), left("energy_full", "charge_full"));
    let status = text(d.join("status"));
    let (sign, energy) = match status.trim() {
        "Discharging" => (-1.0, now),
        "Charging" => (1.0, full.zip(now).map(|(f, n)| (f - n).max(0.0))),
        // Held where it is: nothing in, nothing out.
        _ => return Some(Battery::default()),
    };
    let minutes = energy.filter(|_| watts > 0.5).map(|e| (e / watts * 60.0) as u32).filter(|m| *m < 100 * 60);
    Some(Battery { watts: (watts * sign) as f32, minutes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_kernel_says() {
        assert_eq!(each("cpu  9 9 9 9\ncpu0 10 0 20 60 10 0 0 0 0 0\ncpu1 0 0 5 5 0 0 0 0\nintr 5"), [(30, 100), (5, 10)]);
        assert_eq!(swap("SwapCached: 1 kB\nSwapTotal:  100 kB\nSwapFree:  40 kB\n"), Some(60 * 1024));
        assert_eq!(swap("SwapTotal:  0 kB\nSwapFree:  0 kB\n"), None);
        let d = " 259 0 nvme0n1 1 2 300 4 5 6 700 8 0 0 0\n 259 1 nvme0n1p1 1 2 300 4 5 6 700 8 0 0 0\n 252 0 dm-0 1 2 300 4 5 6 700 8 0 0 0\n";
        assert_eq!(sectors(d, |n| n == "nvme0n1"), (300, 700));
        assert_eq!(starred("0: 400Mhz \n1: 1067Mhz *\n2: 1600Mhz \n"), Some(1067));
        assert_eq!(starred(""), None);
    }

    #[test]
    fn a_battery() {
        let dir = std::env::temp_dir().join(format!("pad-shell-bat-{}", std::process::id()));
        let put = |f: &str, v: &str| {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, v).unwrap();
        };
        // A pad's own is not the machine's.
        put("pad/type", "Battery\n");
        put("pad/scope", "Device\n");
        for (f, v) in [("type", "Battery\n"), ("status", "Discharging\n"), ("power_now", "20000000\n"), ("energy_now", "30000000\n"), ("energy_full", "60000000\n")] {
            put(&format!("BAT0/{f}"), v);
        }
        assert_eq!(battery(&dir), Some(Battery { watts: -20.0, minutes: Some(90) }));
        put("BAT0/status", "Charging\n");
        put("BAT0/energy_now", "50000000\n");
        assert_eq!(battery(&dir), Some(Battery { watts: 20.0, minutes: Some(30) }));
        put("BAT0/status", "Not charging\n");
        assert_eq!(battery(&dir), Some(Battery::default()));
        let _ = std::fs::remove_dir_all(dir);
    }
}
