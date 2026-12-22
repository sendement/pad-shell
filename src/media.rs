//! What plays now, in whatever program (MPRIS): for the panel's player and
//! the keyboard's media keys. Asked about only while the panel shows it.

use crate::icons::Pic;
use crate::polkit::plain;
use crate::settings::{Kind, Line};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zbus::proxy::CacheProperties;
use zbus::{Connection, OwnedVariant, Proxy, Variant};

pub const PAGE: &str = "media";
const NAME: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PIC: u32 = 192;
/// A cover is not bigger.
const MOST: u64 = 8 << 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    pub bus: String,
    pub app: String,
    pub title: String,
    pub artist: String,
    /// The cover's address, and itself once here.
    url: String,
    pub pic: Option<Pic>,
    pub playing: bool,
    /// Microseconds, as they were then.
    pos: i64,
    pub len: i64,
    at: Instant,
    pub next: bool,
    pub prev: bool,
    pub seek: bool,
}

impl Player {
    /// Seconds in, now.
    pub fn now(&self) -> f32 {
        let on = if self.playing { self.at.elapsed().as_micros() as i64 } else { 0 };
        let p = self.pos + on;
        (if self.len > 0 { p.min(self.len) } else { p }).max(0) as f32 / 1e6
    }
}

#[derive(Debug)]
enum Work {
    Look,
    /// A player's bus name ("" for the one that plays), and what to do.
    Do(String, &'static str),
}

static ALL: Mutex<Vec<Player>> = Mutex::new(Vec::new());
static COVERS: Mutex<Vec<(String, Option<Pic>)>> = Mutex::new(Vec::new());
static TO: Mutex<Option<UnboundedSender<Work>>> = Mutex::new(None);
static WATCHED: AtomicBool = AtomicBool::new(false);
type Ear = Box<dyn Fn() + Send>;
static EAR: Mutex<Option<Ear>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn send(w: Work) {
    if let Some(t) = &*lock(&TO) {
        let _ = t.send(w);
    }
}

pub fn watch(on: bool) {
    if !WATCHED.swap(on, Ordering::Relaxed) && on {
        send(Work::Look);
    }
}

/// The one that plays; paused, the one that did (`last`), while it is there.
pub fn now(last: Option<&str>) -> Option<Player> {
    let all = lock(&ALL);
    let p = all.iter().find(|p| p.playing).or_else(|| all.iter().find(|p| Some(p.bus.as_str()) == last))?;
    let pic = lock(&COVERS).iter().find(|c| c.0 == p.url).and_then(|c| c.1.clone());
    Some(Player { pic, ..p.clone() })
}

pub fn hear(f: impl Fn() + Send + 'static) {
    *lock(&EAR) = Some(Box::new(f));
}

pub fn tell() {
    if let Some(f) = &*lock(&EAR) {
        f();
    }
}

/// "play" (or pause), "next", "prev", "back", "ahead".
pub fn act(bus: &str, what: &'static str) {
    send(Work::Do(bus.to_owned(), what));
}

pub fn spawn() {
    tokio::spawn(async {
        if let Err(e) = run().await {
            log::warn!("players: {e:#}");
        }
    });
}

async fn run() -> Result<()> {
    let conn = Connection::session().await?;
    let (tx, mut rx) = unbounded_channel();
    *lock(&TO) = Some(tx);
    let mut names = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            w = rx.recv() => {
                let Some(w) = w else { return Ok(()) };
                if let Work::Do(bus, what) = w {
                    if bus.is_empty() || lock(&ALL).iter().all(|p| p.bus != bus) {
                        look(&conn, &mut names).await;
                    }
                    let to = lock(&ALL).iter().find(|p| bus.is_empty() || p.bus == bus).map(|p| p.bus.clone());
                    let Some(to) = to else { continue };
                    match tokio::time::timeout(Duration::from_secs(3), work(&conn, &to, what)).await {
                        Ok(Err(e)) => log::info!("player: {what}: {e:#}"),
                        Err(_) => log::info!("player: {what}: no answer"),
                        Ok(Ok(())) => {}
                    }
                    // It tells of the new song a moment later.
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                look(&conn, &mut names).await;
            }
            _ = tick.tick(), if WATCHED.load(Ordering::Relaxed) => look(&conn, &mut names).await,
        }
    }
}

async fn proxy<'a>(conn: &Connection, bus: &'a str, what: &'static str) -> Result<Proxy<'a>> {
    Ok(zbus::proxy::Builder::new(conn).destination(bus).path(PATH).interface(what).cache_properties(CacheProperties::No).build().await?)
}

async fn work(conn: &Connection, bus: &str, what: &str) -> Result<()> {
    let p = proxy(conn, bus, PLAYER).await?;
    match what {
        "play" => p.call::<_, _, ()>("PlayPause", &()).await?,
        "next" => p.call::<_, _, ()>("Next", &()).await?,
        "prev" => p.call::<_, _, ()>("Previous", &()).await?,
        "back" => p.call::<_, _, ()>("Seek", &(-10_000_000i64,)).await?,
        "ahead" => p.call::<_, _, ()>("Seek", &(10_000_000i64,)).await?,
        _ => {}
    }
    Ok(())
}

type Props = HashMap<String, OwnedVariant>;

async fn props(conn: &Connection, bus: &str, of: &str) -> Result<Props> {
    let p = proxy(conn, bus, "org.freedesktop.DBus.Properties").await?;
    Ok(tokio::time::timeout(Duration::from_millis(1500), p.call("GetAll", &(of,))).await??)
}

