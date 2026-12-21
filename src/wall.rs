//! The wallpaper: a still picture on the lowest layer of every monitor,
//! chosen in "Look" from the user's Pictures/Wallpapers and from the
//! system's. One smaller than the screen can be made bigger by Upscayl's
//! engine, a program of its own got from its authors when asked for; the
//! picture itself is left as it is, the bigger one is kept beside.
//!
//! Drawn once into shared memory: standing there it costs nothing.

use crate::config::{self, Config};
use crate::icons::Pic;
use crate::lenta::Lang;
use anyhow::{Context, Result, bail};
use image::{DynamicImage, ImageDecoder, ImageReader, imageops::FilterType};
use serde_json::{Value, json};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm, registry_handlers};
use std::collections::HashMap;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle, delegate_noop};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

pub const PAGE: &str = "wall";

/// The wallpaper of a monitor as drawn, for the magnifier (src/cursor.rs):
/// what it shows where no window is.
pub struct Backdrop {
    pub w: usize,
    pub h: usize,
    /// Its pixels per logical point.
    pub k: f32,
    /// RGB, row after row.
    pub rgb: Vec<u8>,
}

static BACKDROPS: Mutex<Option<HashMap<String, std::sync::Arc<Backdrop>>>> = Mutex::new(None);

/// Every monitor's.
pub fn backdrops() -> Vec<(String, std::sync::Arc<Backdrop>)> {
    let all = BACKDROPS.lock().unwrap_or_else(|e| e.into_inner());
    all.iter().flatten().map(|(n, b)| (n.clone(), b.clone())).collect()
}

/// The wallpaper drawn on this monitor.
pub fn backdrop(output: &str) -> Option<std::sync::Arc<Backdrop>> {
    BACKDROPS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(output).cloned()
}

impl Backdrop {
    /// The colour at (x, y) logical points on the monitor, BGR as the
    /// magnifier mixes them; the edge's past the picture.
    pub fn at(&self, x: f32, y: f32) -> [u32; 3] {
        let px = ((x * self.k) as isize).clamp(0, self.w as isize - 1) as usize;
        let py = ((y * self.k) as isize).clamp(0, self.h as isize - 1) as usize;
        let i = (py * self.w + px) * 3;
        [self.rgb[i + 2] as u32, self.rgb[i + 1] as u32, self.rgb[i] as u32]
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn base(var: &str, or: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| home().join(or)).join("pad-shell")
}

fn data() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share")
}

// ---------------------------------------------------------------- pictures

/// The user's own pictures folder, from user-dirs.dirs.
fn pictures() -> PathBuf {
    let conf = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config"));
    let text = std::fs::read_to_string(conf.join("user-dirs.dirs")).unwrap_or_default();
    text.lines()
        .find_map(|l| l.trim().strip_prefix("XDG_PICTURES_DIR=").map(|v| v.trim_matches('"').to_owned()))
        .map(|v| match v.strip_prefix("$HOME/") {
            Some(rest) => home().join(rest),
            None => PathBuf::from(v),
        })
        .unwrap_or_else(|| home().join("Pictures"))
}

