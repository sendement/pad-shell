//! What the machine is busy with, for the panel: measured once a second,
//! and only while the panel is open.

use crate::settings::{Kind, Line};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

pub const PAGE: &str = "load";
/// Seconds on a graph.
pub const KEPT: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Watch {
    No,
    /// For the graphs to have a past.
    Light,
    /// The page itself: the programs too.
    Full,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch::No);
static WAKE: Condvar = Condvar::new();
static STATE: Mutex<State> = Mutex::new(State::new());
type Ear = Box<dyn Fn() + Send>;
static EAR: Mutex<Option<Ear>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, Default)]
pub struct Now {
    pub cpu: f32,
    pub cpu_temp: Option<f32>,
    /// None: no such card.
    pub gpu: Option<f32>,
    pub gpu_temp: Option<f32>,
    /// Bytes: used, all.
    pub ram: (u64, u64),
    pub vram: (u64, u64),
    pub watts: Option<u32>,
    /// Bytes a second: in, out.
    net: (f32, f32),
}

struct State {
    past: VecDeque<Now>,
    /// Name, share of the whole machine in %, bytes.
    top: Vec<(String, f32, u64)>,
}

impl State {
    const fn new() -> State {
        State { past: VecDeque::new(), top: Vec::new() }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A card of the dock's wants the graphs too (src/cards.rs).
static CARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn card(on: bool) {
    if CARD.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
        let _w = lock(&WATCH);
        WAKE.notify_all();
    }
}

/// The HUD over a game (src/hud.rs) shows them.
static HUD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn hud(on: bool) {
    if HUD.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
        let _w = lock(&WATCH);
        WAKE.notify_all();
    }
}

/// As last measured, a second ago at most.
pub fn now() -> Option<Now> {
    lock(&STATE).past.back().copied()
}

/// As the panel asks, or lightly for a card or the HUD.
fn want(w: Watch) -> Watch {
    let asked = |a: &std::sync::atomic::AtomicBool| a.load(std::sync::atomic::Ordering::Relaxed);
    if w == Watch::No && (asked(&CARD) || asked(&HUD)) { Watch::Light } else { w }
}

pub fn watch(w: Watch) {
    let mut now = lock(&WATCH);
    if *now != w {
        *now = w;
        WAKE.notify_all();
    }
}

pub fn hear(f: impl Fn() + Send + 'static) {
    *lock(&EAR) = Some(Box::new(f));
}

