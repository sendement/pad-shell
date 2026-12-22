//! Frames a second, their times and the load, over a running game.
//!
//! The frames are counted in the game by a Vulkan layer (frames/frames.c),
//! which only writes their times to a file in memory; all else is here: a
//! small picture above the game that takes no touches. With it off, or no
//! game running, the thread sleeps.

use crate::config::Config;
use crate::switcher::{Gl, init_egl};
use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2, pos2, vec2};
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
use std::collections::VecDeque;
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
const HEAD: usize = 128;
const RING: usize = 1024;
const SIZE: usize = HEAD + 8 * RING;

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

struct Game {
    file: File,
    pid: u32,
    /// PCI vendor of the card it draws on.
    vendor: u32,
    count: u64,
    /// When each of the last frames was shown, ns.
    times: VecDeque<u64>,
}

impl Game {
    fn open(path: &std::path::Path, pid: u32) -> Option<Game> {
        let file = File::options().read(true).custom_flags(libc::O_NOFOLLOW).open(path).ok()?;
        let m = file.metadata().ok()?;
        if !m.is_file() || m.uid() != unsafe { libc::getuid() } || m.len() != SIZE as u64 {
            return None;
        }
        // The game holds it while it lives.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
            let _ = std::fs::remove_file(path);
            return None;
        }
        let mut g = Game { file, pid, vendor: 0, count: 0, times: VecDeque::new() };
        let head = g.head()?;
        (word(&head, 0) == MAGIC && word(&head, 1) == 1).then_some(())?;
        g.vendor = word(&head, 10);
        Some(g)
    }

    fn head(&self) -> Option<[u8; HEAD]> {
        let mut b = [0; HEAD];
        self.file.read_exact_at(&mut b, 0).ok()?;
        Some(b)
    }

    fn alive(&self) -> bool {
        let free = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0;
        if free {
            unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        }
        !free
    }

    /// The frames since the last time.
    fn read(&mut self) {
        let mut all = [0; SIZE];
        if self.file.read_exact_at(&mut all, 0).is_err() {
            return;
        }
        // What was being written over meanwhile is left out.
        let Some(after) = self.head().map(|h| count(&h)) else { return };
        let now = count(&all);
        for i in fresh(self.count, now, after) {
            let at = HEAD + 8 * (i % RING as u64) as usize;
            let t = u64::from_ne_bytes(all[at..at + 8].try_into().unwrap_or_default());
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

fn word(b: &[u8], i: usize) -> u32 {
    u32::from_ne_bytes(b[i * 4..i * 4 + 4].try_into().unwrap_or_default())
}

fn count(b: &[u8]) -> u64 {
    u64::from_ne_bytes(b[32..40].try_into().unwrap_or_default())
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
}

fn rate(times: &VecDeque<u64>, now: u64) -> Rate {
    let recent = times.iter().rev().take_while(|t| **t + 1_000_000_000 > now).count();
    // From the frame before them: as many spans as frames.
    let from = times.len().saturating_sub(recent + 1);
    let fps = match (times.get(from), times.back()) {
        (Some(a), Some(b)) if recent > 0 && b > a => Some((times.len() - 1 - from) as f32 * 1e9 / (b - a) as f32),
        _ => None,
    };
    let mut spans: Vec<u64> = times.iter().zip(times.iter().skip(1)).map(|(a, b)| b - a).collect();
    let low = (spans.len() >= 100).then(|| {
        let n = spans.len() / 100;
        let at = spans.len() - n;
        spans.select_nth_unstable(at);
        1e9 * n as f32 / spans[at..].iter().sum::<u64>() as f32
    });
    Rate { fps, low }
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
/// as gamescope's, if the game has no window of its own.
fn on_screen(clients: &Value, monitors: &Value, pids: &[u32], parent: &dyn Fn(u32) -> Option<u32>) -> Option<(u32, String)> {
    let mut windows: Vec<&Value> = clients.as_array()?.iter().filter(|w| w["mapped"].as_bool() != Some(false)).collect();
    windows.sort_by_key(|w| w["focusHistoryID"].as_i64().filter(|n| *n >= 0).unwrap_or(i64::MAX));
    let pid = |w: &Value| w["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).filter(|p| *p > 1);
    let shown = |w: &Value| {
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

// ------------------------------------------------------------------- the look

const FG: Color32 = Color32::from_rgb(236, 239, 245);
const DIM: Color32 = Color32::from_rgb(160, 168, 184);
/// The accent for words; the theme's own is painted for it.
const NAME: Color32 = Color32::from_rgb(140, 175, 245);
const WARM: Color32 = Color32::from_rgb(255, 200, 110);
const HOT: Color32 = Color32::from_rgb(255, 120, 105);

/// How far back the graph goes.
const SPAN: u64 = 3_000_000_000;
const GRAPH: (f32, f32) = (110.0, 18.0);
const HIGH: f32 = 26.0;

/// What is shown, but for the graph; read twice a second.
#[derive(Debug, Clone, PartialEq, Default)]
struct Shown {
    rate: Rate,
    gpu: Option<f32>,
    gpu_temp: Option<f32>,
    gpu_watts: Option<f32>,
    cpu: Option<f32>,
    cpu_temp: Option<f32>,
}

enum Part {
    /// Words, the widest they get (so that nothing jumps about), colour.
    Text(String, &'static str, Color32),
    Graph,
}

fn heat(t: f32) -> Color32 {
    match t {
        t if t >= 92.0 => HOT,
        t if t >= 82.0 => WARM,
        _ => DIM,
    }
}

/// The islands, left to right.
fn islands(s: &Shown) -> Vec<Vec<Part>> {
    let num = |v: Option<f32>| v.map_or("–".to_owned(), |v| format!("{v:.0}"));
    let text = |t: String, w, c| Part::Text(t, w, c);
    let mut out = vec![
        vec![
            text(num(s.rate.fps), "000", FG),
            text("FPS".into(), "", NAME),
            Part::Graph,
            text(s.rate.fps.map_or("–".into(), |f| format!("{:.1}", 1000.0 / f)), "00.0", FG),
            text("мс".into(), "", DIM),
        ],
        vec![text("1%".into(), "", NAME), text(num(s.rate.low), "000", FG)],
    ];
    let mut load = |name: &str, busy: Option<f32>, temp: Option<f32>, watts: Option<f32>| {
        let Some(busy) = busy else { return };
        let mut one = vec![text(name.into(), "", NAME), text(format!("{busy:.0}%"), "100%", FG)];
        one.extend(temp.map(|t| text(format!("{t:.0}°"), "00°", heat(t))));
        one.extend(watts.map(|w| text(format!("{w:.0} Вт"), "000 Вт", DIM)));
        out.push(one);
    };
    load("GPU", s.gpu, s.gpu_temp, s.gpu_watts);
    load("CPU", s.cpu, s.cpu_temp, None);
    out
}

/// Draws it from the top left, and says how much room it takes; without a
/// graph it only says so. In points before the zoom `z`.
fn draw(p: &egui::Painter, s: &Shown, graph: Option<&[Option<f32>]>, z: f32) -> Vec2 {
    let font = FontId::proportional(14.0 * z);
    let wide = |t: &str| p.layout_no_wrap(t.to_owned(), font.clone(), FG).size().x;
    let (gap, pad, between, y) = (6.0 * z, 12.0 * z, 6.0 * z, HIGH * z / 2.0);
    let back = crate::theme::get().dock();
    let mut x = 0.0;
    for island in islands(s) {
        let widths: Vec<f32> = island
            .iter()
            .map(|p| match p {
                Part::Text(t, most, _) => wide(t).max(wide(most)),
                Part::Graph => GRAPH.0 * z,
            })
            .collect();
        let w = widths.iter().sum::<f32>() + gap * (widths.len() - 1) as f32 + pad * 2.0;
        if let Some(graph) = graph {
            crate::bar::pill(p, Rect::from_min_size(pos2(x, 0.0), vec2(w, HIGH * z)), back);
            let mut at = x + pad;
            for (part, w) in island.iter().zip(&widths) {
                match part {
                    // A number to the right of its room, by what it is of.
                    Part::Text(t, _, c) => {
                        p.text(pos2(at + w, y), Align2::RIGHT_CENTER, t, font.clone(), *c);
                    }
                    Part::Graph => curve(p, Rect::from_center_size(pos2(at + w / 2.0, y), vec2(*w, GRAPH.1 * z)), graph, z),
                }
                at += w + gap;
            }
        }
        x += w + between;
    }
    vec2(x - between, HIGH * z)
}

/// The frames' times: flat is smooth. From nothing to twice the usual one,
/// so that a spike stands out at any rate.
fn curve(p: &egui::Painter, r: Rect, graph: &[Option<f32>], z: f32) {
    let mut known: Vec<f32> = graph.iter().flatten().copied().collect();
    if known.is_empty() {
        return;
    }
    let mid = known.len() / 2;
    let usual = *known.select_nth_unstable_by(mid, f32::total_cmp).1;
    let top = (usual * 2.0).max(4.0);
    let at = |i: usize, v: f32| pos2(egui::remap(i as f32, 0.0..=(graph.len() - 1).max(1) as f32, r.x_range()), r.bottom() - (v / top).min(1.0) * r.height());
    for line in graph.iter().enumerate().collect::<Vec<_>>().split(|(_, v)| v.is_none()) {
        let pts: Vec<Pos2> = line.iter().filter_map(|(i, v)| Some(at(*i, (**v)?))).collect();
        if pts.len() > 1 {
            p.add(egui::Shape::line(pts, Stroke::new(1.4 * z, NAME)));
        }
    }
}

// ------------------------------------------------------------------ the thread

enum Cmd {
    /// The settings were written, or a game came.
    Look,
}

pub fn spawn() {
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

struct Surf {
    layer: LayerSurface,
    output: String,
    /// Its size and place, logical px, as asked for.
    want: (u32, u32),
    at: (i32, i32),
    size: (u32, u32),
    /// The shell's zoom there.
    ui: f32,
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
    on: bool,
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
        on: false,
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
        let wait = match (h.games.is_empty(), h.surf.is_some()) {
            (true, _) => None,
            (_, true) => Some(GRAPH_EVERY.saturating_sub(drawn.elapsed()).max(Duration::from_millis(5))),
            _ => Some(WINDOWS_EVERY),
        };
        events.dispatch(wait, &mut h)?;
        if h.games.is_empty() {
            (numbers, windows) = (None, None);
            h.place(None, &qh);
        } else if due(windows, WINDOWS_EVERY) {
            windows = Some(Instant::now());
            h.games.retain(Game::alive);
            let at = h.find();
            if at.as_ref().map(|a| a.0) != h.game {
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
        self.on = Config::load().hud;
        if !self.on {
            self.games.clear();
            return;
        }
        for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            if !self.games.iter().any(|g| g.pid == pid) {
                self.games.extend(Game::open(&e.path(), pid));
            }
        }
    }

    fn playing(&mut self) -> Option<&mut Game> {
        self.games.iter_mut().find(|g| Some(g.pid) == self.game)
    }

    fn find(&self) -> Option<(u32, String)> {
        let ask = |what: &str| -> Option<Value> { serde_json::from_str(&crate::hypr::request_blocking(what).ok()?).ok() };
        let pids: Vec<u32> = self.games.iter().map(|g| g.pid).collect();
        on_screen(&ask("j/clients")?, &ask("j/monitors")?, &pids, &parent)
    }

    fn count(&mut self) {
        let Some(g) = self.playing() else { return };
        let (rate, vendor) = (rate(&g.times, mono()), g.vendor);
        let now = crate::load::now();
        let mut s = Shown { rate, cpu: now.map(|n| n.cpu), cpu_temp: now.and_then(|n| n.cpu_temp), ..Default::default() };
        if vendor == NVIDIA {
            if let Some(n) = crate::nvml::now() {
                (s.gpu, s.gpu_temp, s.gpu_watts) = (n.gpu, n.temp, n.watts);
            }
        } else if let Some(n) = now {
            (s.gpu, s.gpu_temp, s.gpu_watts) = (n.gpu, n.gpu_temp, n.watts.map(|w| w as f32));
        }
        self.shown = s;
    }

    /// How big it is now, logical px.
    fn room(&mut self, ui: f32) -> (u32, u32) {
        let mut size = Vec2::ZERO;
        let mut out = self.ctx.run_ui(egui::RawInput::default(), |u| size = draw(u.painter(), &self.shown, None, ui));
        // New letters it met: the next drawing takes them to the card.
        self.letters.append(std::mem::take(&mut out.textures_delta));
        (size.x.ceil() as u32, size.y.ceil() as u32)
    }

    /// Over this game on this monitor, or nowhere.
    fn place(&mut self, at: Option<(u32, String)>, qh: &QueueHandle<Hud>) {
        let vendor = at.as_ref().and_then(|a| self.games.iter().find(|g| g.pid == a.0)).map(|g| g.vendor);
        crate::load::hud(at.is_some());
        crate::nvml::want(vendor == Some(NVIDIA));
        self.game = at.as_ref().map(|a| a.0);
        let Some((_, output)) = at else { return self.drop_surf() };
        let cfg = Config::load();
        let ui = crate::screen::named(&output).map_or(1.0, |m| m.ui(&cfg, "card_zoom") * cfg.size_of("card_zoom"));
        // Clear of the dock, or of its islands.
        let dock = crate::bar::edges(&output).0.0;
        let off = (10.0 * ui).round() as i32;
        let place = (off, off + dock.ceil() as i32);
        if let Some(s) = self.surf.as_mut().filter(|s| s.output == output) {
            if s.at != place {
                s.at = place;
                s.layer.set_margin(place.1, 0, 0, place.0);
                s.layer.commit();
            }
            s.ui = ui;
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
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_size(want.0, want.1);
        layer.set_exclusive_zone(-1);
        layer.set_margin(place.1, 0, 0, place.0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let frac = self.fractional.as_ref().map(|f| f.get_fractional_scale(&surface, qh, ()));
        let viewport = self.viewporter.as_ref().filter(|_| frac.is_some()).map(|v| v.get_viewport(&surface, qh, ()));
        layer.commit();
        self.surf = Some(Surf { layer, output, want, at: place, size: (0, 0), ui, scale: 1.0, viewport, frac, win: None, egl: None, pending: false });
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
        let graph = self.games.iter().find(|g| Some(g.pid) == self.game).map(|g| steps(&g.times, mono(), SPAN, GRAPH.0 as usize)).unwrap_or_default();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(s.size.0 as f32, s.size.1 as f32))),
            max_texture_side: self.painter.as_ref().map(|p| p.max_texture_side()),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut out = self.ctx.run_ui(raw, |ui| {
            draw(ui.painter(), &self.shown, Some(&graph), s.ui);
        });
        let mut prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), ppp);
        crate::theme::recolor(&mut prims);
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
    fn whose_window() {
        let mons = json!([{ "id": 0, "name": "eDP-1", "activeWorkspace": { "id": 2 }, "specialWorkspace": { "id": 0 } },
            { "id": 1, "name": "DP-1", "activeWorkspace": { "id": 5 }, "specialWorkspace": { "id": 0 } }]);
        let w = |pid: u32, mon: i64, ws: i64, order: i64| json!({ "pid": pid, "monitor": mon, "workspace": { "id": ws }, "focusHistoryID": order, "mapped": true });
        let none = |_: u32| None;
        let find = |c: Value, pids: &[u32], up: &dyn Fn(u32) -> Option<u32>| on_screen(&c, &mons, pids, up);
        assert_eq!(find(json!([w(10, 0, 2, 0)]), &[10], &none), Some((10, "eDP-1".into())));
        // On a workspace not looked at.
        assert_eq!(find(json!([w(10, 0, 3, 0)]), &[10], &none), None);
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