/// Pictures/Wallpapers, however it is spelled there.
fn folder() -> PathBuf {
    let pics = pictures();
    let named = |n: &str| ["wallpapers", "wallpaper", "обои"].contains(&n.to_lowercase().as_str());
    std::fs::read_dir(&pics)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir() && named(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .min()
        .unwrap_or_else(|| pics.join("Wallpapers"))
}

fn is_picture(p: &Path) -> bool {
    p.extension().is_some_and(|e| ["png", "jpg", "jpeg", "webp"].contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Pictures in a folder and `deep` folders down. A KDE wallpaper (a folder
/// with the same picture in many sizes) counts as its biggest one.
fn gather(dir: &Path, deep: u8, out: &mut Vec<PathBuf>) {
    let sizes = dir.join("contents/images");
    if sizes.is_dir() {
        let mut all = Vec::new();
        gather(&sizes, 0, &mut all);
        out.extend(all.into_iter().max_by_key(|p| size(p).map_or(0, |(w, h)| w as u64 * h as u64)));
        return;
    }
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    for p in &all {
        let hidden = p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if !hidden && p.is_file() && is_picture(p) {
            out.push(p.clone());
        }
    }
    if deep > 0 {
        all.iter().filter(|p| p.is_dir()).for_each(|p| gather(p, deep - 1, out));
    }
}

fn of_system() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in ["/usr/share/wallpapers", "/usr/share/backgrounds"] {
        gather(Path::new(d), 2, &mut out);
    }
    out
}

/// What it is called on the page: the file, or the KDE wallpaper's folder.
fn name(p: &Path) -> String {
    let dir = p.parent().filter(|d| d.ends_with("contents/images")).and_then(|d| d.ancestors().nth(2)).and_then(|d| d.file_name());
    dir.or(p.file_stem()).map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// Only the file's head is read.
fn size(p: &Path) -> Option<(u32, u32)> {
    ImageReader::open(p).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// The right way up, as a camera marked it.
fn open(p: &Path) -> Result<DynamicImage> {
    let mut d = ImageReader::open(p)?.with_guessed_format()?.into_decoder()?;
    let up = d.orientation()?;
    let mut img = DynamicImage::from_decoder(d)?;
    img.apply_orientation(up);
    Ok(img)
}

/// How many times it has to be stretched to fill the biggest of screens.
fn stretch(of: (u32, u32), screens: &[(u32, u32)]) -> f32 {
    screens.iter().map(|s| (s.0 as f32 / of.0.max(1) as f32).max(s.1 as f32 / of.1.max(1) as f32)).fold(0.0, f32::max)
}

/// Stretched this much it is seen to be blurred.
const SMALL: f32 = 1.1;

fn small(of: (u32, u32), screens: &[(u32, u32)]) -> bool {
    stretch(of, screens) > SMALL
}

/// The same for the same file, until it is written again.
fn key(p: &Path, more: &str) -> String {
    let m = std::fs::metadata(p).ok();
    let at = m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let text = format!("{}\n{}\n{at}\n{more}", p.display(), m.map_or(0, |m| m.len()));
    // FNV-1a.
    let h = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{h:016x}")
}

// -------------------------------------------------------------- thumbnails

const THUMB: (u32, u32) = (320, 180);
/// Kept in memory; those not looked at for longest go first.
const KEPT: usize = 40;

#[derive(Default)]
struct Thumbs {
    /// None: cannot be read.
    all: HashMap<String, (Option<Pic>, Instant)>,
    /// The last asked for is made first.
    queue: Vec<String>,
    running: bool,
}

static THUMBS: Mutex<Option<Thumbs>> = Mutex::new(None);
static ASKED: Condvar = Condvar::new();
type Hear = Box<dyn Fn() + Send>;
static HEAR: Mutex<Vec<Hear>> = Mutex::new(Vec::new());

/// `f` is called when a thumbnail is ready.
pub fn hear(f: impl Fn() + Send + 'static) {
    lock(&HEAR).push(Box::new(f));
}

/// A small picture of a file; none yet: it is being made, ask again.
pub fn thumb(path: &str) -> Option<Pic> {
    let mut g = lock(&THUMBS);
    let t = g.get_or_insert_default();
    if let Some((pic, seen)) = t.all.get_mut(path) {
        *seen = Instant::now();
        return pic.clone();
    }
    if let Some(i) = t.queue.iter().position(|q| q == path) {
        let q = t.queue.remove(i);
        t.queue.push(q);
    } else {
        t.queue.push(path.to_owned());
        // Scrolled past long ago.
        if t.queue.len() > KEPT {
            t.queue.remove(0);
        }
    }
    if !t.running {
        t.running = std::thread::Builder::new().name("thumbs".into()).spawn(make_thumbs).is_ok();
    }
    ASKED.notify_one();
    None
}

fn make_thumbs() {
    let mut g = lock(&THUMBS);
    loop {
        let Some(path) = g.as_mut().and_then(|t| t.queue.last().cloned()) else {
            g = ASKED.wait(g).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        drop(g);
        let pic = small_one(Path::new(&path)).map_err(|e| log::warn!("thumbnail of {path}: {e:#}")).ok();
        g = lock(&THUMBS);
        if let Some(t) = g.as_mut() {
            t.queue.retain(|q| *q != path);
            t.all.insert(path, (pic, Instant::now()));
            while t.all.len() > KEPT {
                let Some(old) = t.all.iter().min_by_key(|(_, v)| v.1).map(|(k, _)| k.clone()) else { break };
                t.all.remove(&old);
            }
        }
        drop(g);
        lock(&HEAR).iter().for_each(|f| f());
        g = lock(&THUMBS);
    }
}

fn small_one(p: &Path) -> Result<Pic> {
    let dir = base("XDG_CACHE_HOME", ".cache").join("thumbs");
    let kept = dir.join(format!("{}.jpg", key(p, "")));
    let img = match open(&kept) {
        Ok(i) => i,
        Err(_) => {
            let i = open(p)?.resize_to_fill(THUMB.0, THUMB.1, FilterType::Triangle).to_rgb8();
            let i = DynamicImage::ImageRgb8(i);
            if let Err(e) = std::fs::create_dir_all(&dir).map_err(anyhow::Error::from).and_then(|_| save(&i, &kept, 88)) {
                log::warn!("{}: {e:#}", kept.display());
            }
            i
        }
    }
    .to_rgb8();
    Ok(Pic::new(egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw())))
}

/// Whole or not at all.
fn save(img: &DynamicImage, to: &Path, quality: u8) -> Result<()> {
    let tmp = to.with_extension(format!("{}.new", std::process::id()));
    let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, quality))?;
    f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    std::fs::rename(tmp, to)?;
    Ok(())
}

// ----------------------------------------------------------------- Upscayl

/// Its models: our name, its name, the size of the pieces it works in. Big
/// pieces on a weak GPU take so long that the driver resets it.
const MODELS: [(&str, &str, u32); 2] = [("photo", "upscayl-lite-4x", 128), ("art", "digital-art-4x", 100)];

const ENGINE_URL: &str = "https://github.com/upscayl/upscayl-ncnn/releases/download/20251207-174704/upscayl-bin-20251207-174704-linux.zip";
const MODELS_URL: &str = "https://raw.githubusercontent.com/upscayl/upscayl/v2.15.0/resources/models";
/// Name, bytes, SHA-256.
const FILES: [(&str, u64, &str); 5] = [
    ("engine.zip", 3952825, "a9fab3c770b62f2b7a35d8d6d61eb4e8b3aef79128b665c919d080b85a2292f2"),
    ("upscayl-lite-4x.bin", 2435272, "85ee266b632a765a725425ba6a5620c088c8aa2939a03063b2d83b3462724cc1"),
    ("upscayl-lite-4x.param", 5019, "22174924330297357434ad21ed0af7f4b820008d2a502b492754d130d4142714"),
    ("digital-art-4x.bin", 8943500, "fe01c269cfd10cdef8e018ab66ebe750cf79c7af4d1f9c16c737e1295229bacc"),
    ("digital-art-4x.param", 30290, "2b8fb6e0ae4d2d85704ca08c119a2f5ea40add4f2ecd512eb7f4cd44b6127ed4"),
];
/// No bigger than it takes to fill a 4K screen.
const MOST: (u32, u32) = (3840, 2160);
/// Bigger pictures kept.
const BIGGER: usize = 12;

fn engine() -> PathBuf {
    data().join("upscayl")
}

fn have_engine() -> bool {
    engine().join("upscayl-bin").is_file()
}

fn model(cfg: &Config) -> (&'static str, &'static str, u32) {
    MODELS.into_iter().find(|m| m.0 == cfg.wall_model).unwrap_or(MODELS[0])
}

/// Where the bigger one of this picture is, or will be.
fn bigger(p: &Path, cfg: &Config) -> PathBuf {
    data().join("walls").join(format!("{}.jpg", key(p, model(cfg).1)))
}

/// What is being done, in a file the settings page reads.
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Job {
    /// "fetch" or "improve".
    what: String,
    /// The bigger picture it makes.
    to: PathBuf,
    part: f32,
    pid: u32,
    error: String,
}

impl Job {
    fn file() -> PathBuf {
        data().join("job.json")
    }

    fn now() -> Job {
        std::fs::read(Job::file()).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
    }

    fn write(&self) {
        let f = Job::file();
        let tmp = f.with_extension("new");
        let done = serde_json::to_vec(self).map_err(std::io::Error::other).and_then(|t| std::fs::write(&tmp, t)).and_then(|_| std::fs::rename(&tmp, &f));
        if let Err(e) = done {
            log::warn!("{}: {e}", f.display());
        }
    }

    fn busy(&self) -> bool {
        let cmd = || std::fs::read(format!("/proc/{}/cmdline", self.pid)).unwrap_or_default();
        self.error.is_empty() && self.pid != 0 && cmd().split(|b| *b == 0).any(|a| a == b"wall")
    }

    fn failed(&self, to: &Path) -> bool {
        !self.error.is_empty() && self.to == to
    }
}

/// `pad-shell wall fetch | improve <file>`.
pub fn run(what: &str, file: Option<&str>) -> Result<()> {
    std::fs::create_dir_all(data())?;
    if Job::now().busy() {
        return Ok(());
    }
    let cfg = Config::load();
    let src = file.map(PathBuf::from);
    let mut job = Job { what: what.into(), pid: std::process::id(), ..Job::default() };
    if let Some(p) = &src {
        job.to = bigger(p, &cfg);
    }
    job.write();
    let done = match (what, &src) {
        ("fetch", _) => fetch(&mut job),
        ("improve", Some(p)) => improve(p, model(&cfg), &mut job),
        _ => bail!("wall fetch | improve <file>"),
    };
    if let Err(e) = &done {
        job.error = format!("{e:#}");
        job.write();
    } else {
        let _ = std::fs::remove_file(Job::file());
    }
    done
}

fn fetch(job: &mut Job) -> Result<()> {
    let dir = engine();
    let new = dir.with_extension("new");
    let _ = std::fs::remove_dir_all(&new);
    // It takes its models from a folder of this name only.
    std::fs::create_dir_all(new.join("models"))?;
    let all: u64 = FILES.iter().map(|f| f.1).sum();
    let mut done = 0;
    for (name, bytes, sum) in FILES {
        let to = if name == "engine.zip" { new.join(name) } else { new.join("models").join(name) };
        let url = if name == "engine.zip" { ENGINE_URL.to_owned() } else { format!("{MODELS_URL}/{name}") };
        let mut c = Command::new("curl")
            .args(["-fsSL", "--retry", "4", "--retry-all-errors", "--connect-timeout", "20", "--max-filesize", &(bytes * 2).to_string(), "-o"])
            .arg(&to)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("curl")?;
        let end = loop {
            if let Some(s) = c.try_wait()? {
                break s;
            }
            let got = std::fs::metadata(&to).map_or(0, |m| m.len()).min(bytes);
            job.part = (done + got) as f32 / all as f32;
            job.write();
            std::thread::sleep(Duration::from_millis(400));
        };
        if !end.success() {
            bail!("не скачалось: {name}");
        }
        let out = Command::new("sha256sum").arg(&to).output().context("sha256sum")?;
        if String::from_utf8_lossy(&out.stdout).split_whitespace().next() != Some(sum) {
            bail!("скачалось не то, что ожидалось: {name}");
        }
        done += bytes;
    }
    let zip = new.join("engine.zip");
    let ok = Command::new("bsdtar").arg("-xf").arg(&zip).arg("-C").arg(&new).args(["--strip-components", "1"]).status().context("bsdtar")?;
    let bin = new.join("upscayl-bin");
    if !ok.success() || !bin.is_file() {
        bail!("архив не распаковался");
    }
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))?;
    std::fs::remove_file(zip)?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(new, dir)?;
    Ok(())
}

/// "82,14%": of one.
fn percent(line: &str) -> Option<f32> {
    let v: f32 = line.trim().strip_suffix('%')?.replace(',', ".").parse().ok()?;
    Some((v / 100.0).clamp(0.0, 1.0))
}

fn improve(src: &Path, model: (&str, &str, u32), job: &mut Job) -> Result<()> {
    let dir = data().join("walls");
    std::fs::create_dir_all(&dir)?;
    // It knows nothing of a camera's marks, nor of some kinds of files:
    // give it plain pixels.
    let (given, made) = (dir.join("given.png"), dir.join("made.png"));
    let _ = std::fs::remove_file(&made);
    open(src)?.to_rgb8().save(&given)?;
    let mut c = Command::new("nice")
        .args(["-n", "10"])
        .arg(engine().join("upscayl-bin"))
        .arg("-i")
        .arg(&given)
        .arg("-o")
        .arg(&made)
        .arg("-m")
        .arg(engine().join("models"))
        .args(["-n", model.1, "-s", "4", "-t", &model.2.to_string()])
        // Frame generators and counters have no business here.
        .env("VK_LOADER_LAYERS_DISABLE", "~implicit~")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let (mut broke, mut line, mut told, mut last) = (false, Vec::new(), Instant::now(), String::new());
    if let Some(e) = c.stderr.take() {
        for b in std::io::BufReader::new(e).bytes() {
            let b = b?;
            if b != b'\n' && b != b'\r' {
                line.push(b);
                continue;
            }
            let l = String::from_utf8_lossy(&line).into_owned();
            line.clear();
            // It goes on over a lost GPU and calls it a success.
            if l.contains("failed -") && !broke {
                broke = true;
                log::warn!("upscayl: {l}");
                let _ = c.kill();
            }
            if let Some(p) = percent(&l)
                && told.elapsed() > Duration::from_millis(250)
            {
                told = Instant::now();
                job.part = p * 0.9;
                job.write();
            }
            if l.contains("Error") {
                last = l;
            }
        }
    }
    let ok = c.wait()?.success();
    let _ = std::fs::remove_file(&given);
    let img = if ok && !broke { open(&made).ok() } else { None };
    let _ = std::fs::remove_file(&made);
    if img.is_none() && !last.is_empty() {
        log::warn!("upscayl: {last}");
    }
    let Some(img) = img else { bail!("{}", if broke { "видеокарта не справилась" } else { "Upscayl не сделал картинку" }) };
    let k = (MOST.0 as f32 / img.width() as f32).max(MOST.1 as f32 / img.height() as f32);
    let img = if k < 1.0 {
        img.resize_exact((img.width() as f32 * k).round() as u32, (img.height() as f32 * k).round() as u32, FilterType::CatmullRom)
    } else {
        img
    };
    save(&DynamicImage::ImageRgb8(img.to_rgb8()), &job.to, 94)?;
    let mut all: Vec<_> = std::fs::read_dir(&dir)?.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    all.sort();
    let extra = all.len().saturating_sub(BIGGER);
    all.iter().take(extra).for_each(|(_, p)| drop(std::fs::remove_file(p)));
    Ok(())
}

// ---------------------------------------------------------------- the page

/// Monitors' real pixels, the way they stand.
fn screens() -> Vec<(u32, u32)> {
    let all: Value = crate::hypr::request_blocking("j/monitors").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    all.as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let (w, h) = (m["width"].as_u64().unwrap_or(0) as u32, m["height"].as_u64().unwrap_or(0) as u32);
            if m["transform"].as_u64().unwrap_or(0) % 2 == 1 { (h, w) } else { (w, h) }
        })
        .collect()
}

