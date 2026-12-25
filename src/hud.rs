//! Frames a second, their times and the load, over a running game.
//!
//! The frames are counted in the game by a Vulkan layer (frames/frames.c),
//! which only writes their times to a file in memory; all else is here: a
//! small picture above the game that takes no touches. With it off, or no
//! game running, the thread sleeps. How it looks is in hud/look.rs, its
//! settings in hud/page.rs; changed with no game about, an example shows
//! for a while.

mod look;
mod page;
mod sense;

pub use page::{ours, page, press, set};

use crate::config::Config;
use crate::switcher::{Gl, init_egl};
use egui::{Pos2, Rect, Vec2, vec2};
use look::{GRAPH_STEPS, Look, SPAN, Shown, draw};
use khronos_egl as egl;
use serde_json::Value;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure};
use smithay_client_toolkit::{delegate_compositor, delegate_layer, delegate_output, delegate_registry, registry_handlers};
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

// ------------------------------------------------------- what the layer wrote

/// The layout of `struct shared` in frames/frames.c.
const MAGIC: u32 = 0x4648_5350;
/// 2 is the same without the limit: games started before an update.
const VERSIONS: std::ops::RangeInclusive<u32> = 2..=LIMITS;
const LIMITS: u32 = 3;
/// Where the limit is: frames in 1000 s, 0 for none.
const LIMIT: u64 = 60;
const HEAD: usize = 256;
const RING: usize = 1024;
const SIZE: usize = HEAD + 16 * RING;

const NVIDIA: u32 = 0x10de;

/// The rarest frames ("1 %") are looked for in so many last seconds.
const KEPT: u64 = 30_000_000_000;

fn dir() -> PathBuf {
    format!("/dev/shm/pad-shell-frames-{}", unsafe { libc::getuid() }).into()
}

fn mono() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// Moments the layer writes down one after another.
#[derive(Default)]
struct Track {
    count: u64,
    /// When each of the last was, ns.
    times: VecDeque<u64>,
}

impl Track {
    /// Those since the last time: how many there were when `ring` was read
    /// and when that was done.
    fn take(&mut self, ring: &[u8], now: u64, after: u64) {
        // What was being written over meanwhile is left out.
        for i in fresh(self.count, now, after) {
            let at = 8 * (i % RING as u64) as usize;
            let t = u64::from_ne_bytes(ring[at..at + 8].try_into().unwrap_or_default());
            // From several threads: in order all the same.
            if self.times.back().is_none_or(|l| *l < t) {
                self.times.push_back(t);
            }
        }
        self.count = now;
        let last = self.times.back().copied().unwrap_or(0);
        while self.times.front().is_some_and(|t| t + KEPT < last) {
            self.times.pop_front();
        }
    }
}

/// A file of the layer's: the frames that went by it, and the game's marks.
struct Tap {
    file: File,
    head: [u8; HEAD],
    frames: Track,
    marks: Track,
}

impl Tap {
    fn open(path: &std::path::Path) -> Option<Tap> {
        let file = File::options().read(true).custom_flags(libc::O_NOFOLLOW).open(path).ok()?;
        let m = file.metadata().ok()?;
        if !m.is_file() || m.uid() != unsafe { libc::getuid() } {
            return None;
        }
        // The game holds it while it lives.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
            let _ = std::fs::remove_file(path);
            return None;
        }
        if m.len() != SIZE as u64 {
            return None;
        }
        let mut t = Tap { file, head: [0; HEAD], frames: Track::default(), marks: Track::default() };
        t.head = t.look()?;
        (t.word(0) == MAGIC && VERSIONS.contains(&t.word(1))).then_some(t)
    }

    fn look(&self) -> Option<[u8; HEAD]> {
        let mut b = [0; HEAD];
        self.file.read_exact_at(&mut b, 0).ok()?;
        Some(b)
    }

    fn word(&self, i: usize) -> u32 {
        word(&self.head, i)
    }

    fn words(&self, at: std::ops::Range<usize>) -> String {
        let b = &self.head[at];
        String::from_utf8_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).trim_end_matches('\u{fffd}').to_owned()
    }

    fn alive(&self) -> bool {
        let free = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0;
        if free {
            unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        }
        !free
    }

    fn read(&mut self) {
        let mut all = [0; SIZE];
        if self.file.read_exact_at(&mut all, 0).is_err() {
            return;
        }
        let Some(after) = self.look() else { return };
        self.head.copy_from_slice(&all[..HEAD]);
        let (frames, marks) = all[HEAD..].split_at(8 * RING);
        self.frames.take(frames, long(&all, 32), long(&after, 32));
        self.marks.take(marks, long(&all, 40), long(&after, 40));
    }
}

struct Game {
    pid: u32,
    /// As the game shows its frames.
    own: Tap,
    /// As they come to the screen: with those a generator put between.
    screen: Option<Tap>,
}

impl Game {
    fn open(pid: u32) -> Option<Game> {
        Some(Game { pid, own: Tap::open(&dir().join(pid.to_string()))?, screen: None })
    }

    fn alive(&self) -> bool {
        self.own.alive()
    }

    /// The frames since the last time.
    fn read(&mut self) {
        self.own.read();
        if let Some(s) = &mut self.screen {
            s.read();
        }
    }

    /// What comes to the screen.
    fn times(&self) -> &VecDeque<u64> {
        &self.screen.as_ref().filter(|s| !s.frames.times.is_empty()).unwrap_or(&self.own).frames.times
    }

