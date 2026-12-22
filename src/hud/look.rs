//! How the HUD looks: what is in it, where each thing goes, and drawing it.

use super::Rate;
use super::sense::{Battery, Sensed};
use crate::config::Config;
use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use smithay_client_toolkit::shell::wlr_layer::Anchor;

/// What it can show: id, words.
pub const ITEMS: &[(&str, &str, &str)] = &[
    ("fps", "Frames a second", "Кадры в секунду"),
    ("real", "Frames before frame generation", "Кадры до генератора"),
    ("graph", "Graph of frame times", "График времени кадров"),
    ("ms", "Frame time", "Время кадра"),
    ("low", "Slowest 1 % of frames", "1% худших кадров"),
    ("rare", "Slowest 0.1 % of frames", "0,1% худших кадров"),
    ("gpu", "Graphics", "Видеокарта"),
    ("gpu_clock", "Graphics clocks: core and memory", "Частоты видеокарты: ядро и память"),
    ("held", "What holds the graphics back", "Что сдерживает видеокарту"),
    ("vram", "Video memory", "Видеопамять"),
    ("cpu", "Processor", "Процессор"),
    ("cpu_clock", "Processor clocks: highest and mean", "Частоты процессора: высшая и средняя"),
    ("cores", "Each core: load and clock", "Каждое ядро: загрузка и частота"),
    ("ram", "Memory", "Оперативная память"),
    ("game", "Memory of the game", "Память игры"),
    ("swap", "Swap", "Подкачка"),
    ("disk", "Disks: read and written", "Диски: чтение и запись"),
    ("net", "Network: in and out", "Сеть: приём и отдача"),
    ("fans", "Fans", "Вентиляторы"),
    ("battery", "Battery", "Заряд батареи"),
    ("power", "Battery: watts and time left", "Батарея: ватты и остаток времени"),
    ("res", "Picture size", "Разрешение"),
    ("hz", "Screen's refresh rate", "Частота экрана"),
    ("sync", "How frames are shown (V-Sync)", "Вывод кадров (V-Sync)"),
    ("engine", "Graphics engine", "Графический движок"),
    ("clock", "Clock", "Часы"),
];

pub const CORNERS: [&str; 6] = ["top_left", "top", "top_right", "bottom_left", "bottom", "bottom_right"];
/// Columns at most.
pub const MOST: usize = 4;

const FG: Color32 = Color32::from_rgb(236, 239, 245);
const DIM: Color32 = Color32::from_rgb(160, 168, 184);
const WARM: Color32 = Color32::from_rgb(255, 200, 110);
const HOT: Color32 = Color32::from_rgb(255, 120, 105);

/// How far back the graph goes, in how many steps.
pub const SPAN: u64 = 3_000_000_000;
pub const GRAPH_STEPS: usize = 110;
const GRAPH: f32 = 110.0;
/// A line's height; the graph's, in columns.
const HIGH: f32 = 26.0;
const TALL: f32 = 44.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Back {
    Islands,
    Card,
    Bare,
}

/// One of the things shown: which, its column (0: any), how many it takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub id: &'static str,
    pub col: usize,
    pub span: usize,
}

/// The settings of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub back: Back,
    pub corner: String,
    pub size: f32,
    glass: Option<f32>,
    round: Option<f32>,
    color: String,
    pub columns: usize,
    pub spots: Vec<Spot>,
    clock_12: bool,
}

impl Look {
    pub fn of(cfg: &Config) -> Look {
        let columns = cfg.hud_columns.min(MOST);
        let mut spots: Vec<Spot> = Vec::new();
        for i in &cfg.hud_items {
            let Some(id) = ITEMS.iter().map(|x| x.0).find(|x| x == i) else { continue };
            if spots.iter().any(|s| s.id == id) {
                continue;
            }
            let [col, span] = cfg.hud_place.get(id).copied().unwrap_or([0, 1]);
            // Set when there were more of them.
            let span = span.clamp(1, columns.max(1));
            spots.push(Spot { id, col: col.min((columns + 1).saturating_sub(span)), span });
        }
        Look {
            back: match cfg.hud_look.as_str() {
                "card" => Back::Card,
                "bare" => Back::Bare,
                _ => Back::Islands,
            },
            corner: cfg.hud_corner.clone(),
            size: cfg.hud_size.clamp(0.5, 2.5),
            glass: cfg.hud_glass,
            round: cfg.hud_round,
            color: cfg.hud_color.clone(),
            columns,
            spots,
            clock_12: cfg.clock_12,
        }
    }