/// For the list of sections.
pub fn nav_value(l: &Lang) -> String {
    if Config::load().wallpaper.is_some() { String::new() } else { l.t("None", "Нет").to_owned() }
}

pub fn page(l: &Lang) -> Value {
    let cfg = Config::load();
    let screens = screens();
    let now = cfg.wallpaper.clone().unwrap_or_default();
    let mut items = Vec::new();
    let job = Job::now();
    let busy = job.busy();
    let mut again = busy;
    let is = size(&now);
    let low = is.is_some_and(|s| small(s, &screens));
    if let Some((w, h)) = is {
        let to = bigger(&now, &cfg);
        let better = low && cfg.wall_improve && to.is_file();
        let words = match (low, better) {
            (false, _) => format!("{w}×{h}"),
            (_, true) => format!("{w}×{h}, {}", l.t("improved", "улучшены")),
            _ => format!("{w}×{h}, {}", l.t("smaller than the screen", "меньше экрана")),
        };
        items.push(json!({ "type": "info", "label": name(&now), "value": words }));
        if low && cfg.wall_improve && !better && have_engine() {
            if job.failed(&to) {
                items.push(json!({ "type": "button", "id": "retry", "label": l.t("Could not improve it", "Улучшить не вышло"), "hint": job.error, "text": l.t("Again", "Ещё раз") }));
            } else {
                // The shell is at it, or about to be.
                again = true;
                let part = if busy && job.to == to { job.part } else { 0.0 };
                items.push(json!({ "type": "progress", "label": l.t("Improving", "Улучшаю"), "value": part, "hint": format!("{:.0}%", part * 100.0) }));
            }
        }
    } else if !now.as_os_str().is_empty() {
        items.push(json!({ "type": "info", "label": name(&now), "value": l.t("The picture cannot be read", "Картинка не читается") }));
    }
    if have_engine() {
        items.push(json!({ "type": "toggle", "id": "wall_improve", "label": l.t("Improve small pictures", "Улучшать мелкие картинки"), "value": cfg.wall_improve,
            "hint": l.t("By Upscayl, once per picture; the file itself is left as it is", "Через Upscayl, один раз для каждой; сам файл не меняется") }));
        items.push(json!({ "type": "choice", "id": "wall_model", "label": l.t("Improve as", "Улучшать как"), "value": model(&cfg).0, "disabled": !cfg.wall_improve,
            "options": [
                { "value": "photo", "label": l.t("Photo", "Фото") },
                { "value": "art", "label": l.t("Drawing", "Рисунок") },
            ] }));
    } else if busy && job.what == "fetch" {
        items.push(json!({ "type": "progress", "label": l.t("Getting Upscayl", "Скачиваю Upscayl"), "value": job.part, "hint": format!("{:.0}%", job.part * 100.0) }));
    } else {
        let mb = FILES.iter().map(|f| f.1).sum::<u64>() / 1_000_000;
        let hint = if job.what == "fetch" && !job.error.is_empty() {
            job.error.clone()
        } else {
            l.t("Upscayl draws in what small pictures lack; got from its authors on GitHub", "Upscayl дорисует мелким картинкам детали; скачается с GitHub авторов").to_owned()
        };
        items.push(json!({ "type": "button", "id": "fetch", "label": l.t("Improve small pictures", "Улучшать мелкие картинки"), "hint": hint,
            "text": format!("{} ({mb} {})", l.t("Get", "Скачать"), l.t("MB", "МБ")) }));
    }
    let option = |p: &PathBuf| {
        let s = size(p)?;
        let note = if small(s, &screens) { format!("{}×{}", s.0, s.1) } else { String::new() };
        Some(json!({ "value": p, "label": name(p), "note": note }))
    };
    let (dir, mut own) = (folder(), Vec::new());
    gather(&dir, 2, &mut own);
    let short = dir.strip_prefix(home()).map_or_else(|_| dir.display().to_string(), |d| format!("~/{}", d.display()));
    let sys = of_system();
    // Chosen elsewhere (by hand in the config): shown too.
    if is.is_some() && !own.contains(&now) && !sys.contains(&now) {
        own.insert(0, now.clone());
    }
    items.push(json!({ "type": "header", "text": format!("{}: {short}", l.t("Mine", "Мои")) }));
    if own.is_empty() {
        items.push(json!({ "type": "text", "text": l.t("Put pictures there (PNG, JPEG, WebP) and they will be here.", "Положите туда картинки (PNG, JPEG, WebP), и они появятся здесь.") }));
    }
    // What is chosen in the other list is nobody here.
    let value = |of: &[PathBuf]| if now.as_os_str().is_empty() || of.contains(&now) { json!(now) } else { json!("-") };
    let mut options = vec![json!({ "value": "", "label": l.t("No wallpaper", "Без обоев") })];
    options.extend(own.iter().filter_map(option));
    items.push(json!({ "type": "choice", "look": "pictures", "id": "wallpaper", "label": l.t("Mine", "Мои"), "value": value(&own), "options": options }));
    let options: Vec<Value> = sys.iter().filter_map(option).collect();
    if !options.is_empty() {
        items.push(json!({ "type": "header", "text": l.t("The system's", "Из системы") }));
        items.push(json!({ "type": "choice", "look": "pictures", "id": "wallpaper_system", "label": l.t("The system's", "Из системы"), "value": value(&sys), "options": options }));
    }
    if have_engine() {
        items.push(json!({ "type": "header", "text": "Upscayl" }));
        items.push(json!({ "type": "button", "id": "drop", "label": l.t("Remove Upscayl", "Удалить Upscayl"), "text": l.t("Remove", "Удалить"), "danger": true,
            "hint": l.t("Pictures already improved stay", "Уже улучшенные картинки останутся") }));
    }
    let mut page = json!({ "title": l.t("Wallpaper", "Обои"), "items": items });
    if again {
        page["refresh"] = json!(700);
    }
    page
}