    fn rate(&self, now: u64) -> Rate {
        let mut r = rate(self.times(), now);
        // The game's marks: a generator in the game itself shows more frames
        // than were drawn. Without them, what the game shows.
        let drawn = rate_of(&self.own.marks.times, now).or_else(|| rate_of(&self.own.frames.times, now));
        r.real = real(r.fps, drawn);
        r
    }

    /// The card's maker, PCI.
    fn vendor(&self) -> u32 {
        self.own.word(12)
    }

    fn exe(&self) -> String {
        self.own.words(64..128)
    }
}

/// The frames really drawn, if clearly fewer than there are on the screen.
fn real(shown: Option<f32>, drawn: Option<f32>) -> Option<f32> {
    drawn.filter(|d| shown.is_some_and(|s| s > d * 1.3))
}

/// "DXVK 2.7.1", as an engine calls itself and packs its version.
fn engine(name: &str, version: u32) -> String {
    let (a, b, c) = (version >> 22 & 0x7f, version >> 12 & 0x3ff, version & 0xfff);
    let name = match name.to_lowercase() {
        n if n.contains("dxvk") => "DXVK",
        n if n.contains("vkd3d") => "VKD3D",
        n if n.contains("zink") => return "OpenGL (Zink)".into(),
        _ => return "Vulkan".into(),
    };
    match (a, b, c) {
        (0, 0, 0) => name.into(),
        (a, b, 0) => format!("{name} {a}.{b}"),
        (a, b, c) => format!("{name} {a}.{b}.{c}"),
    }
}

fn word(b: &[u8], i: usize) -> u32 {
    u32::from_ne_bytes(b[i * 4..i * 4 + 4].try_into().unwrap_or_default())
}

fn long(b: &[u8], at: usize) -> u64 {
    u64::from_ne_bytes(b[at..at + 8].try_into().unwrap_or_default())
}

/// The frames not seen yet and still whole: seen up to `was`, `now` written
/// when read, `after` when done reading (one more may be on its way).
fn fresh(was: u64, now: u64, after: u64) -> std::ops::Range<u64> {
    let was = if was > now { 0 } else { was };
    was.max((after + 1).saturating_sub(RING as u64)).min(now)..now
}

// ---------------------------------------------------------------- the numbers

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Rate {
    fps: Option<f32>,
    /// The mean of the slowest hundredth of the frames, as a rate.
    low: Option<f32>,
    /// Of the slowest thousandth.
    rare: Option<f32>,
    /// Drawn by the game, while a generator adds to them.
    real: Option<f32>,
}

/// Frames in the last second.
fn rate_of(times: &VecDeque<u64>, now: u64) -> Option<f32> {
    let recent = times.iter().rev().take_while(|t| **t + 1_000_000_000 > now).count();
    // From the frame before them: as many spans as frames.
    let from = times.len().saturating_sub(recent + 1);
    match (times.get(from), times.back()) {
        (Some(a), Some(b)) if recent > 0 && b > a => Some((times.len() - 1 - from) as f32 * 1e9 / (b - a) as f32),
        _ => None,
    }
}

fn rate(times: &VecDeque<u64>, now: u64) -> Rate {
    let mut spans: Vec<u64> = times.iter().zip(times.iter().skip(1)).map(|(a, b)| b - a).collect();
    let mut slowest = |part: usize| (spans.len() >= part).then(|| {
        let n = spans.len() / part;
        let at = spans.len() - n;
        spans.select_nth_unstable(at);
        1e9 * n as f32 / spans[at..].iter().sum::<u64>() as f32
    });
    Rate { fps: rate_of(times, now), low: slowest(100), rare: slowest(1000), real: None }
}

/// The frames' times over the last `span` ns, in `n` steps, ms: the longest
/// of those that fall in a step. `None` where there is nothing.
fn steps(times: &VecDeque<u64>, now: u64, span: u64, n: usize) -> Vec<Option<f32>> {
    let mut out = vec![None; n];
    let from = now.saturating_sub(span);
    let step = |t: u64| (t.saturating_sub(from) as f64 / span as f64 * n as f64) as usize;
    for i in (1..times.len()).rev() {
        let (a, b) = (times[i - 1], times[i]);
        if b <= from {
            break;
        }
        let ms = (b - a) as f32 / 1e6;
        for o in out.iter_mut().take(step(b).min(n - 1) + 1).skip(step(a)) {
            *o = Some(o.map_or(ms, |v: f32| v.max(ms)));
        }
    }
    out
}

// ------------------------------------------------------------- where it shows

/// Which of the processes `pids` is the game on a screen now, and the
/// screen. A window's own process first; then one the game was started by,
/// as gamescope's, if the game has no window of its own. With no `monitors`
/// (null) one need not be on a screen: the last looked at.
fn on_screen(clients: &Value, monitors: &Value, pids: &[u32], parent: &dyn Fn(u32) -> Option<u32>) -> Option<(u32, String)> {
    let mut windows: Vec<&Value> = clients.as_array()?.iter().filter(|w| w["mapped"].as_bool() != Some(false)).collect();
    windows.sort_by_key(|w| w["focusHistoryID"].as_i64().filter(|n| *n >= 0).unwrap_or(i64::MAX));
    let pid = |w: &Value| w["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).filter(|p| *p > 1);
    let shown = |w: &Value| {
        // Wherever it is.
        if monitors.is_null() {
            return Some(String::new());
        }
        let (m, ws) = (w["monitor"].as_i64()?, w["workspace"]["id"].as_i64()?);
        let m = monitors.as_array()?.iter().find(|x| x["id"].as_i64() == Some(m))?;
        let special = m["specialWorkspace"]["id"].as_i64().unwrap_or(0);
        let on = if special != 0 { special == ws } else { m["activeWorkspace"]["id"].as_i64() == Some(ws) };
        on.then(|| m["name"].as_str().map(str::to_owned)).flatten()
    };
    let own = windows.iter().find_map(|w| Some((pid(w).filter(|p| pids.contains(p))?, shown(w)?)));
    let above = |of: u32| std::iter::successors(parent(of), |p| parent(*p)).take(32);
    own.or_else(|| {
        let bare: Vec<u32> = pids.iter().copied().filter(|p| !windows.iter().any(|w| pid(w) == Some(*p))).collect();
        windows.iter().find_map(|w| {
            let me = pid(w)?;
            Some((bare.iter().copied().find(|p| above(*p).any(|a| a == me))?, shown(w)?))
        })
    })
}

fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.get(stat.rfind(')')? + 2..)?.split(' ').nth(1)?.parse().ok().filter(|p| *p > 1)
}