    /// The edges it is held to, and whether it is at the bottom.
    pub fn anchor(&self) -> (Anchor, bool) {
        let low = self.corner.starts_with("bottom");
        let side = match self.corner.rsplit('_').next() {
            Some("left") => Anchor::LEFT,
            Some("right") => Anchor::RIGHT,
            _ => Anchor::empty(),
        };
        (side | if low { Anchor::BOTTOM } else { Anchor::TOP }, low)
    }

    /// How much the background covers, how round it is (1: a pill).
    pub fn glass(&self) -> f32 {
        self.glass.unwrap_or_else(|| crate::theme::get().dock().a() as f32 / 255.0).clamp(0.0, 1.0)
    }

    pub fn round(&self) -> f32 {
        self.round.unwrap_or_else(|| crate::theme::get().round).clamp(0.0, 1.0)
    }

    fn accent(&self) -> Color32 {
        match crate::theme::ACCENTS.iter().find(|a| a.0 == self.color) {
            Some(a) => Color32::from_rgb(a.3[2].0, a.3[2].1, a.3[2].2),
            None => crate::theme::get().colors[2],
        }
    }
}

/// The numbers; read twice a second.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    pub rate: Rate,
    pub gpu: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub gpu_watts: Option<f32>,
    /// Bytes used.
    pub vram: Option<u64>,
    pub ram: Option<u64>,
    pub cpu: Option<f32>,
    pub cpu_temp: Option<f32>,
    pub battery: Option<(u8, bool)>,
    /// MHz: the card's core and memory.
    pub gpu_clock: (Option<u32>, Option<u32>),
    /// Bits of nvml.h.
    pub held: Option<u64>,
    pub sensed: Sensed,
    pub hz: Option<u32>,
    /// The picture, px; VkPresentModeKHR.
    pub picture: Option<(u32, u32)>,
    pub mode: Option<u32>,
    pub engine: String,
}

impl Shown {
    /// For the example.
    pub fn sample() -> Shown {
        Shown {
            rate: Rate { fps: Some(118.0), low: Some(94.0), rare: Some(71.0), real: Some(59.0) },
            gpu: Some(96.0),
            gpu_temp: Some(71.0),
            gpu_watts: Some(105.0),
            vram: Some(6_700_000_000),
            ram: Some(13_200_000_000),
            cpu: Some(34.0),
            cpu_temp: Some(84.0),
            battery: Some((76, false)),
            gpu_clock: (Some(2370), Some(9001)),
            held: Some(4),
            sensed: Sensed {
                cores: (0..12).map(|i| (0.15 + (i * 7 % 10) as f32 * 0.08, 3100 + i * 7 % 10 * 190)).collect(),
                swap: Some(400_000_000),
                game: Some(8_100_000_000),
                disk: Some((84e6, 2.1e6)),
                net: Some((1.4e6, 90e3)),
                fans: vec![3800, 3600],
                battery: Some(Battery { watts: -31.0, minutes: Some(95) }),
                ..Default::default()
            },
            hz: Some(144),
            picture: Some((2560, 1440)),
            mode: Some(2),
            engine: "VKD3D 3.0".into(),
        }
    }
}

/// Frames of about 8.5 ms, a long one now and then.
pub fn sample_graph(now: u64) -> Vec<Option<f32>> {
    let step = super::look::SPAN / GRAPH_STEPS as u64;
    (0..GRAPH_STEPS as u64)
        .map(|i| {
            let n = now / step + i;
            let wave = (n as f32 * 0.7).sin() * 0.4 + (n as f32 * 0.23).sin() * 0.5;
            Some(8.5 + wave + if n % 47 == 0 { 6.0 } else { 0.0 })
        })
        .collect()
}