/// All of them anew, those that play first.
async fn look(conn: &Connection, names: &mut HashMap<String, String>) {
    let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else { return };
    let Ok(list) = dbus.list_names().await else { return };
    let mut all = Vec::new();
    for bus in list.iter().map(|n| n.as_str()).filter(|n| n.strip_prefix(NAME).is_some_and(|r| r.starts_with('.') && r != ".playerctld")) {
        let Ok(p) = props(conn, bus, PLAYER).await else { continue };
        if !names.contains_key(bus) {
            let name = props(conn, bus, NAME).await.ok().and_then(|p| text(p.get("Identity")?)).unwrap_or_default();
            names.insert(bus.to_owned(), plain(&name, 40));
        }
        all.push(player(bus, names.get(bus).cloned().unwrap_or_default(), &p));
    }
    names.retain(|b, _| all.iter().any(|p: &Player| p.bus == *b));
    // Nothing in it and silent: a browser with no video.
    all.retain(|p| p.playing || !p.title.is_empty());
    all.sort_by_key(|p| (!p.playing, p.bus.clone()));
    for p in &all {
        cover(&p.url);
    }
    *lock(&ALL) = all;
    tell();
}

fn text(v: &Variant) -> Option<String> {
    match v {
        Variant::Str(s) => Some(s.as_str().to_owned()),
        Variant::ObjectPath(o) => Some(o.as_str().to_owned()),
        Variant::Array(a) => Some(a.inner().iter().filter_map(text).collect::<Vec<_>>().join(", ")),
        _ => None,
    }
}

fn int(v: &Variant) -> Option<i64> {
    match v {
        Variant::I64(n) => Some(*n),
        Variant::U64(n) => i64::try_from(*n).ok(),
        Variant::I32(n) => Some(*n as i64),
        Variant::U32(n) => Some(*n as i64),
        Variant::F64(n) => Some(*n as i64),
        _ => None,
    }
}

fn player(bus: &str, app: String, p: &Props) -> Player {
    let meta: Props = p.get("Metadata").and_then(|m| Props::try_from(m.clone()).ok()).unwrap_or_default();
    let words = |k: &str| meta.get(k).and_then(|v| text(v)).unwrap_or_default();
    let can = |k: &str| matches!(p.get(k).map(|v| &**v), Some(Variant::Bool(true)));
    Player {
        bus: bus.to_owned(),
        app,
        title: plain(&words("xesam:title"), 160),
        artist: plain(&words("xesam:artist"), 120),
        url: words("mpris:artUrl"),
        pic: None,
        playing: p.get("PlaybackStatus").and_then(|v| text(v)).as_deref() == Some("Playing"),
        pos: p.get("Position").and_then(|v| int(v)).unwrap_or(0),
        len: meta.get("mpris:length").and_then(|v| int(v)).unwrap_or(0),
        at: Instant::now(),
        next: can("CanGoNext"),
        prev: can("CanGoPrevious"),
        seek: can("CanSeek"),
    }
}

/// "file:///a%20b" as a path.
fn path(url: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let b = url.strip_prefix("file://")?.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| std::str::from_utf8(b.get(i + 1..i + 3)?).ok().and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    Some(std::ffi::OsString::from_vec(out).into())
}

/// Fetch a cover, once.
fn cover(url: &str) {
    if url.is_empty() || lock(&COVERS).iter().any(|c| c.0 == url) {
        return;
    }
    {
        let mut c = lock(&COVERS);
        c.push((url.to_owned(), None));
        if c.len() > 12 {
            c.remove(0);
        }
    }
    let url = url.to_owned();
    tokio::task::spawn_blocking(move || {
        let data = if let Some(p) = path(&url) {
            let small = std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() <= MOST);
            small.then(|| std::fs::read(p).ok()).flatten()
        } else if url.starts_with("https://") {
            let out = std::process::Command::new("curl")
                .args(["-sfL", "--proto", "=https", "--max-time", "8", "--max-filesize", &MOST.to_string(), "--url", &url])
                .output();
            out.ok().filter(|o| o.status.success()).map(|o| o.stdout)
        } else {
            None
        };
        let Some(img) = data.and_then(|d| image::load_from_memory(&d).ok()) else { return };
        let img = img.resize_to_fill(PIC, PIC, image::imageops::FilterType::Triangle).to_rgba8();
        let pic = Pic::new(egui::ColorImage::from_rgba_unmultiplied([PIC as usize, PIC as usize], &img));
        if let Some(c) = lock(&COVERS).iter_mut().find(|c| c.0 == url) {
            c.1 = Some(pic);
        }
        tell();
    });
}

pub fn page() -> Vec<Line> {
    let line = |key: String, label: &str, kind: Kind| Line { key, label: label.into(), hint: String::new(), off: false, kind };
    let covers = lock(&COVERS);
    let all: Vec<Line> = lock(&ALL)
        .iter()
        .map(|p| {
            let mut p = p.clone();
            p.pic = covers.iter().find(|c| c.0 == p.url).and_then(|c| c.1.clone());
            line(format!("play:{}", p.bus), "", Kind::Player(Box::new(p)))
        })
        .collect();
    if all.is_empty() {
        return vec![line("none".into(), "Сейчас ничего не играет. Включите музыку или видео в любой программе: управлять можно будет отсюда.", Kind::Text)];
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_on_disk() {
        assert_eq!(path("file:///tmp/a%20b%D0%B0.png"), Some("/tmp/a bа.png".into()));
        assert_eq!(path("file:///tmp/100%.png"), Some("/tmp/100%.png".into()));
        assert_eq!(path("https://x/y.png"), None);
    }

    #[test]
    fn the_time_goes_on_while_it_plays() {
        let mut p = player("b", "A".into(), &HashMap::new());
        (p.pos, p.len, p.at) = (5_000_000, 6_000_000, Instant::now() - Duration::from_secs(9));
        assert_eq!(p.now(), 5.0);
        p.playing = true;
        assert_eq!(p.now(), 6.0);
    }
}