fn ask(what: &str) -> Option<Value> {
    serde_json::from_str(&crate::hypr::request_blocking(what).ok()?).ok()
}

/// The game on a screen now whose frames are counted: its program, by which
/// it is known, and what to call it.
pub struct Here {
    pub exe: String,
    pub title: String,
}

/// On or off, any process may ask.
pub fn here() -> Option<Here> {
    find(false)
}

/// The same, or, with none on a screen, the last one looked at: settings may
/// be open in a window over it, or on another workspace.
pub fn recent() -> Option<Here> {
    find(true)
}

fn find(anywhere: bool) -> Option<Here> {
    let games: Vec<Game> = pids().into_iter().filter_map(Game::open).collect();
    if games.is_empty() {
        return None;
    }
    let pids: Vec<u32> = games.iter().map(|g| g.pid).collect();
    let clients = ask("j/clients")?;
    let on = on_screen(&clients, &ask("j/monitors")?, &pids, &parent);
    let (pid, _) = on.or_else(|| anywhere.then(|| on_screen(&clients, &Value::Null, &pids, &parent)).flatten())?;
    let g = games.iter().find(|g| g.pid == pid)?;
    let exe = g.exe();
    // As its launcher calls it; else as its window does.
    let window = || clients.as_array()?.iter().find(|w| w["pid"] == pid)?["title"].as_str().map(|t| t.trim().to_owned());
    let title = Some(g.own.words(128..192)).filter(|t| !t.is_empty()).or_else(|| window().filter(|t| !t.is_empty()));
    let title = title.unwrap_or_else(|| exe.trim_end_matches(".exe").to_owned());
    (!exe.is_empty()).then_some(Here { exe, title })
}

/// Holding the games to a number of frames a second: the layer in them does
/// it, here it is told how many. Whoever has the window, front or not.
#[derive(Default)]
pub struct Limiter {
    /// The games known: the file to write to and the window's class.
    games: Vec<(u32, Tap, File, String)>,
}

impl Limiter {
    /// `of`: how many are allowed for a window class; None: any number.
    pub fn hold(&mut self, of: &dyn Fn(&str) -> Option<u32>) {
        let pids = pids();
        self.games.retain(|g| pids.contains(&g.0) && g.1.alive());
        let new: Vec<u32> = pids.into_iter().filter(|p| !self.games.iter().any(|g| g.0 == *p)).collect();
        if !new.is_empty()
            && let Some(clients) = ask("j/clients")
        {
            for pid in new {
                // No window yet: asked again the next time.
                if let Some(class) = class_of(&clients, pid, &parent)
                    && let Some(tap) = Tap::open(&dir().join(pid.to_string())).filter(|t| t.word(1) == LIMITS)
                    && let Ok(file) = File::options().write(true).custom_flags(libc::O_NOFOLLOW).open(dir().join(pid.to_string()))
                {
                    self.games.push((pid, tap, file, class));
                }
            }
        }
        for (pid, tap, file, class) in &self.games {
            let want = of(class).unwrap_or(0) * 1000;
            if tap.look().is_some_and(|h| word(&h, LIMIT as usize / 4) != want) {
                log::info!("frames of {class} ({pid}): no more than {} a second", want / 1000);
                if let Err(e) = file.write_all_at(&want.to_ne_bytes(), LIMIT) {
                    log::warn!("frame limit of {class}: {e}");
                }
            }
        }
    }
}

/// The class of a game's window (may be empty): its own, else of what it was
/// started by.
fn class_of(clients: &Value, pid: u32, parent: &dyn Fn(u32) -> Option<u32>) -> Option<String> {
    let all = clients.as_array()?;
    std::iter::successors(Some(pid), |p| parent(*p)).take(32).find_map(|p| {
        let w = all.iter().find(|w| w["pid"].as_u64() == Some(p.into()))?;
        Some(w["class"].as_str().unwrap_or_default().to_owned())
    })
}

/// Can the frames of this window class be held to a number?
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limited {
    Yes,
    /// It runs with the layer of before.
    Older,
    /// It runs without the layer, though lenta has it on: Steam was not
    /// restarted since.
    Waits,
    /// It runs without the layer, or is no game.
    No,
}