pub fn set(l: &Lang, id: &str, v: &Value) -> Value {
    let done = match id {
        "wallpaper" | "wallpaper_system" => match v.as_str().unwrap_or_default() {
            "" => config::set("wallpaper", toml_edit::Item::None),
            p if size(Path::new(p)).is_some() => config::set("wallpaper", toml_edit::value(p)),
            _ => Err(anyhow::anyhow!("{}", l.t("the picture cannot be read", "картинка не читается"))),
        },
        "wall_improve" => config::set(id, toml_edit::value(v.as_bool().unwrap_or(true))),
        "wall_model" => config::set(id, toml_edit::value(v.as_str().unwrap_or("photo"))),
        _ => return json!({}),
    };
    match done {
        Ok(()) => json!({}),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

pub fn press(l: &Lang, id: &str) -> Value {
    let args: Vec<String> = match id {
        "fetch" => vec!["fetch".into()],
        "retry" => match Config::load().wallpaper {
            Some(p) => vec!["improve".into(), p.to_string_lossy().into_owned()],
            None => return json!({}),
        },
        "drop" => {
            return match std::fs::remove_dir_all(engine()) {
                Ok(()) => json!({}),
                Err(e) => json!({ "error": e.to_string() }),
            };
        }
        _ => return json!({}),
    };
    // The old failure is not to be seen while the new try starts.
    let _ = std::fs::remove_file(Job::file());
    let me = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "pad-shell".into());
    // On its own: this process ends with the answer.
    let mut all = vec!["--user", "--collect", "--quiet", &me, "wall"];
    all.extend(args.iter().map(String::as_str));
    let (ok, e) = crate::lenta_net::act("systemd-run", &all, 5);
    if !ok {
        return json!({ "error": format!("{}: {e}", l.t("Not started", "Не запустилось")) });
    }
    let from = Instant::now();
    while !Job::now().busy() && from.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(30));
    }
    json!({})
}