pub fn spawn() {
    let _ = std::thread::Builder::new().name("load".into()).spawn(|| {
        let mut m = Meter::default();
        loop {
            let full = {
                let mut w = lock(&WATCH);
                while want(*w) == Watch::No {
                    w = WAKE.wait(w).unwrap_or_else(|e| e.into_inner());
                }
                *w == Watch::Full
            };
            m.look(full);
            if full && let Some(f) = &*lock(&EAR) {
                f();
            }
            let until = Instant::now() + Duration::from_secs(1);
            let mut w = lock(&WATCH);
            // Come to the page: the programs at once.
            while want(*w) != Watch::No && (*w == Watch::Full) == full {
                let Some(left) = until.checked_duration_since(Instant::now()) else { break };
                w = WAKE.wait_timeout(w, left).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
    });
}

#[derive(Default)]
struct Meter {
    last: Option<Instant>,
    /// Busy and all ticks of the processor.
    cpu: (u64, u64),
    net: (u64, u64),
    procs: HashMap<u32, u64>,
    /// When the programs were counted, in the processor's ticks.
    procs_at: u64,
    card: Option<Option<PathBuf>>,
}

fn text(p: impl AsRef<std::path::Path>) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

fn num(p: PathBuf) -> Option<u64> {
    text(p).trim().parse().ok()
}

/// "cpu  user nice system idle iowait …": busy, all.
fn ticks(stat: &str) -> (u64, u64) {
    let v: Vec<u64> = stat.lines().next().unwrap_or_default().split_whitespace().skip(1).take(8).filter_map(|x| x.parse().ok()).collect();
    let all: u64 = v.iter().sum();
    let idle = v.get(3).unwrap_or(&0) + v.get(4).unwrap_or(&0);
    (all - idle, all)
}

/// Used and all, bytes.
fn memory(info: &str) -> (u64, u64) {
    let get = |k: &str| info.lines().find_map(|l| l.strip_prefix(k)?.trim_start_matches(':').split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024;
    let all = get("MemTotal");
    (all.saturating_sub(get("MemAvailable")), all)
}

/// Bytes in and out, of what has a wire or an antenna.
pub fn traffic(dev: &str) -> (u64, u64) {
    let mut sum = (0, 0);
    for l in dev.lines().skip(2) {
        let Some((name, rest)) = l.split_once(':') else { continue };
        if !["en", "eth", "wl", "ww"].iter().any(|p| name.trim().starts_with(p)) {
            continue;
        }
        let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        sum = (sum.0 + v.first().unwrap_or(&0), sum.1 + v.get(8).unwrap_or(&0));
    }
    sum
}

/// Name, ticks used, pages in memory: /proc/<pid>/stat.
fn process(stat: &str) -> Option<(String, u64, u64)> {
    let (a, b) = (stat.find('(')?, stat.rfind(')')?);
    let f: Vec<&str> = stat.get(b + 2..)?.split(' ').collect();
    Some((stat[a + 1..b].to_owned(), f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?, f.get(21)?.parse().ok()?))
}

impl Meter {
    fn card(&mut self) -> Option<PathBuf> {
        self.card
            .get_or_insert_with(|| {
                let mut all: Vec<PathBuf> = std::fs::read_dir("/sys/class/drm").ok()?.flatten().map(|e| e.path().join("device")).filter(|d| d.join("gpu_busy_percent").exists()).collect();
                all.sort();
                all.into_iter().next()
            })
            .clone()
    }

    fn look(&mut self, full: bool) {
        let gap = self.last.replace(Instant::now()).map(|t| t.elapsed().as_secs_f32());
        let (cpu, net) = (ticks(&text("/proc/stat")), traffic(&text("/proc/net/dev")));
        let (cpu_was, net_was) = (std::mem::replace(&mut self.cpu, cpu), std::mem::replace(&mut self.net, net));
        let mut now = Now { ram: memory(&text("/proc/meminfo")), cpu_temp: crate::fans::temp(), watts: crate::bar::drawn(), ..Default::default() };
        if let Some(d) = self.card() {
            now.gpu = num(d.join("gpu_busy_percent")).map(|v| v as f32);
            now.vram = (num(d.join("mem_info_vram_used")).unwrap_or(0), num(d.join("mem_info_vram_total")).unwrap_or(0));
            now.gpu_temp = std::fs::read_dir(d.join("hwmon")).ok().and_then(|mut r| r.next()?.ok()).and_then(|e| num(e.path().join("temp1_input"))).map(|t| t as f32 / 1000.0);
        }
        // The first look has nothing to compare with.
        if let Some(gap) = gap.filter(|g| *g < 5.0) {
            now.cpu = cpu.0.saturating_sub(cpu_was.0) as f32 * 100.0 / cpu.1.saturating_sub(cpu_was.1).max(1) as f32;
            let a_second = |now: u64, was: u64| now.saturating_sub(was) as f32 / gap.max(0.05);
            now.net = (a_second(net.0, net_was.0), a_second(net.1, net_was.1));
        } else {
            lock(&STATE).past.clear();
            self.procs.clear();
        }
        let top = full.then(|| self.programs(cpu.1));
        let mut s = lock(&STATE);
        if gap.is_some_and(|g| g < 5.0) {
            s.past.push_back(now);
            while s.past.len() > KEPT {
                s.past.pop_front();
            }
        }
        if let Some(t) = top.filter(|t| !t.is_empty()) {
            s.top = t;
        }
    }

    /// The busiest, those of one name together.
    fn programs(&mut self, all: u64) -> Vec<(String, f32, u64)> {
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
        let span = all.saturating_sub(std::mem::replace(&mut self.procs_at, all)).max(1) as f32;
        let was = std::mem::take(&mut self.procs);
        let mut sum: HashMap<String, (f32, u64)> = HashMap::new();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Some((name, ticks, pages)) = process(&text(e.path().join("stat"))) else { continue };
            self.procs.insert(pid, ticks);
            let used = was.get(&pid).map_or(0, |w| ticks.saturating_sub(*w));
            let s = sum.entry(name).or_default();
            *s = (s.0 + used as f32 * 100.0 / span, s.1 + pages * page);
        }
        if was.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(String, f32, u64)> = sum.into_iter().map(|(n, (c, m))| (n, c, m)).collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)));
        out.truncate(6);
        out
    }
}