pub fn limited(class: &str) -> Limited {
    let no = || match crate::native::chosen_for(class) {
        // Turned on while it ran: the next start has it.
        Some(id) if crate::native::steam_knows(id) => Limited::Older,
        Some(_) => Limited::Waits,
        None => Limited::No,
    };
    let games: Vec<Tap> = {
        let pids = pids();
        let Some(clients) = (!pids.is_empty()).then(|| ask("j/clients")).flatten() else { return no() };
        let of = |p: &u32| class_of(&clients, *p, &parent).is_some_and(|c| c == class);
        pids.into_iter().filter(of).filter_map(|p| Tap::open(&dir().join(p.to_string()))).collect()
    };
    match games.iter().map(|t| t.word(1)).max() {
        None => no(),
        Some(LIMITS) => Limited::Yes,
        Some(_) => Limited::Older,
    }
}

fn home(var: &str, or: &str) -> PathBuf {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(or))
}

/// Are the layers there (frames/install.sh)?
pub fn ready() -> bool {
    home("XDG_CONFIG_HOME", ".config").join("vulkan/implicit_layer.d/pad_shell_frames.json").exists() && home("XDG_DATA_HOME", ".local/share").join("vulkan/explicit_layer.d/pad_shell_screen.json").exists()
}

/// What a game is to be started through, for our layer to stand above any
/// generator's (frames/build.sh); None: not there, and the game starts bare.
pub fn runner() -> Option<String> {
    let run = home("XDG_DATA_HOME", ".local/share").join("pad-shell/frames/run");
    run.is_file().then(|| run.to_string_lossy().into_owned())
}

fn pids() -> Vec<u32> {
    std::fs::read_dir(dir()).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
}

/// Is it on where one looks now?
pub fn on(cfg: &Config, here: Option<&Here>) -> bool {
    here.map_or(cfg.hud, |h| cfg.hud_of(&h.exe).hud)
}

/// There or away: of the game on the screen if it has its own, else of all.
/// `to`: None turns it over.
pub fn flip(to: Option<bool>) -> anyhow::Result<()> {
    let (cfg, here) = (Config::load(), here());
    let to = [("hud".to_owned(), toml_edit::value(to.unwrap_or(!on(&cfg, here.as_ref()))))];
    match here.filter(|h| cfg.hud_games.contains_key(&h.exe)) {
        Some(h) => crate::config::set_hud_of(&h.exe, to),
        None => crate::config::set_all(to),
    }
}

/// The settings: is it on, how it looks; for all, and for those with their own.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    all: (bool, Look),
    games: BTreeMap<String, (bool, Look)>,
}

impl Plan {
    fn of(cfg: &Config) -> Plan {
        let one = |c: &Config| (c.hud, Look::of(c));
        Plan { all: one(cfg), games: cfg.hud_games.keys().map(|k| (k.clone(), one(&cfg.hud_of(k)))).collect() }
    }

    fn at(&self, exe: &str) -> &(bool, Look) {
        self.games.get(exe).unwrap_or(&self.all)
    }

    fn any(&self) -> bool {
        self.all.0 || self.games.values().any(|g| g.0)
    }

    /// The one that is not as it was, to be shown as an example.
    fn news(&self, was: &Plan) -> &(bool, Look) {
        if self.all != was.all {
            return &self.all;
        }
        self.games.iter().find(|(k, v)| was.at(k) != *v).map_or(&self.all, |g| g.1)
    }
}

// ------------------------------------------------------------------ the thread

enum Cmd {
    /// The settings were written, or a game came.
    Look,
}

pub fn spawn() {
    sense::spawn();
    let (tx, rx) = channel::channel::<Cmd>();
    // As the layer makes it: for the user alone.
    let _ = std::fs::DirBuilder::new().mode(0o700).create(dir());
    let _ = std::thread::Builder::new().name("hud-watch".into()).spawn(move || {
        let config = crate::config::path().parent().map(PathBuf::from);
        if let Err(e) = crate::bar::watch(config.into_iter().chain([dir()]), || tx.send(Cmd::Look).is_ok()) {
            log::warn!("hud: {e}");
        }
    });
    let _ = std::thread::Builder::new().name("hud".into()).spawn(move || {
        if let Err(e) = run(rx) {
            log::error!("hud: {e:#}");
        }
    });
}

/// Where a surface is: its edges, how far from them, sideways and up or down.
type At = (Anchor, i32, i32);

fn put(l: &LayerSurface, (anchor, x, y): At) {
    l.set_anchor(anchor);
    // One not anchored to is not looked at.
    l.set_margin(y, x, y, x);
}

struct Surf {
    layer: LayerSurface,
    output: String,
    /// Its size and place, logical px, as asked for.
    want: (u32, u32),
    at: At,
    size: (u32, u32),
    /// The shell's zoom there.
    ui: f32,
    hz: Option<u32>,
    scale: f64,
    viewport: Option<wp_viewport::WpViewport>,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    win: Option<wayland_egl::WlEglSurface>,
    egl: Option<egl::Surface>,
    pending: bool,
}

impl Surf {
    fn px(&self) -> [u32; 2] {
        [self.size.0, self.size.1].map(|v| ((v as f64 * self.scale).round() as u32).max(1))
    }

    fn fit(&self) {
        let [w, h] = self.px();
        if let Some(win) = &self.win {
            win.resize(w as i32, h as i32, 0, 0);
        }
        if let Some(v) = self.viewport.as_ref().filter(|_| self.size.0 > 0) {
            v.set_destination(self.size.0 as i32, self.size.1 as i32);
        }
    }
}