// --------------------------------------------------------------- the layer

/// For the app switcher's background: `Some` once, when it changed.
static BEHIND: Mutex<Option<Option<egui::ColorImage>>> = Mutex::new(None);

/// The picture blurred by `sigma` of its pixels, and small: it is stretched
/// back when drawn.
pub fn soften(img: &egui::ColorImage, sigma: f32) -> egui::ColorImage {
    let [w, h] = img.size;
    // So much smaller first: less to do, and not to be seen after the blur.
    let k = ((sigma / 3.0).round() as usize).clamp(1, w.min(h).max(1));
    let (sw, sh) = (w.div_ceil(k), h.div_ceil(k));
    let mut px = Vec::with_capacity(sw * sh);
    for y in 0..sh {
        for x in 0..sw {
            let (mut sum, mut n) = ([0f32; 3], 0f32);
            for yy in y * k..((y + 1) * k).min(h) {
                for c in &img.pixels[yy * w + x * k..yy * w + ((x + 1) * k).min(w)] {
                    sum = [sum[0] + c.r() as f32, sum[1] + c.g() as f32, sum[2] + c.b() as f32];
                    n += 1.0;
                }
            }
            px.push(sum.map(|v| v / n));
        }
    }
    // Three boxes make a bell: so wide each.
    let s = sigma / k as f32;
    let r = (((4.0 * s * s + 1.0).sqrt() - 1.0) / 2.0).round().max(1.0) as isize;
    for _ in 0..3 {
        px = crate::lock::blur_pass(&px, sw, sh, r, true);
        px = crate::lock::blur_pass(&px, sw, sh, r, false);
    }
    let px = px.iter().map(|p| egui::Color32::from_rgb(p[0].round() as u8, p[1].round() as u8, p[2].round() as u8));
    egui::ColorImage::new([sw, sh], px.collect())
}

pub fn behind() -> Option<Option<egui::ColorImage>> {
    lock(&BEHIND).take()
}

/// The accent taken from the wallpaper (accent, focus frame, light accent),
/// and how many times it was taken: the theme looks again when that grows.
static ACCENT: Mutex<(u64, Option<[(u8, u8, u8); 3]>)> = Mutex::new((0, None));

pub fn accent() -> (u64, Option<[(u8, u8, u8); 3]>) {
    let a = *lock(&ACCENT);
    if a.0 > 0 {
        return a;
    }
    // Another process (the settings' module): as the shell saved it.
    match std::fs::read_to_string(accent_file()) {
        Ok(t) => (1, parse_accent(&t)),
        Err(_) => a,
    }
}