enum Part {
    /// What it is, in the accent.
    Name(&'static str),
    /// Words, the widest they get (so that nothing jumps about), colour.
    Text(String, &'static str, Color32),
    Graph,
    /// A bar for each: how busy; under it, if there is room, its clock.
    Cores(Vec<(f32, u32)>),
}

/// How wide one is with its clock and
/// without, how tall with it.
const CORE: Vec2 = vec2(24.0, 27.0);
const BAR: f32 = 7.0;

/// So many beside one another: even lines, not too long.
fn core_line(n: usize) -> usize {
    match n {
        n if n <= 8 => n.max(1),
        n if n % 8 != 0 && n % 10 == 0 => 10,
        n if n % 8 != 0 && n % 6 == 0 => 6,
        _ => 8,
    }
}

fn core_rows(n: usize, row: bool) -> usize {
    if row { 1 } else { n.div_ceil(core_line(n)).max(1) }
}

/// Bytes a second, short.
fn pace(b: f32) -> String {
    match b {
        b if b >= 1e9 => format!("{:.1}Г", b / 1e9),
        b if b >= 9.95e6 => format!("{:.0}М", b / 1e6),
        b if b >= 1e6 => format!("{:.1}М", b / 1e6),
        b => format!("{:.0}К", b / 1e3),
    }
}

/// What keeps an NVIDIA card from going faster, the weightiest first.
fn held(bits: u64) -> (&'static str, Color32) {
    match bits {
        b if b & 0x68 != 0 => ("нагрев", HOT),
        b if b & 0x80 != 0 => ("питание", HOT),
        b if b & 0x4 != 0 => ("лимит Вт", WARM),
        b if b & 0x1 != 0 => ("простой", DIM),
        _ => ("ничего", DIM),
    }
}

fn heat(t: f32) -> Color32 {
    match t {
        t if t >= 92.0 => HOT,
        t if t >= 82.0 => WARM,
        _ => DIM,
    }
}

/// What an item says; nothing if it is not known here. In a row a unit
/// after the number says enough, in columns each begins with its name.
fn parts(id: &str, s: &Shown, row: bool, h12: bool) -> Vec<Part> {
    let num = |v: Option<f32>| v.map_or("–".to_owned(), |v| format!("{v:.0}"));
    let load = |name, busy: Option<f32>, temp: Option<f32>, watts: Option<f32>| {
        let Some(busy) = busy else { return Vec::new() };
        let mut one = vec![Part::Name(name), Part::Text(format!("{busy:.0}%"), "100%", FG)];
        one.extend(temp.map(|t| Part::Text(format!("{t:.0}°"), "00°", heat(t))));
        one.extend(watts.map(|w| Part::Text(format!("{w:.0} Вт"), "000 Вт", DIM)));
        one
    };
    let bytes = |name, b: Option<u64>| b.map_or(Vec::new(), |b| vec![Part::Name(name), Part::Text(format!("{:.1} ГБ", b as f64 / 1073741824.0), "00.0 ГБ", FG)]);
    match id {
        "fps" => {
            let n = Part::Text(num(s.rate.fps), "000", FG);
            if row { vec![n, Part::Name("FPS")] } else { vec![Part::Name("FPS"), n] }
        }
        // Only while a generator works.
        "real" => match s.rate.real {
            Some(v) if row => vec![Part::Text(format!("{v:.0}"), "000", FG), Part::Name("своих")],
            Some(v) => vec![Part::Name("Своих"), Part::Text(format!("{v:.0}"), "000", FG)],
            None => Vec::new(),
        },
        "graph" => vec![Part::Graph],
        "ms" => {
            let n = Part::Text(s.rate.fps.map_or("–".into(), |f| format!("{:.1}", 1000.0 / f)), "00.0", FG);
            let unit = Part::Text("мс".into(), "", DIM);
            if row { vec![n, unit] } else { vec![Part::Name("Кадр"), n, unit] }
        }
        "low" => vec![Part::Name("1%"), Part::Text(num(s.rate.low), "000", FG)],
        "rare" => vec![Part::Name("0,1%"), Part::Text(num(s.rate.rare), "000", FG)],
        "gpu_clock" => {
            let Some(core) = s.gpu_clock.0 else { return Vec::new() };
            let mut one = vec![Part::Name("GPU МГц"), Part::Text(core.to_string(), "0000", FG)];
            one.extend(s.gpu_clock.1.map(|m| Part::Text(m.to_string(), "00000", DIM)));
            one
        }
        "held" => s.held.map_or(Vec::new(), |b| {
            let (t, c) = held(b);
            vec![Part::Name("Предел"), Part::Text(t.into(), "лимит Вт", c)]
        }),
        "cpu_clock" => {
            let all: Vec<u32> = s.sensed.cores.iter().map(|c| c.1).filter(|m| *m > 0).collect();
            let Some(top) = all.iter().max() else { return Vec::new() };
            let mean = all.iter().sum::<u32>() / all.len() as u32;
            vec![Part::Name("CPU МГц"), Part::Text(top.to_string(), "0000", FG), Part::Text(mean.to_string(), "0000", DIM)]
        }
        "cores" if !s.sensed.cores.is_empty() => vec![Part::Cores(s.sensed.cores.clone())],
        "game" => bytes("Игра", s.sensed.game),
        "swap" => bytes("Swap", s.sensed.swap),
        "disk" => s.sensed.disk.map_or(Vec::new(), |(r, w)| vec![Part::Name("Диск"), Part::Text(format!("↓{}", pace(r)), "↓000М", FG), Part::Text(format!("↑{}", pace(w)), "↑000М", DIM)]),
        "net" => s.sensed.net.map_or(Vec::new(), |(i, o)| vec![Part::Name("Сеть"), Part::Text(format!("↓{}", pace(i)), "↓000М", FG), Part::Text(format!("↑{}", pace(o)), "↑000М", DIM)]),
        "fans" if !s.sensed.fans.is_empty() => {
            let mut one = vec![Part::Name("Кулеры")];
            one.extend(s.sensed.fans.iter().map(|f| Part::Text(f.to_string(), "0000", FG)));
            one
        }
        "power" => s.sensed.battery.map_or(Vec::new(), |b| {
            let mut one = vec![Part::Name("Батарея"), Part::Text(format!("{:+.0} Вт", b.watts).replace("+0 Вт", "0 Вт").replace("-0 Вт", "0 Вт"), "-000 Вт", FG)];
            one.extend(b.minutes.map(|m| Part::Text(format!("{}:{:02}", m / 60, m % 60), "00:00", if b.watts < 0.0 && m < 20 { HOT } else { DIM })));
            one
        }),
        "res" => s.picture.map_or(Vec::new(), |(w, h)| vec![Part::Text(format!("{w}×{h}"), "", FG)]),
        "hz" => s.hz.map_or(Vec::new(), |hz| vec![Part::Text(format!("{hz} Гц"), "000 Гц", FG)]),
        // VkPresentModeKHR.
        "sync" => match s.mode {
            Some(0) => vec![Part::Text("Без V-Sync".into(), "", FG)],
            Some(1) => vec![Part::Text("Mailbox".into(), "", FG)],
            Some(2) => vec![Part::Text("V-Sync".into(), "", FG)],
            Some(3) => vec![Part::Text("V-Sync мягкий".into(), "", FG)],
            _ => Vec::new(),
        },
        "engine" if !s.engine.is_empty() => vec![Part::Text(s.engine.clone(), "", FG)],
        "gpu" => load("GPU", s.gpu, s.gpu_temp, s.gpu_watts),
        "cpu" => load("CPU", s.cpu, s.cpu_temp, None),
        "vram" => bytes("VRAM", s.vram),
        "ram" => bytes("RAM", s.ram),
        "battery" => s.battery.map_or(Vec::new(), |(pct, plugged)| {
            let c = if !plugged && pct <= 15 { HOT } else { FG };
            vec![Part::Name("Заряд"), Part::Text(format!("{pct}%"), "100%", c)]
        }),
        "clock" => vec![Part::Text(crate::bar::clock_of(&crate::bar::local(), h12, false, "none"), "", FG)],
        _ => Vec::new(),
    }
}

/// Places in columns: each goes to its own, or where there is room highest
/// up, in their order. Heights, columns and widths in columns in; the first
/// column (from 0), how many, the top out.
fn seats(cells: &[(f32, usize, usize)], columns: usize, gap: f32) -> Vec<(usize, usize, f32)> {
    let n = columns.max(1);
    let mut bottoms = vec![0.0_f32; n];
    let mut at = Vec::new();
    for (high, col, span) in cells {
        let span = (*span).clamp(1, n);
        let y = |c: usize| bottoms[c..c + span].iter().copied().fold(0.0, f32::max);
        let c = match col {
            0 => (0..=n - span).min_by(|a, b| y(*a).total_cmp(&y(*b)).then(a.cmp(b))).unwrap_or(0),
            c => (c - 1).min(n - span),
        };
        let top = y(c);
        bottoms[c..c + span].fill(top + high + gap);
        at.push((c, span, top));
    }
    at
}

/// Columns as wide as those seated in them need; the places, and the size
/// of it all. Columns nobody is in take no room.
fn spread(at: &[(usize, usize, f32)], sizes: &[Vec2], columns: usize, gap: f32) -> (Vec<Rect>, Vec2) {
    let n = columns.max(1);
    let used: Vec<bool> = (0..n).map(|c| at.iter().any(|(a, s, _)| (*a..a + s).contains(&c))).collect();
    let mut wide = vec![0.0_f32; n];
    // The narrow ones first: a wide one adds only what it lacks.
    let mut order: Vec<usize> = (0..at.len()).collect();
    order.sort_by_key(|i| at[*i].1);
    for i in order {
        let (c, span, _) = at[i];
        let lack = sizes[i].x - wide[c..c + span].iter().sum::<f32>() - gap * (span - 1) as f32;
        if lack > 0.0 {
            wide[c..c + span].iter_mut().for_each(|w| *w += lack / span as f32);
        }
    }
    let mut left = vec![0.0; n + 1];
    for c in 0..n {
        left[c + 1] = left[c] + if used[c] { wide[c] + gap } else { 0.0 };
    }
    let rects: Vec<Rect> = at.iter().zip(sizes).map(|((c, span, y), size)| Rect::from_min_max(pos2(left[*c], *y), pos2(left[c + span] - gap, y + size.y))).collect();
    let all = rects.iter().fold(Vec2::ZERO, |a, r| a.max(r.max.to_vec2()));
    (rects, all)
}

/// Draws it from the top left, and says how much room it takes; without a
/// graph it only says so. `z`: the zoom.
pub fn draw(p: &egui::Painter, l: &Look, s: &Shown, graph: Option<&[Option<f32>]>, z: f32) -> Vec2 {
    let font = FontId::proportional(14.0 * z);
    let wide = |t: &str| p.layout_no_wrap(t.to_owned(), font.clone(), FG).size().x;
    let (space, pad) = (6.0 * z, 12.0 * z);
    let row = l.columns == 0;
    let islands = l.back == Back::Islands;
    let mut cells: Vec<(Vec<Part>, Spot)> = Vec::new();
    let mut last = "";
    for spot in &l.spots {
        let parts = parts(spot.id, s, row, l.clock_12);
        if parts.is_empty() {
            continue;
        }
        // The frames' own are one island while side by side.
        let frames = |id: &str| matches!(id, "fps" | "real" | "graph" | "ms");
        match cells.last_mut().filter(|_| row && islands && frames(last) && frames(spot.id)) {
            Some(c) => c.0.extend(parts),
            None => cells.push((parts, *spot)),
        }
        last = spot.id;
    }
    if cells.is_empty() {
        // Nothing chosen, or nothing known: a surface is never without size.
        return vec2(1.0, 1.0);
    }
    let is_graph = |c: &[Part]| matches!(c, [Part::Graph]);
    let high = |c: &[Part]| match row {
        true => HIGH * z,
        false if is_graph(c) => TALL * z,
        false if let [Part::Cores(n)] = c => (core_rows(n.len(), row) as f32 * CORE.y + 4.0 + if islands { 6.0 } else { 0.0 }) * z,
        false => (if islands { HIGH } else { HIGH - 5.0 }) * z,
    };
    let gap = if islands { space } else if row { 16.0 * z } else { 0.0 };
    let at = if row { Vec::new() } else { seats(&cells.iter().map(|(c, s)| (high(c), s.col, s.span)).collect::<Vec<_>>(), l.columns, gap) };
    // In a column the numbers begin where its longest name ends.
    let name = |i: usize| match cells[i].0.as_slice() {
        [Part::Name(n), _, ..] => wide(n),
        _ => 0.0,
    };
    let names: Vec<f32> = (0..cells.len()).map(|i| at.get(i).map_or(0.0, |me| (0..at.len()).filter(|j| at[*j].0 == me.0).map(name).fold(0.0, f32::max))).collect();
    let width = |i: usize, p: &Part| match p {
        Part::Name(n) => wide(n).max(names[i]),
        Part::Text(t, most, _) => wide(t).max(wide(most)),
        Part::Graph => GRAPH * z,
        Part::Cores(n) if row => n.len() as f32 * BAR * z,
        Part::Cores(n) => core_line(n.len()) as f32 * CORE.x * z,
    };
    let inner = if islands { pad } else { 0.0 };
    let sizes: Vec<Vec2> = cells
        .iter()
        .enumerate()
        .map(|(i, (c, _))| vec2(c.iter().map(|p| width(i, p)).sum::<f32>() + space * (c.len() - 1) as f32 + inner * 2.0, high(c)))
        .collect();
    let (rects, all) = if row {
        let mut x = 0.0;
        let rects: Vec<Rect> = sizes
            .iter()
            .map(|s| {
                x += s.x + gap;
                Rect::from_min_size(pos2(x - s.x - gap, 0.0), *s)
            })
            .collect();
        (rects, vec2(x - gap, HIGH * z))
    } else {
        // Without islands columns stand apart, lines do not.
        let apart = if islands { 0.0 } else { 16.0 * z };
        let wider: Vec<_> = sizes.iter().map(|s| vec2(s.x + apart, s.y)).collect();
        let (mut rects, mut all) = spread(&at, &wider, l.columns, gap);
        rects.iter_mut().for_each(|r| r.max.x -= apart);
        all.x -= apart;
        (rects, all)
    };
    // A card has room about what is on it.
    let edge = match (l.back, row) {
        (Back::Card, true) => vec2(pad, 0.0),
        (Back::Card, false) => vec2(pad, 8.0 * z),
        (Back::Bare, _) => Vec2::splat(2.0 * z),
        (Back::Islands, _) => Vec2::ZERO,
    };
    let all = all + edge * 2.0;
    let Some(graph) = graph else { return all };

    let back = Color32::from_rgba_unmultiplied(14, 16, 22, (l.glass() * 255.0) as u8);
    let round = HIGH / 2.0 * z * l.round();
    let bare = l.back == Back::Bare;
    let accent = l.accent();
    let small = FontId::proportional(9.5 * z);
    let words = |at: Pos2, to: Align2, t: &str, c: Color32, font: &FontId| {
        if bare {
            // Over anything: a dark rim, fainter further out.
            for (off, a) in [(1.7, 60), (0.9, 150)] {
                for i in 0..8 {
                    let turn = i as f32 * std::f32::consts::FRAC_PI_4;
                    p.text(at + vec2(turn.cos(), turn.sin()) * off * z, to, t, font.clone(), Color32::from_black_alpha(a));
                }
            }
        }
        p.text(at, to, t, font.clone(), c);
    };
    let text = |at: Pos2, to: Align2, t: &str, c: Color32| words(at, to, t, c, &font);
    let text_small = |at: Pos2, t: &str| words(at, Align2::CENTER_BOTTOM, t, DIM, &small);
    if l.back == Back::Card {
        p.rect_filled(Rect::from_min_size(Pos2::ZERO, all), round, back);
    }
    for (i, ((parts, _), r)) in cells.iter().zip(rects).enumerate() {
        let r = r.translate(edge);
        if islands {
            p.rect_filled(r, round, back);
        }
        let y = r.center().y;
        let mut x = r.left() + inner;
        for part in parts {
            let w = width(i, part);
            match part {
                Part::Name(t) => text(pos2(x, y), Align2::LEFT_CENTER, t, accent),
                // In a row up to what follows; under one another, evenly.
                Part::Text(t, _, c) if row => text(pos2(x + w, y), Align2::RIGHT_CENTER, t, *c),
                Part::Text(t, _, c) => text(pos2(x, y), Align2::LEFT_CENTER, t, *c),
                Part::Graph if is_graph(parts) => curve(p, r.shrink2(vec2(inner, 4.0 * z)), graph, accent, bare, z),
                Part::Cores(n) => cores(p, Rect::from_center_size(pos2(x + w / 2.0, y), vec2(w, if row { 18.0 * z } else { core_rows(n.len(), row) as f32 * CORE.y * z })), n, row, accent, &text_small, z),
                Part::Graph => curve(p, Rect::from_center_size(pos2(x + w / 2.0, y), vec2(w, 18.0 * z)), graph, accent, bare, z),
            }
            x += w + space;
        }
    }
    all
}

/// Each core's bar, as high as it is busy; under it its clock, GHz.
#[allow(clippy::too_many_arguments)]
fn cores(p: &egui::Painter, r: Rect, all: &[(f32, u32)], row: bool, c: Color32, text: &dyn Fn(Pos2, &str), z: f32) {
    let step = if row { vec2(BAR, 18.0) * z } else { CORE * z };
    let (wide, high) = if row { (BAR - 2.0, 18.0) } else { (CORE.x - 7.0, CORE.y - 13.0) };
    let line = core_line(all.len());
    for (i, (busy, mhz)) in all.iter().enumerate() {
        let (x, y) = if row { (i, 0) } else { (i % line, i / line) };
        let at = r.min + vec2(x as f32 * step.x + (step.x - wide * z) / 2.0, y as f32 * step.y);
        let b = Rect::from_min_size(at, vec2(wide, high) * z);
        p.rect_filled(b, 1.5 * z, Color32::from_rgba_unmultiplied(150, 158, 176, 70));
        let busy = busy.clamp(0.0, 1.0);
        let full = Rect::from_min_max(pos2(b.left(), b.bottom() - (b.height() * busy).max(z)), b.max);
        p.rect_filled(full, 1.5 * z, if busy >= 0.95 { WARM } else { c });
        if !row && *mhz > 0 {
            text(pos2(b.center().x, b.bottom() + 11.0 * z), &format!("{:.1}", *mhz as f32 / 1000.0));
        }
    }
}

/// The frames' times: flat is smooth. From nothing to twice the usual one,
/// so that a spike stands out at any rate.
fn curve(p: &egui::Painter, r: Rect, graph: &[Option<f32>], c: Color32, bare: bool, z: f32) {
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
            if bare {
                p.add(egui::Shape::line(pts.clone(), Stroke::new(3.2 * z, Color32::from_black_alpha(150))));
            }
            p.add(egui::Shape::line(pts, Stroke::new(1.4 * z, c)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(cells: &[(Vec2, usize, usize)], columns: usize, gap: f32) -> (Vec<Rect>, Vec2) {
        let at = seats(&cells.iter().map(|(s, c, n)| (s.y, *c, *n)).collect::<Vec<_>>(), columns, gap);
        spread(&at, &cells.iter().map(|c| c.0).collect::<Vec<_>>(), columns, gap)
    }

    fn cell(w: f32, h: f32, col: usize, span: usize) -> (Vec2, usize, usize) {
        (vec2(w, h), col, span)
    }

    #[test]
    fn columns_fill_by_themselves() {
        let (r, all) = grid(&[cell(50.0, 10.0, 0, 1), cell(30.0, 10.0, 0, 1), cell(40.0, 10.0, 0, 1)], 2, 2.0);
        assert_eq!((r[0].min, r[1].min, r[2].min), (pos2(0.0, 0.0), pos2(52.0, 0.0), pos2(0.0, 12.0)));
        // As wide as its column.
        assert_eq!(r[2].width(), 50.0);
        assert_eq!(all, vec2(82.0, 22.0));
    }

    #[test]
    fn a_wide_one_goes_across() {
        let (r, all) = grid(&[cell(20.0, 10.0, 0, 1), cell(100.0, 40.0, 0, 2), cell(20.0, 10.0, 2, 1)], 2, 0.0);
        assert_eq!(r[1], Rect::from_min_size(pos2(0.0, 10.0), vec2(100.0, 40.0)));
        // Under it, in the column asked for; both widened alike.
        assert_eq!(r[2], Rect::from_min_size(pos2(50.0, 50.0), vec2(50.0, 10.0)));
        assert_eq!(all, vec2(100.0, 60.0));
    }

    #[test]
    fn empty_columns_take_no_room() {
        let (r, all) = grid(&[cell(20.0, 10.0, 1, 1), cell(30.0, 10.0, 4, 1)], 4, 5.0);
        assert_eq!((r[1].left(), all.x), (25.0, 55.0));
        assert_eq!(grid(&[], 3, 5.0).1, Vec2::ZERO);
        // More asked for than there are.
        assert_eq!(grid(&[cell(9.0, 9.0, 7, 9)], 2, 0.0).1, vec2(9.0, 9.0));
    }

    #[test]
    fn settings_are_made_to_fit() {
        let mut c = Config { hud_columns: 2, ..Default::default() };
        c.hud_items = ["cpu", "nonsense", "cpu", "fps"].map(String::from).to_vec();
        c.hud_place = [("cpu".to_owned(), [4, 1]), ("fps".to_owned(), [2, 4])].into();
        let l = Look::of(&c);
        assert_eq!(l.spots, [Spot { id: "cpu", col: 2, span: 1 }, Spot { id: "fps", col: 1, span: 2 }]);
        c.hud_columns = 0;
        assert!(Look::of(&c).spots.iter().all(|s| s.span == 1));
    }

    #[test]
    fn it_says_as_much_room_as_it_draws_in() {
        let ctx = crate::osk::fonted();
        for look in ["islands", "card", "bare"] {
            for columns in 0..=3 {
                let mut c = Config { hud_look: look.into(), hud_columns: columns, ..Default::default() };
                c.hud_items = ITEMS.iter().map(|i| i.0.to_owned()).collect();
                c.hud_place = [("graph".to_owned(), [0, columns.max(1)])].into();
                let l = Look::of(&c);
                let mut sizes = Vec::new();
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    sizes = vec![draw(ui.painter(), &l, &Shown::sample(), None, 1.0), draw(ui.painter(), &l, &Shown::sample(), Some(&sample_graph(1)), 1.0)];
                });
                out.textures_delta.clear();
                assert_eq!(sizes[0], sizes[1]);
                let took = out.shapes.iter().map(|s| s.shape.visual_bounding_rect()).filter(|r| r.is_finite()).fold(Rect::NOTHING, |a, r| a.union(r));
                assert!(took.max.x <= sizes[0].x + 1.0 && took.max.y <= sizes[0].y + 1.5 && took.min.x >= -1.0, "{look} {columns}: {took:?} in {:?}", sizes[0]);
            }
        }
    }
}