struct Hud {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    gl: Gl,
    painter: Option<egui_glow::Painter>,
    ctx: egui::Context,
    letters: egui::TexturesDelta,
    surf: Option<Surf>,
    plan: Plan,
    /// The one in use now, and the example's.
    look: Look,
    sample_look: Look,
    /// The settings are new: show them now.
    again: bool,
    /// And over what else is open.
    raise: bool,
    known: bool,
    /// Till when the example shows.
    sample: Option<Instant>,
    games: Vec<Game>,
    /// The one shown, by its process.
    game: Option<u32>,
    shown: Shown,
    dirty: bool,
}

/// How often the graph moves, the numbers change, the windows are looked at.
const GRAPH_EVERY: Duration = Duration::from_millis(100);
const NUMBERS_EVERY: Duration = Duration::from_millis(500);
const WINDOWS_EVERY: Duration = Duration::from_secs(1);
const SAMPLE: Duration = Duration::from_secs(8);

fn run(rx: channel::Channel<Cmd>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Hud>(&conn)?;
    let qh = queue.handle();
    let gl = init_egl(&conn).map_err(anyhow::Error::msg)?;
    let mut h = Hud {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        fractional: globals.bind(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        painter: egui_glow::Painter::new(gl.gl.clone(), "", None, false).ok(),
        gl,
        ctx: crate::osk::fonted(),
        letters: Default::default(),
        surf: None,
        plan: Plan::of(&Config::default()),
        look: Look::of(&Config::default()),
        sample_look: Look::of(&Config::default()),
        again: false,
        raise: false,
        known: false,
        sample: None,
        games: Vec::new(),
        game: None,
        shown: Shown::default(),
        dirty: false,
    };
    let mut events = EventLoop::<Hud>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(events.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    events
        .handle()
        .insert_source(rx, |ev, _, h: &mut Hud| {
            if let channel::Event::Msg(Cmd::Look) = ev {
                h.look();
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    h.look();
    let (mut numbers, mut windows) = (None::<Instant>, None::<Instant>);
    let due = |last: Option<Instant>, every: Duration| last.is_none_or(|t| t.elapsed() + Duration::from_millis(5) >= every);
    let mut drawn = Instant::now();
    loop {
        // Asleep unless it is on and a game runs.
        let idle = h.games.is_empty() && h.sample.is_none();
        let wait = match (idle, h.surf.is_some()) {
            (true, _) => None,
            (_, true) => Some(GRAPH_EVERY.saturating_sub(drawn.elapsed()).max(Duration::from_millis(5))),
            _ => Some(WINDOWS_EVERY),
        };
        events.dispatch(wait, &mut h)?;
        h.sample.take_if(|t| *t <= Instant::now());
        if std::mem::take(&mut h.again) {
            (numbers, windows) = (None, None);
        }
        if h.games.is_empty() && h.sample.is_none() {
            (numbers, windows) = (None, None);
            h.place(None, &qh);
        } else if due(windows, WINDOWS_EVERY) {
            windows = Some(Instant::now());
            h.games.retain(Game::alive);
            let at = h.find().map(|(pid, m)| (Some(pid), m)).or_else(|| h.example());
            if at.as_ref().is_none_or(|a| a.0 != h.game) {
                numbers = None;
            }
            h.place(at, &qh);
        }
        if h.surf.is_some() && drawn.elapsed() + Duration::from_millis(5) >= GRAPH_EVERY {
            drawn = Instant::now();
            if let Some(g) = h.playing() {
                g.read();
            }
            if due(numbers, NUMBERS_EVERY) {
                numbers = Some(Instant::now());
                h.count();
                h.resize();
            }
            h.dirty = true;
        }
        h.render(&qh);
        let _ = conn.flush();
    }
}

impl Hud {
    /// Is it on, and which games are there?
    fn look(&mut self) {
        let cfg = Config::load();
        let (plan, first) = (Plan::of(&cfg), !self.known);
        // Written, but nothing here is new: another's setting, or a game.
        if first || plan != self.plan {
            let (on, look) = plan.news(&self.plan);
            self.sample = (*on && !first).then(|| Instant::now() + SAMPLE);
            self.sample_look = look.clone();
            (self.plan, self.known, self.again, self.raise) = (plan, true, true, true);
        }
        if !self.plan.any() {
            self.games.clear();
            return;
        }
        for pid in pids() {
            if !self.games.iter().any(|g| g.pid == pid) {
                self.games.extend(Game::open(pid));
            }
        }
        // Left over from games that were killed: looked at, they go.
        for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
            let of = e.file_name().to_str().and_then(|n| n.strip_suffix(".out")?.parse::<u32>().ok());
            if of.is_some_and(|p| !self.games.iter().any(|g| g.pid == p)) {
                Tap::open(&e.path());
            }
        }
        // The other end may come later than the first.
        for g in self.games.iter_mut().filter(|g| g.screen.is_none()) {
            g.screen = Tap::open(&dir().join(format!("{}.out", g.pid)));
        }
    }

    fn playing(&mut self) -> Option<&mut Game> {
        self.games.iter_mut().find(|g| Some(g.pid) == self.game)
    }

    /// The game on a screen, if the HUD is on for it.
    fn find(&self) -> Option<(u32, String)> {
        let pids: Vec<u32> = self.games.iter().map(|g| g.pid).collect();
        let at = on_screen(&ask("j/clients")?, &ask("j/monitors")?, &pids, &parent)?;
        let g = self.games.iter().find(|g| g.pid == at.0)?;
        self.plan.at(&g.exe()).0.then_some(at)
    }

    /// The example's place, while it is to show: the monitor looked at.
    fn example(&self) -> Option<(Option<u32>, String)> {
        self.sample?;
        Some((None, crate::screen::monitors().into_iter().find(|m| m.focused)?.name))
    }

    fn count(&mut self) {
        let hz = self.surf.as_ref().and_then(|s| s.hz);
        let Some(g) = self.playing() else {
            self.shown = Shown::sample();
            return;
        };
        let (rate, vendor) = (g.rate(mono()), g.vendor());
        let now = crate::load::now();
        let mut s = Shown { rate, cpu: now.map(|n| n.cpu), cpu_temp: now.and_then(|n| n.cpu_temp), ram: now.map(|n| n.ram.0), ..Default::default() };
        // The picture that comes to the screen is the same, but its mode is
        // the generator's.
        let last = g.screen.as_ref().unwrap_or(&g.own);
        s.picture = Some((g.own.word(3), g.own.word(4))).filter(|p| p.0 > 0);
        (s.mode, s.hz) = (Some(last.word(5)), hz);
        s.engine = engine(&g.own.words(192..224), g.own.word(14));
        s.sensed = sense::now();
        s.gpu_clock = (s.sensed.gpu_clock, s.sensed.gpu_memory_clock);
        s.battery = crate::bar::now().and_then(|(d, _)| d.battery);
        if vendor == NVIDIA {
            s.gpu_clock = (None, None);
            if let Some(n) = crate::nvml::now() {
                (s.gpu, s.gpu_temp, s.gpu_watts, s.vram) = (n.gpu, n.temp, n.watts, n.vram);
                (s.gpu_clock, s.held) = ((n.clock, n.memory_clock), n.held);
            }
        } else if let Some(n) = now {
            (s.gpu, s.gpu_temp, s.gpu_watts) = (n.gpu, n.gpu_temp, n.watts.map(|w| w as f32));
            s.vram = (n.vram.1 > 0).then_some(n.vram.0);
        }
        self.shown = s;
    }

    /// How big it is now, logical px.
    fn room(&mut self, ui: f32) -> (u32, u32) {
        let mut size = Vec2::ZERO;
        let mut out = self.ctx.run_ui(egui::RawInput::default(), |u| size = draw(u.painter(), &self.look, &self.shown, None, ui));
        // New letters it met: the next drawing takes them to the card.
        self.letters.append(std::mem::take(&mut out.textures_delta));
        (size.x.ceil() as u32, size.y.ceil() as u32)
    }

    /// Over this game (or as an example) on this monitor, or nowhere.
    fn place(&mut self, at: Option<(Option<u32>, String)>, qh: &QueueHandle<Hud>) {
        let game = at.as_ref().and_then(|a| a.0);
        let playing = self.games.iter().find(|g| Some(g.pid) == game);
        let vendor = playing.map(Game::vendor);
        self.look = playing.map_or(&self.sample_look, |g| &self.plan.at(&g.exe()).1).clone();
        sense::want(game.map(|pid| sense::Want { items: self.look.spots.iter().map(|s| s.id).collect(), pid }));
        crate::load::hud(game.is_some());
        crate::nvml::want(vendor == Some(NVIDIA));
        self.game = game;
        let Some((_, output)) = at else { return self.drop_surf() };
        let cfg = Config::load();
        let monitor = crate::screen::named(&output);
        let hz = monitor.as_ref().map(|m| m.hz.round() as u32);
        let ui = monitor.map_or(1.0, |m| m.ui(&cfg, "card_zoom") * cfg.size_of("card_zoom"));
        let ui = ui * self.look.size;
        // Clear of the dock, or of its islands.
        let (top, bottom) = crate::bar::edges(&output).0;
        let off = (10.0 * ui).round() as i32;
        let (anchor, low) = self.look.anchor();
        // Beside the control panel, where what is set in it can be seen.
        let left = anchor.contains(Anchor::LEFT);
        let panel = if left || anchor.contains(Anchor::RIGHT) { crate::panel::takes(&output, left).ceil() as i32 } else { 0 };
        let place = (anchor, off + panel, off + if low { bottom } else { top }.ceil() as i32);
        // Made anew it is over the panel's shade.
        if crate::panel::where_open().is_some() && (std::mem::take(&mut self.raise) || self.surf.as_ref().is_some_and(|s| panel > 0 && s.at != place)) {
            self.drop_surf();
        }
        if let Some(s) = self.surf.as_mut().filter(|s| s.output == output) {
            if s.at != place {
                s.at = place;
                put(&s.layer, place);
                s.layer.commit();
            }
            (s.ui, s.hz) = (ui, hz);
            return;
        }
        self.drop_surf();
        let out = self.outputs.outputs().find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(&output));
        let want = self.room(ui);
        let surface = self.compositor.create_surface(qh);
        // Nothing here to touch.
        if let Ok(r) = Region::new(&self.compositor) {
            surface.set_input_region(Some(r.wl_region()));
        }
        let layer = self.layer_shell.create_layer_surface(qh, surface.clone(), Layer::Overlay, Some("pad-shell-hud".to_owned()), out.as_ref());
        put(&layer, place);
        layer.set_size(want.0, want.1);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        let viewport = self.viewporter.as_ref().filter(|_| frac.is_some()).map(|v| v.get_viewport(&surface, qh, ()));
        layer.commit();
        self.surf = Some(Surf { layer, output, want, at: place, size: (0, 0), ui, hz, scale: 1.0, viewport, frac, win: None, egl: None, pending: false });
    }

    /// As big as what is in it.
    fn resize(&mut self) {
        let Some(ui) = self.surf.as_ref().map(|s| s.ui) else { return };
        let want = self.room(ui);
        if let Some(s) = self.surf.as_mut().filter(|s| s.want != want) {
            s.want = want;
            s.layer.set_size(want.0, want.1);
            s.layer.commit();
        }
    }

    fn drop_surf(&mut self) {
        let Some(mut s) = self.surf.take() else { return };
        if let Some(e) = s.egl.take() {
            self.gl.bare();
            let _ = self.gl.egl.destroy_surface(self.gl.display, e);
        }
        s.win = None;
        if let Some(v) = s.viewport.take() {
            v.destroy();
        }
        if let Some(f) = s.frac.take() {
            f.destroy();
        }
    }

    fn render(&mut self, qh: &QueueHandle<Hud>) {
        let Some(s) = self.surf.as_mut().filter(|s| self.dirty && !s.pending) else { return };
        let Some(surf) = s.egl else { return };
        if self.gl.egl.make_current(self.gl.display, Some(surf), Some(surf), Some(self.gl.context)).is_err() {
            return;
        }
        self.dirty = false;
        let (px, ppp) = (s.px(), s.scale as f32);
        let graph = match self.games.iter().find(|g| Some(g.pid) == self.game) {
            Some(g) => steps(g.times(), mono(), SPAN, GRAPH_STEPS),
            None => look::sample_graph(mono()),
        };
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(s.size.0 as f32, s.size.1 as f32))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut out = self.ctx.run_ui(raw, |ui| {
            draw(ui.painter(), &self.look, &self.shown, Some(&graph), s.ui);
        });
        let prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        if let Some(p) = &mut self.painter {
            egui_glow::painter::clear(&self.gl.gl, px, [0.0; 4]);
            self.letters.append(std::mem::take(&mut out.textures_delta));
            p.paint_and_update_textures(px, ppp, &prims, &mut self.letters);
            self.letters.clear();
        }
        let wl = s.layer.wl_surface().clone();
        wl.frame(qh, wl.clone());
        s.pending = true;
        self.gl.swap(surf, None);
    }
}

impl CompositorHandler for Hud {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(s) = self.surf.as_mut().filter(|s| s.layer.wl_surface() == surface) {
            s.pending = false;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Hud {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Hud {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.surf.as_ref().is_some_and(|s| s.layer == *layer) {
            self.drop_surf();
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, c: LayerSurfaceConfigure, _: u32) {
        let Some(s) = self.surf.as_mut().filter(|s| s.layer == *layer) else { return };
        s.size = (c.new_size.0.max(1), c.new_size.1.max(1));
        if s.win.is_none() {
            let [w, h] = s.px();
            let Ok(win) = wayland_egl::WlEglSurface::new(layer.wl_surface().id(), w as i32, h as i32) else { return };
            let made = unsafe { self.gl.egl.create_window_surface(self.gl.display, self.gl.config, win.ptr() as egl::NativeWindowType, None) };
            let Ok(made) = made else { return };
            (s.win, s.egl) = (Some(win), Some(made));
            let _ = self.gl.egl.make_current(self.gl.display, Some(made), Some(made), Some(self.gl.context));
            let _ = self.gl.egl.swap_interval(self.gl.display, 0);
        }
        s.fit();
        self.dirty = true;
    }
}

impl ProvidesRegistryState for Hud {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Hud {
    fn event(h: &mut Self, of: &wp_fractional_scale_v1::WpFractionalScaleV1, ev: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev
            && let Some(s) = h.surf.as_mut().filter(|s| s.frac.as_ref() == Some(of))
        {
            s.scale = scale as f64 / 120.0;
            s.fit();
            h.dirty = true;
        }
    }
}

delegate_noop!(Hud: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Hud: ignore wp_viewporter::WpViewporter);
delegate_noop!(Hud: ignore wp_viewport::WpViewport);
delegate_compositor!(Hud);
delegate_output!(Hud);
delegate_layer!(Hud);
delegate_registry!(Hud);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frames_not_seen_yet() {
        assert_eq!(fresh(0, 10, 10), 0..10);
        assert_eq!(fresh(10, 10, 10), 10..10);
        assert_eq!(fresh(10, 14, 14), 10..14);
        // More came than the ring holds, some while it was read; the one
        // being written is not taken either.
        assert_eq!(fresh(10, 5000, 5000), 3977..5000);
        assert_eq!(fresh(10, 5000, 5100), 4077..5000);
        // The game began anew.
        assert_eq!(fresh(900, 5, 5), 0..5);
        assert_eq!(fresh(0, 10, 9000), 10..10);
    }

    fn every(ms: u64, n: u64) -> VecDeque<u64> {
        (1..=n).map(|i| i * ms * 1_000_000).collect()
    }

    #[test]
    fn rates() {
        let even = every(10, 500);
        let now = 5_000_000_000;
        let r = rate(&even, now);
        assert!((r.fps.unwrap() - 100.0).abs() < 0.1 && (r.low.unwrap() - 100.0).abs() < 0.1, "{r:?}");
        // One frame of 60 ms among a hundred of 10.
        let mut spiky = every(10, 200);
        spiky.iter_mut().skip(150).for_each(|t| *t += 50_000_000);
        let r = rate(&spiky, 2_050_000_000);
        assert!((r.low.unwrap() - 1000.0 / 60.0).abs() < 0.1, "{r:?}");
        // Slower than a frame a second, too few for the rarest, none lately.
        assert_eq!(rate(&every(10, 50), 500_000_000).low, None);
        assert_eq!(rate(&even, now + 3_000_000_000).fps, None);
        assert_eq!(rate(&VecDeque::new(), 1), Rate::default());
        assert_eq!(rate(&VecDeque::from([5]), 6).fps, None);
    }

    #[test]
    fn before_and_after_a_generator() {
        assert_eq!(real(Some(118.0), Some(59.0)), Some(59.0));
        // None at work, or nothing known.
        assert_eq!(real(Some(60.0), Some(59.0)), None);
        assert_eq!(real(None, Some(59.0)), None);
        assert_eq!(real(Some(60.0), None), None);
        assert_eq!(engine("DXVK", 2 << 22 | 7 << 12 | 1), "DXVK 2.7.1");
        assert_eq!(engine("vkd3d", 3 << 22), "VKD3D 3.0");
        assert_eq!(engine("vkcube", 0), "Vulkan");
    }

    #[test]
    fn a_games_own() {
        let mut doc: toml_edit::DocumentMut = "hud = true\nhud_look = \"card\"\nhud_glass = 0.5\nclock_12 = true\n".parse().unwrap();
        crate::config::own_hud_in(&mut doc, "b1 x.exe", "Wukong", true);
        let of = |d: &toml_edit::DocumentMut| toml::from_str::<Config>(&d.to_string()).unwrap();
        // For a start as the common one.
        let was = Plan::of(&of(&doc));
        assert_eq!(was.at("b1 x.exe"), &was.all);
        assert_eq!(of(&doc).hud_games["b1 x.exe"]["title"].as_str(), Some("Wukong"));
        // Then each on its own.
        doc["hud"] = toml_edit::value(false);
        doc["hud_games"]["b1 x.exe"]["hud_look"] = toml_edit::value("bare");
        let p = Plan::of(&of(&doc));
        assert!(p.any() && !p.at("other").0 && p.at("b1 x.exe").0);
        assert_eq!(p.at("b1 x.exe").1.back, look::Back::Bare);
        assert_eq!(p.news(&was), &p.all);
        let mut only = p.clone();
        only.all = was.all.clone();
        assert_eq!(only.news(&was), only.at("b1 x.exe"));
        // Not to be had again: nothing of it is left.
        crate::config::own_hud_in(&mut doc, "b1 x.exe", "", false);
        assert!(of(&doc).hud_games.is_empty() && !of(&doc).hud);
    }

    #[test]
    fn the_graph() {
        // 100 ms in ten steps, a frame each 20 ms: every step has its frame's.
        let g = steps(&every(20, 10), 200_000_000, 100_000_000, 10);
        assert!(g.iter().all(|v| *v == Some(20.0)), "{g:?}");
        // Many frames in a step: the longest.
        let mut t = every(1, 100);
        t.iter_mut().skip(55).for_each(|t| *t += 4_000_000);
        let g = steps(&t, 104_000_000, 100_000_000, 10);
        assert_eq!(g.iter().flatten().fold(0.0, |a: f32, b| a.max(*b)), 5.0);
        assert_eq!(g.iter().filter(|v| **v == Some(1.0)).count(), 9);
        // No frames since: an empty end.
        let g = steps(&every(10, 10), 150_000_000, 100_000_000, 10);
        assert!(g[0].is_some() && g[9].is_none(), "{g:?}");
    }

    #[test]
    fn class_of_a_game() {
        let c = json!([{ "pid": 10, "class": "gamescope" }, { "pid": 20, "class": "" }]);
        let up = |p: u32| (p == 12).then_some(11).or((p == 11).then_some(10));
        assert_eq!(class_of(&c, 12, &up).as_deref(), Some("gamescope"));
        assert_eq!((class_of(&c, 20, &up).as_deref(), class_of(&c, 30, &up)), (Some(""), None));
    }

    #[test]
    fn whose_window() {
        let mons = json!([{ "id": 0, "name": "eDP-1", "activeWorkspace": { "id": 2 }, "specialWorkspace": { "id": 0 } },
            { "id": 1, "name": "DP-1", "activeWorkspace": { "id": 5 }, "specialWorkspace": { "id": 0 } }]);
        let w = |pid: u32, mon: i64, ws: i64, order: i64| json!({ "pid": pid, "monitor": mon, "workspace": { "id": ws }, "focusHistoryID": order, "mapped": true });
        let none = |_: u32| None;
        let find = |c: Value, pids: &[u32], up: &dyn Fn(u32) -> Option<u32>| on_screen(&c, &mons, pids, up);
        assert_eq!(find(json!([w(10, 0, 2, 0)]), &[10], &none), Some((10, "eDP-1".into())));
        // On a workspace not looked at.
        assert_eq!(find(json!([w(10, 0, 3, 0)]), &[10], &none), None);
        // Unless it need not be: the last looked at.
        assert_eq!(on_screen(&json!([w(10, 0, 3, 2), w(11, 0, 4, 1), w(12, 0, 2, 0)]), &Value::Null, &[10, 11], &none).map(|f| f.0), Some(11));
        // Two games: the one looked at last.
        assert_eq!(find(json!([w(10, 0, 2, 1), w(11, 1, 5, 0)]), &[10, 11], &none), Some((11, "DP-1".into())));
        // In gamescope (7), started through a script (8).
        let up = |p: u32| match p {
            10 => Some(8),
            8 => Some(7),
            _ => None,
        };
        assert_eq!(find(json!([w(7, 1, 5, 0)]), &[10], &up), Some((10, "DP-1".into())));
        // The launcher that started it, the game on another workspace.
        assert_eq!(find(json!([w(7, 1, 5, 0), w(10, 0, 3, 1)]), &[10], &up), None);
    }
}