/// Where the shell keeps it for its other processes: "r g b" three lines,
/// or "none" for a grey picture.
fn accent_file() -> PathBuf {
    crate::profile::state_dir().join("wall-accent")
}

fn parse_accent(t: &str) -> Option<[(u8, u8, u8); 3]> {
    let c: Vec<(u8, u8, u8)> = t
        .lines()
        .filter_map(|l| {
            let v: Vec<u8> = l.split_whitespace().filter_map(|n| n.parse().ok()).collect();
            (v.len() == 3).then(|| (v[0], v[1], v[2]))
        })
        .collect();
    c.try_into().ok()
}

fn take_accent(img: &DynamicImage) {
    let a = accent_of(img);
    {
        let mut g = lock(&ACCENT);
        if g.1 == a && g.0 > 0 {
            return;
        }
        *g = (g.0 + 1, a);
    }
    let text = a.map_or("none\n".to_owned(), |c| c.iter().map(|(r, g, b)| format!("{r} {g} {b}\n")).collect());
    let path = accent_file();
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("wallpaper: its colour: {e}");
    }
    crate::theme::wall_changed();
}

/// The wallpaper's own colour, as Material's dynamic colour does it in
/// short: the hue that most of the colourful pixels share (grey, very dark
/// and very light ones left out), made as light and as strong as the
/// built-in accents are, so text on it and frames in it read the same.
/// None for a grey picture.
pub fn accent_of(img: &DynamicImage) -> Option<[(u8, u8, u8); 3]> {
    let small = img.resize_exact(96, 96, FilterType::Triangle).to_rgb8();
    const BINS: usize = 36;
    let mut score = [0f32; BINS];
    let mut sat = [0f32; BINS];
    for p in small.pixels() {
        let (h, s, v) = hsv(p[0], p[1], p[2]);
        if s < 0.18 || !(0.18..=0.98).contains(&v) {
            continue;
        }
        let w = s * v.sqrt();
        let b = ((h / 360.0 * BINS as f32) as usize).min(BINS - 1);
        score[b] += w;
        sat[b] += s * w;
    }
    // Neighbouring bins count with each one: a hue split in two still wins.
    let near = |i: usize| score[(i + BINS - 1) % BINS] * 0.5 + score[i] + score[(i + 1) % BINS] * 0.5;
    let best = (0..BINS).max_by(|a, b| near(*a).total_cmp(&near(*b)))?;
    let total: f32 = score.iter().sum();
    // Too little colour in it: no accent of its own.
    if total < 96.0 * 96.0 * 0.03 || score[best] <= 0.0 {
        return None;
    }
    let hue = (best as f32 + 0.5) * 360.0 / BINS as f32;
    let s = (sat[best] / score[best]).clamp(0.4, 0.72);
    let k = s / 0.72;
    Some([hsl(hue, s, 0.56), hsl(hue, (1.0 * k).max(0.6), 0.79), hsl(hue, (0.84 * k).max(0.5), 0.75)])
}

fn hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let h = if d <= 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, if max <= 0.0 { 0.0 } else { d / max }, max)
}

fn hsl(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 % 6 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let u = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    (u(r), u(g), u(b))
}

fn tell_behind(img: Option<&DynamicImage>) {
    let img = img.map(|i| {
        let i = if i.width() > 1920 { i.resize(1920, 1920, FilterType::Triangle) } else { i.clone() }.to_rgb8();
        egui::ColorImage::from_rgb([i.width() as usize, i.height() as usize], i.as_raw())
    });
    *lock(&BEHIND) = Some(img);
}

struct Sheet {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    viewport: Option<wp_viewport::WpViewport>,
    /// As Hyprland lays it out; none till it says.
    size: Option<(u32, u32)>,
    /// The pixels drawn, and where they are.
    px: (u32, u32),
    _pool: Option<(SlotPool, Buffer)>,
}

impl Drop for Sheet {
    fn drop(&mut self) {
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
    }
}

struct Walls {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    viewporter: Option<wp_viewporter::WpViewporter>,
    shm: Shm,
    sheets: Vec<Sheet>,
    /// The file on the screens, and behind the switcher.
    shown: Option<PathBuf>,
    behind: Option<PathBuf>,
    me: channel::Sender<()>,
    /// Something to look at after the events at hand.
    look: bool,
    /// Sheets not drawn yet, or of another size now.
    draw: bool,
    at_work: bool,
}

pub fn spawn() -> Result<()> {
    if let Err(e) = std::fs::create_dir_all(folder()) {
        log::warn!("{}: {e}", folder().display());
    }
    let (tx, rx) = channel::channel();
    let files = tx.clone();
    std::thread::Builder::new().name("wall-files".into()).spawn(move || {
        // The settings, the engine, the pictures made bigger.
        let dirs = [config::path().parent().map(Path::to_owned), Some(data()), Some(data().join("walls"))];
        if let Err(e) = crate::bar::watch(dirs.into_iter().flatten(), || files.send(()).is_ok()) {
            log::warn!("wallpaper: watching the settings: {e}");
        }
    })?;
    std::thread::Builder::new().name("wall".into()).spawn(move || {
        if let Err(e) = live(tx, rx) {
            log::error!("wallpaper: {e:#}");
        }
    })?;
    Ok(())
}

fn live(me: channel::Sender<()>, rx: channel::Channel<()>) -> Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Walls>(&conn)?;
    let qh = queue.handle();
    let mut w = Walls {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        shm: Shm::bind(&globals, &qh)?,
        sheets: Vec::new(),
        shown: None,
        behind: None,
        me,
        look: true,
        draw: false,
        at_work: false,
    };
    let mut event_loop = EventLoop::<Walls>::try_new()?;
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    event_loop.handle().insert_source(rx, |_, _, w: &mut Walls| w.look = true).map_err(|e| anyhow::anyhow!("{e}"))?;
    // The monitors are known after the first answers.
    event_loop.dispatch(Some(Duration::from_millis(200)), &mut w)?;
    loop {
        if std::mem::take(&mut w.look) {
            w.settings(&qh);
        }
        if std::mem::take(&mut w.draw) {
            w.paint();
        }
        conn.flush()?;
        event_loop.dispatch(None, &mut w)?;
    }
}