fn size(b: f64) -> String {
    match b {
        b if b >= 1073741824.0 => format!("{:.1} ГБ", b / 1073741824.0),
        b if b >= 1048576.0 => format!("{:.0} МБ", b / 1048576.0),
        b => format!("{:.0} КБ", b / 1024.0),
    }
}

pub fn page() -> Vec<Line> {
    let s = lock(&STATE);
    let line = |key: &str, label: &str, kind: Kind| Line { key: key.into(), label: label.into(), hint: String::new(), off: false, kind };
    let Some(now) = s.past.back().copied() else { return vec![line("wait", "Измеряю…", Kind::Text)] };
    let graph = |f: &dyn Fn(&Now) -> f32| -> Vec<f32> { s.past.iter().map(|n| f(n).clamp(0.0, 1.0)).collect() };
    let hot = |v: f32, t: Option<f32>| match t {
        Some(t) => format!("{v:.0} %  ·  {t:.0} °C"),
        None => format!("{v:.0} %"),
    };
    let part = |(used, all): (u64, u64)| used as f32 / all.max(1) as f32;
    let of = |(used, all): (u64, u64)| format!("{} из {}", size(used as f64), size(all as f64));
    let mut out = vec![line("cpu", "Процессор", Kind::Graph { value: hot(now.cpu, now.cpu_temp), points: graph(&|n| n.cpu / 100.0) })];
    if let Some(g) = now.gpu {
        out.push(line("gpu", "Графика", Kind::Graph { value: hot(g, now.gpu_temp), points: graph(&|n| n.gpu.unwrap_or(0.0) / 100.0) }));
    }
    out.push(line("ram", "Память", Kind::Graph { value: of(now.ram), points: graph(&|n| part(n.ram)) }));
    if now.vram.1 > 0 {
        out.push(line("vram", "Видеопамять", Kind::Graph { value: of(now.vram), points: graph(&|n| part(n.vram)) }));
    }
    if let Some(w) = now.watts {
        let most = s.past.iter().filter_map(|n| n.watts).max().unwrap_or(1).max(15) as f32;
        out.push(line("watts", "Потребление чипа", Kind::Graph { value: format!("{w} Вт"), points: graph(&|n| n.watts.unwrap_or(0) as f32 / most) }));
    }
    let most = s.past.iter().map(|n| n.net.0 + n.net.1).fold(102400.0, f32::max);
    out.push(line("net", "Сеть", Kind::Graph { value: format!("↓ {}/с   ↑ {}/с", size(now.net.0 as f64), size(now.net.1 as f64)), points: graph(&|n| (n.net.0 + n.net.1) / most) }));
    if !s.top.is_empty() {
        out.push(line("h", "Больше всего нагружают", Kind::Header));
        out.extend(s.top.iter().enumerate().map(|(i, (n, c, m))| line(&format!("top{i}"), n, Kind::Info(format!("{c:.1} %  ·  {}", size(*m as f64))))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_kernel_says() {
        assert_eq!(ticks("cpu  10 0 20 60 10 0 0 0 0 0\ncpu0 1 1 1 1"), (30, 100));
        assert_eq!(memory("MemTotal:       1000 kB\nMemFree: 1 kB\nMemAvailable:    400 kB\n"), (600 * 1024, 1000 * 1024));
        let net = "a\nb\n    lo: 5 0 0 0 0 0 0 0 5 0\n wlan0: 100 0 0 0 0 0 0 0 7 0\n docker0: 9 0 0 0 0 0 0 0 9 0\n";
        assert_eq!(traffic(net), (100, 7));
        // A name with spaces and brackets.
        let stat = "42 (a (b) c) S 1 2 3 4 5 6 7 8 9 10 30 12 0 0 20 0 1 0 100 5000 77 0";
        assert_eq!(process(stat), Some(("a (b) c".into(), 42, 77)));
    }
}