impl Walls {
    /// A monitor's real pixels, the way it stands.
    fn pixels(&self, o: &wl_output::WlOutput) -> Option<(u32, u32)> {
        let i = self.outputs.info(o)?;
        let m = i.modes.iter().find(|m| m.current)?;
        let (w, h) = (m.dimensions.0.max(1) as u32, m.dimensions.1.max(1) as u32);
        let side = matches!(
            i.transform,
            wl_output::Transform::_90 | wl_output::Transform::_270 | wl_output::Transform::Flipped90 | wl_output::Transform::Flipped270
        );
        Some(if side { (h, w) } else { (w, h) })
    }

    /// The file to show for this one: itself, or the bigger one made of it
    /// (which is set off to be made, if it is not there).
    fn best(&mut self, p: PathBuf, cfg: &Config) -> PathBuf {
        let screens: Vec<_> = self.outputs.outputs().filter_map(|o| self.pixels(&o)).collect();
        if !cfg.wall_improve || !size(&p).is_some_and(|s| small(s, &screens)) {
            return p;
        }
        let to = bigger(&p, cfg);
        if to.is_file() {
            return to;
        }
        let job = Job::now();
        if have_engine() && !self.at_work && !job.busy() && !job.failed(&to) {
            let (me, src) = (self.me.clone(), p.clone());
            let work = move || {
                let done = Command::new("/proc/self/exe").args(["wall", "improve"]).arg(&src).stdin(Stdio::null()).status();
                log::info!("wallpaper {} made bigger: {done:?}", src.display());
                let _ = me.send(());
            };
            self.at_work = std::thread::Builder::new().name("wall-work".into()).spawn(work).is_ok();
        }
        p
    }

    fn settings(&mut self, qh: &QueueHandle<Walls>) {
        if self.at_work && !Job::now().busy() {
            self.at_work = false;
        }
        let cfg = Config::load();
        let want = cfg.wallpaper.clone().filter(|p| p.is_file()).map(|p| self.best(p, &cfg));
        // Behind the switcher also the one another program shows.
        let behind = want.clone().or_else(|| cfg.wallpaper());
        if behind != self.behind {
            self.behind = behind;
            if self.behind != want {
                tell_behind(self.behind.as_deref().and_then(|p| open(p).ok()).as_ref());
            }
        }
        if want != self.shown {
            self.shown = want;
            self.sheets.iter_mut().for_each(|s| s.px = (0, 0));
            self.draw = true;
        }
        if self.shown.is_none() {
            self.sheets.clear();
            return;
        }
        let outs: Vec<_> = self.outputs.outputs().collect();
        for o in outs {
            if !self.sheets.iter().any(|s| s.output == o) {
                self.add(qh, o);
            }
        }
    }

    fn add(&mut self, qh: &QueueHandle<Walls>, output: wl_output::WlOutput) {
        let surface = self.compositor.create_surface(qh);
        // Nothing is pressed on it.
        if let Ok(none) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
            surface.set_input_region(Some(none.wl_region()));
        }
        let viewport = self.viewporter.as_ref().map(|v| v.get_viewport(&surface, qh, ()));
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Background, Some("pad-shell-wall"), Some(&output));
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.sheets.push(Sheet { output, layer, viewport, size: None, px: (0, 0), _pool: None });
    }

    fn paint(&mut self) {
        let Some(path) = self.shown.clone() else { return };
        let todo: Vec<(usize, (u32, u32), (u32, u32))> = self
            .sheets
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let size = s.size?;
                // Without a viewport the pixels are the points.
                let px = if s.viewport.is_some() { self.pixels(&s.output)? } else { size };
                (px != s.px).then_some((i, size, px))
            })
            .collect();
        if todo.is_empty() {
            return;
        }
        let t = Instant::now();
        let img = match open(&path) {
            Ok(i) => i,
            Err(e) => return log::warn!("wallpaper {}: {e:#}", path.display()),
        };
        for (i, size, px) in todo {
            if let Err(e) = self.put(i, &img, size, px) {
                log::warn!("wallpaper {}: {e:#}", path.display());
            }
        }
        tell_behind(Some(&img));
        take_accent(&img);
        log::info!("wallpaper {} ({}x{}, {:?})", path.display(), img.width(), img.height(), t.elapsed());
    }

    fn put(&mut self, i: usize, img: &DynamicImage, size: (u32, u32), (w, h): (u32, u32)) -> Result<()> {
        let fit = if (img.width(), img.height()) == (w, h) { img.to_rgb8() } else { img.resize_to_fill(w, h, FilterType::CatmullRom).to_rgb8() };
        let (iw, ih, stride) = (w as i32, h as i32, w as i32 * 4);
        let mut pool = SlotPool::new((stride * ih) as usize, &self.shm)?;
        let (buffer, canvas) = pool.create_buffer(iw, ih, stride, wl_shm::Format::Xrgb8888)?;
        for (to, p) in canvas.chunks_exact_mut(4).zip(fit.pixels()) {
            to.copy_from_slice(&[p[2], p[1], p[0], 255]);
        }
        if let Some(name) = self.outputs.info(&self.sheets[i].output).and_then(|o| o.name) {
            let b = Backdrop { w: w as usize, h: h as usize, k: w as f32 / size.0.max(1) as f32, rgb: fit.into_raw() };
            BACKDROPS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(name, std::sync::Arc::new(b));
        }
        let s = &mut self.sheets[i];
        let surface = s.layer.wl_surface();
        if let Some(v) = &s.viewport {
            v.set_destination(size.0 as i32, size.1 as i32);
        }
        buffer.attach_to(surface)?;
        surface.damage_buffer(0, 0, iw, ih);
        surface.commit();
        s.px = (w, h);
        s._pool = Some((pool, buffer));
        Ok(())
    }
}

impl CompositorHandler for Walls {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Walls {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    // A bigger screen may want the picture improved.
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.look = true;
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        (self.look, self.draw) = (true, true);
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.sheets.retain(|s| s.output != output);
    }
}

impl LayerShellHandler for Walls {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.sheets.retain(|s| s.layer.wl_surface() != layer.wl_surface());
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let Some(s) = self.sheets.iter_mut().find(|s| s.layer.wl_surface() == layer.wl_surface()) else { return };
        let size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
        if s.size != Some(size) {
            s.size = Some(size);
            s.px = (0, 0);
        }
        self.draw = true;
    }
}

impl ShmHandler for Walls {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Walls {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Walls);
delegate_output!(Walls);
delegate_layer!(Walls);
delegate_shm!(Walls);
delegate_registry!(Walls);
delegate_noop!(Walls: ignore wp_viewporter::WpViewporter);
delegate_noop!(Walls: ignore wp_viewport::WpViewport);

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(f: impl Fn(u32, u32) -> [u8; 3]) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(200, 120, |x, y| image::Rgb(f(x, y))))
    }

    #[test]
    fn softened_is_as_bright_and_without_edges() {
        let px = (0..200 * 100).map(|i| if i % 200 < 100 { egui::Color32::BLACK } else { egui::Color32::WHITE });
        let img = egui::ColorImage::new([200, 100], px.collect());
        for sigma in [1.5, 4.0, 12.0] {
            let s = soften(&img, sigma);
            let row = &s.pixels[..s.size[0]];
            assert!(row[0].r() == 0 && row[s.size[0] - 1].r() == 255, "{sigma}: the far sides stay");
            assert!(row.windows(2).all(|p| p[0].r() <= p[1].r()));
            let step = row.windows(2).map(|p| p[1].r() - p[0].r()).max().unwrap();
            assert!(step < 100, "{sigma}: {step}");
            let mean = row.iter().map(|p| p.r() as f32).sum::<f32>() / row.len() as f32;
            assert!((mean - 127.5).abs() < 4.0, "{sigma}: {mean}");
        }
    }

    #[test]
    fn the_colour_kept_for_the_others() {
        assert_eq!(parse_accent("70 120 220\n150 190 255\n140 175 245\n"), Some([(70, 120, 220), (150, 190, 255), (140, 175, 245)]));
        assert_eq!(parse_accent("none\n"), None);
        assert_eq!(parse_accent("1 2\n"), None);
    }

    #[test]
    fn the_wallpapers_own_colour() {
        let blue = accent_of(&picture(|x, _| if x < 150 { [30, 50, 200] } else { [10, 10, 12] })).unwrap();
        let h = hsv(blue[0].0, blue[0].1, blue[0].2).0;
        assert!((215.0..245.0).contains(&h), "{blue:?} {h}");
        // As light as the built-in accents: text on it reads the same.
        let (_, _, v) = hsv(blue[0].0, blue[0].1, blue[0].2);
        assert!((0.7..0.95).contains(&v), "{blue:?}");
        assert!(blue[1].0 > blue[0].0 && blue[1].2 >= blue[0].2, "the frame lighter: {blue:?}");
        let orange = accent_of(&picture(|_, y| if y < 80 { [230, 120, 30] } else { [40, 40, 40] })).unwrap();
        let h = hsv(orange[0].0, orange[0].1, orange[0].2).0;
        assert!((15.0..40.0).contains(&h), "{orange:?} {h}");
        // Grey: none of its own.
        assert_eq!(accent_of(&picture(|x, y| { let g = ((x + y) % 255) as u8; [g, g, g] })), None);
        // A little red in much grey still gives red, not grey.
        let red = accent_of(&picture(|x, y| if x < 40 && y < 40 { [200, 30, 40] } else { [90, 92, 95] })).unwrap();
        let h = hsv(red[0].0, red[0].1, red[0].2).0;
        assert!(!(20.0..340.0).contains(&h), "{red:?} {h}");
    }

    #[test]
    fn small_is_what_must_be_stretched() {
        let ally = [(1920, 1080)];
        assert!(!small((1920, 1080), &ally));
        assert!(!small((1800, 1080), &ally));
        assert!(small((1280, 720), &ally));
        // Wide enough, but too low.
        assert!(small((3440, 700), &ally));
        // Another screen joins.
        assert!(small((1920, 1080), &[(1920, 1080), (3840, 2160)]));
        // No screens known: nothing to say.
        assert!(!small((10, 10), &[]));
    }

    #[test]
    fn upscayl_tells_how_far_it_is() {
        assert_eq!(percent("82,14%"), Some(0.8214));
        assert_eq!(percent(" 100.00%"), Some(1.0));
        assert_eq!(percent("vkQueueSubmit failed -4"), None);
    }

    #[test]
    fn folders_of_pictures() {
        let root = std::env::temp_dir().join(format!("pad-shell-wall-{}", std::process::id()));
        let kde = root.join("Next/contents/images");
        std::fs::create_dir_all(&kde).unwrap();
        for (p, w, h) in [(root.join("b.png"), 4, 3), (root.join("A.PNG"), 4, 3), (kde.join("8x6.png"), 8, 6), (kde.join("16x12.png"), 16, 12)] {
            image::RgbImage::new(w, h).save_with_format(p, image::ImageFormat::Png).unwrap();
        }
        std::fs::write(root.join("notes.txt"), "").unwrap();
        let mut all = Vec::new();
        gather(&root, 2, &mut all);
        let names: Vec<_> = all.iter().map(|p| name(p)).collect();
        let big = size(&all[2]);
        let key1 = key(&all[0], "x");
        let key2 = key(&all[0], "y");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(names, ["A", "b", "Next"]);
        assert_eq!(big, Some((16, 12)));
        assert_ne!(key1, key2);
    }
}
