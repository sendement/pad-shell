//! Notifications: we are the session's org.freedesktop.Notifications. They
//! are kept here (in memory only) till opened or put away; the panel lists
//! them, `popup.rs` shows the new ones for a moment.

use crate::hypr::Hypr;
use crate::icons::{self, Pic};
use crate::polkit::plain;
use crate::settings::{Kind, Line};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::fdo::RequestNameFlags;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, OwnedVariant, Variant};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// Older ones go.
const KEEP: usize = 100;
pub const PIC: u32 = 96;

#[derive(Debug, Clone)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub pic: Option<Pic>,
    pub title: String,
    pub body: String,
    /// Key, words; the one that stands for a tap is `default`.
    pub actions: Vec<(String, String)>,
    pub default: bool,
    /// 0 low, 1 normal, 2 critical.
    pub urgency: u8,
    pub at: SystemTime,
    pub read: bool,
    /// From our settings, to see how they look: shown whatever the rules.
    pub sample: bool,
    /// Its program asked for no sound (it makes its own, most likely).
    pub quiet: bool,
    /// Not kept once shown.
    transient: bool,
    /// Stays after an action.
    resident: bool,
    /// Whose: the bus name that hears of it, its process, its names.
    owner: String,
    pid: Option<u32>,
    names: Vec<String>,
    /// Steam's own number of it: opened through steamnotes.rs.
    steam: Option<u32>,
}

/// What is wanted done with one.
#[derive(Debug, Clone, PartialEq)]
pub enum Do {
    Open(u32),
    Act(u32, String),
    Drop(u32),
    Clear,
    /// Its time on the screen is over.
    Shown(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Heard {
    Changed,
    New(u32),
}

type Ear = Box<dyn Fn(Heard) + Send>;

struct Store {
    list: Vec<Note>,
    next: u32,
    to: Option<UnboundedSender<Do>>,
    /// When the last one came.
    last: Option<Instant>,
}

static STORE: Mutex<Store> = Mutex::new(Store { list: Vec::new(), next: 1, to: None, last: None });
static EARS: Mutex<Vec<Ear>> = Mutex::new(Vec::new());

fn store() -> std::sync::MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Be told when there is something new.
pub fn hear(f: impl Fn(Heard) + Send + 'static) {
    EARS.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(f));
}

fn tell(h: Heard) {
    for f in EARS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        f(h);
    }
}

/// The panel shows them right now: no need for a card too.
static WATCHED: AtomicBool = AtomicBool::new(false);

pub fn watch(on: bool) {
    WATCHED.store(on, Ordering::Relaxed);
}

pub fn watched() -> bool {
    WATCHED.load(Ordering::Relaxed)
}

pub fn get(id: u32) -> Option<Note> {
    store().list.iter().find(|n| n.id == id).cloned()
}

pub fn unread() -> usize {
    store().list.iter().filter(|n| !n.read).count()
}

/// The programs with unread ones, and how many each.
pub fn unread_by_app() -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for n in store().list.iter().filter(|n| !n.read) {
        match out.iter_mut().find(|(a, _)| *a == n.app) {
            Some(e) => e.1 += 1,
            None => out.push((n.app.clone(), 1)),
        }
    }
    out
}

/// One came a moment ago: the panel opens at them.
pub fn fresh() -> bool {
    store().last.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) && unread() > 0
}

/// They were looked at.
pub fn seen() {
    let mut some = false;
    for n in &mut store().list {
        some |= !n.read;
        n.read = true;
    }
    if some {
        tell(Heard::Changed);
    }
}

pub fn act(d: Do) {
    if let Some(t) = &store().to {
        let _ = t.send(d);
    }
}

pub fn spawn() {
    tokio::spawn(async {
        if let Err(e) = run().await {
            store().to = None;
            log::warn!("notifications: {e:#}");
        }
    });
}

async fn run() -> Result<()> {
    let conn = Connection::session().await?;
    conn.object_server().at(PATH, Server).await?;
    conn.request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE).await?;
    let (tx, rx) = unbounded_channel();
    store().to = Some(tx);
    log::info!("notifications are ours to show");
    serve(conn, rx).await
}

async fn serve(conn: Connection, mut rx: UnboundedReceiver<Do>) -> Result<()> {
    while let Some(d) = rx.recv().await {
        match d {
            Do::Open(id) => {
                let Some(n) = get(id) else { continue };
                if let Some(k) = n.steam {
                    crate::steamnotes::open(k);
                }
                if n.default {
                    invoke(&conn, &n, "default").await;
                }
                close(&conn, id, 2).await;
                // Programs may not raise themselves: we do, once the window
                // has had time to appear.
                tokio::spawn(async move { raise(&n.names, n.pid).await });
            }
            Do::Act(id, key) => {
                let Some(n) = get(id).filter(|n| n.actions.iter().any(|a| a.0 == key)) else { continue };
                invoke(&conn, &n, &key).await;
                if !n.resident {
                    close(&conn, id, 2).await;
                }
            }
            Do::Drop(id) => close(&conn, id, 2).await,
            Do::Clear => {
                let all: Vec<u32> = store().list.iter().map(|n| n.id).collect();
                for id in all {
                    close(&conn, id, 2).await;
                }
            }
            Do::Shown(id) => {
                if get(id).is_some_and(|n| n.transient) {
                    close(&conn, id, 1).await;
                }
            }
        }
    }
    Ok(())
}

async fn invoke(conn: &Connection, n: &Note, key: &str) {
    if let Some(e) = to(conn, &n.owner) {
        let _ = Server::action_invoked(&e, n.id, key).await;
    }
}

/// Signals go to the one who sent it: others have no business with them.
fn to<'a>(conn: &'a Connection, owner: &'a str) -> Option<SignalEmitter<'a>> {
    Some(SignalEmitter::new(conn, PATH).ok()?.set_destination(owner.try_into().ok()?))
}

/// Why: 1 its time is over, 2 the user, 3 the program asked.
async fn close(conn: &Connection, id: u32, why: u32) {
    let gone = {
        let mut s = store();
        let at = s.list.iter().position(|n| n.id == id);
        at.map(|i| s.list.remove(i))
    };
    let Some(n) = gone else { return };
    tell(Heard::Changed);
    if let Some(e) = to(conn, &n.owner) {
        let _ = Server::notification_closed(&e, id, why).await;
    }
}

/// Bring a program's window to the front, if it has one.
pub async fn raise(names: &[String], pid: Option<u32>) {
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut h = Hypr::new();
    let Ok(all) = h.json("clients").await else { return };
    let Some(all) = all.as_array() else { return };
    let best = all
        .iter()
        .map(|c| {
            let class = c["class"].as_str().unwrap_or_default();
            let by_pid = pid.is_some() && c["pid"].as_i64() == pid.map(i64::from);
            (if by_pid { 3 } else { alike(names, class) }, c)
        })
        .filter(|c| c.0 > 0)
        // Of several, the one used last.
        .max_by_key(|c| (c.0, std::cmp::Reverse(c.1["focusHistoryID"].as_i64().unwrap_or(i64::MAX))));
    if let Some(a) = best.and_then(|c| c.1["address"].as_str()) {
        let _ = h.dispatch(&format!("hl.dsp.focus({{ window = {} }})", crate::hypr::lua_str(&format!("address:{a}")))).await;
    }
}

/// Does a window class belong to a program of these names?
fn alike(names: &[String], class: &str) -> u8 {
    let class = class.to_lowercase();
    let end = |s: &str| s.rsplit('.').next().unwrap_or_default().to_owned();
    names
        .iter()
        // "org.telegram.desktop" is a whole name; "firefox.desktop" is a file.
        .flat_map(|n| [n.to_lowercase(), n.to_lowercase().trim_end_matches(".desktop").to_owned()])
        .filter(|n| !n.is_empty() && !class.is_empty())
        .map(|n| if n == class { 2 } else if end(&n) == end(&class) { 1 } else { 0 })
        .max()
        .unwrap_or(0)
}

/// One of Steam's, from steamnotes.rs. Steam makes its own sound.
pub fn push(app: &str, title: &str, body: &str, pic: Option<egui::ColorImage>, urgency: u8, steam: Option<u32>) {
    let id = {
        let mut s = store();
        // Nobody to show it: another program has the notifications.
        if s.to.is_none() {
            return;
        }
        let id = s.next;
        s.next = s.next.checked_add(1).unwrap_or(1);
        s.list.push(Note {
            id,
            app: app.into(),
            pic: pic.map(Pic::new),
            title: plain(title, 200),
            body: lines_of(body),
            actions: Vec::new(),
            default: false,
            urgency,
            at: SystemTime::now(),
            read: false,
            sample: false,
            quiet: true,
            transient: false,
            resident: false,
            owner: String::new(),
            pid: None,
            names: vec!["steam".into()],
            steam,
        });
        if s.list.len() > KEEP {
            s.list.remove(0);
        }
        s.last = Some(Instant::now());
        id
    };
    tell(Heard::New(id));
}

struct Server;

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &Connection,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        _expire_timeout: i32,
    ) -> u32 {
        let owner = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let pid = async {
            let dbus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
            dbus.get_connection_unix_process_id(owner.as_str().try_into().ok()?).await.ok()
        }
        .await;
        let text = |k: &str| hints.get(k).and_then(|v| <&str>::try_from(v).ok()).unwrap_or_default().to_owned();
        let yes = |k: &str| hints.get(k).is_some_and(|v| bool::try_from(v).unwrap_or(false));
        let entry = text("desktop-entry");
        // Some replace by name rather than by number.
        let same = ["x-canonical-private-synchronous", "x-dunst-stack-tag"].iter().map(|k| text(k)).find(|t| !t.is_empty());
        let urgency = hints.get("urgency").and_then(|v| u8::try_from(v).ok()).unwrap_or(1).min(2);
        let (transient, resident, sample) = (yes("transient"), yes("resident"), yes("x-pad-shell-sample"));
        let quiet = yes("suppress-sound");
        let path = ["image-path", "image_path"].iter().map(|k| text(k)).find(|t| !t.is_empty()).unwrap_or_default();
        let names: Vec<String> = [&entry, &app_name].into_iter().filter(|n| !n.is_empty()).cloned().collect();
        let (pic, app) = {
            let (entry, app_name) = (entry.clone(), app_name.clone());
            // Looks through many folders.
            tokio::task::spawn_blocking(move || {
                let data = ["image-data", "image_data", "icon_data"].iter().find_map(|k| picture(hints.get(*k)?));
                let pic = data
                    .or_else(|| icons::by_name(&path, PIC, None))
                    .or_else(|| icons::by_name(&app_icon, PIC, None))
                    .or_else(|| icons::of(&entry, PIC))
                    .or_else(|| icons::of(&app_name, PIC));
                let app = match app_name.as_str() {
                    "" | "notify-send" => icons::name_of(&entry).unwrap_or_else(|| "Сообщения".into()),
                    n => n.to_owned(),
                };
                (pic.map(icons::for_dark).map(Pic::new), app)
            })
            .await
            .unwrap_or_default()
        };
        let buttons: Vec<(String, String)> =
            actions.chunks_exact(2).take(9).map(|a| (a[0].clone(), plain(&a[1], 60))).collect();
        let (old, id) = {
            let mut s = store();
            let tag = same.map(|t| format!("\0{t}"));
            let was = s.list.iter().position(|n| {
                (replaces_id != 0 && n.id == replaces_id && n.owner == owner) || (tag.is_some() && n.names.iter().any(|x| Some(x) == tag.as_ref()))
            });
            let id = match was.map(|i| s.list.remove(i)) {
                Some(n) => n.id,
                None => {
                    let id = s.next;
                    s.next = s.next.checked_add(1).unwrap_or(1);
                    id
                }
            };
            let mut names = names;
            names.extend(tag);
            s.list.push(Note {
                id,
                app: plain(&app, 60),
                pic,
                title: plain(&words(&summary), 200),
                body: lines_of(&words(&body)),
                default: buttons.iter().any(|b| b.0 == "default"),
                actions: buttons.into_iter().filter(|b| b.0 != "default" && !b.1.is_empty()).collect(),
                urgency,
                at: SystemTime::now(),
                read: false,
                sample,
                quiet,
                transient,
                resident,
                owner,
                pid,
                names,
                steam: None,
            });
            s.last = Some(Instant::now());
            (s.list.len().checked_sub(KEEP).filter(|n| *n > 0).map(|_| s.list[0].id), id)
        };
        if let Some(old) = old {
            close(conn, old, 1).await;
        }
        tell(Heard::New(id));
        id
    }

    async fn close_notification(&self, #[zbus(connection)] conn: &Connection, id: u32) {
        close(conn, id, 3).await;
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["body", "actions", "icon-static", "persistence"]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("pad-shell", "pad-shell", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    async fn notification_closed(e: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(e: &SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;
}

/// (width, height, stride, alpha, bits, channels, bytes)
fn picture(v: &OwnedVariant) -> Option<egui::ColorImage> {
    let Variant::Structure(s) = &**v else { return None };
    let [Variant::I32(w), Variant::I32(h), Variant::I32(stride), Variant::Bool(_), Variant::I32(8), Variant::I32(n), Variant::Array(data)] =
        s.fields()
    else {
        return None;
    };
    icons::raw(*w, *h, *stride, *n, false, &bytes(data), PIC)
}

pub fn bytes(a: &zbus::Array) -> Vec<u8> {
    a.inner().iter().filter_map(|b| if let Variant::U8(b) = b { Some(*b) } else { None }).collect()
}

/// Markup taken out: programs send it whether asked to or not.
fn words(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(['<', '&']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with('&') {
            let known = [("&lt;", '<'), ("&gt;", '>'), ("&amp;", '&'), ("&quot;", '"'), ("&apos;", '\''), ("&#39;", '\''), ("&nbsp;", ' ')];
            let (n, c) = known.iter().find(|k| rest.starts_with(k.0)).map_or((1, '&'), |k| (k.0.len(), k.1));
            out.push(c);
            rest = &rest[n..];
            continue;
        }
        let tag = rest.find('>').map(|e| &rest[1..e]).filter(|t| {
            let name = t.trim_start_matches('/').split([' ', '/']).next().unwrap_or_default().to_lowercase();
            ["b", "i", "u", "a", "img", "br", "p", "span", "tt", "small", "strong", "em"].contains(&name.as_str())
        });
        match tag {
            Some(t) => {
                if t.to_lowercase().starts_with("br") {
                    out.push('\n');
                }
                rest = &rest[t.len() + 2..];
            }
            None => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Its lines kept, made safe each.
fn lines_of(s: &str) -> String {
    let all: Vec<String> = s.lines().map(|l| plain(l.trim_end(), 600)).filter(|l| !l.is_empty()).take(20).collect();
    all.join("\n")
}

/// How long ago, for people.
pub fn ago(at: SystemTime) -> String {
    let s = at.elapsed().unwrap_or_default().as_secs();
    match s {
        0..60 => "сейчас".into(),
        60..3600 => format!("{} мин", s / 60),
        3600..86400 => format!("{} ч", s / 3600),
        _ => format!("{} д", s / 86400),
    }
}

// ------------------------------------------------------------ the page

pub const PAGE: &str = "notes";

/// The panel's list: by program, the latest first. `open`: the one whose
/// buttons and whole text are shown ("n:5").
pub fn page(open: Option<&str>) -> Vec<Line> {
    let (list, ours) = {
        let s = store();
        (s.list.clone(), s.to.is_some())
    };
    page_of(list, ours, open, crate::config::Config::load().dnd)
}

fn page_of(mut list: Vec<Note>, ours: bool, open: Option<&str>, dnd: bool) -> Vec<Line> {
    let line = |key: String, label: &str, hint: &str, kind| Line { key, label: label.into(), hint: hint.into(), off: false, kind };
    let mut out = Vec::new();
    if !ours {
        out.push(line("#no".into(), "Уведомления сейчас показывает другая программа.", "", Kind::Text));
    } else if list.is_empty() {
        out.push(line("#no".into(), "Новых уведомлений нет.", "", Kind::Text));
    }
    list.sort_by_key(|n| std::cmp::Reverse((n.at, n.id)));
    // Do not disturb, on by hand (the clock's and a game's are settings).
    out.push(line("dnd".into(), "Не беспокоить", "Всплывают только важные", Kind::Toggle(dnd)));
    if list.len() > 1 {
        out.push(line("clear".into(), "Все уведомления", "Или держать X", Kind::Button { text: "Очистить".into(), danger: false }));
    }
    let mut apps: Vec<String> = Vec::new();
    for n in &list {
        if !apps.contains(&n.app) {
            apps.push(n.app.clone());
        }
    }
    for a in apps {
        out.push(line(format!("#app:{a}"), &a, "", Kind::Header));
        for n in list.iter().filter(|n| n.app == a) {
            let key = format!("n:{}", n.id);
            let open = open == Some(key.as_str());
            out.push(line(
                key.clone(),
                &n.title,
                &n.body,
                Kind::Note { pic: n.pic.clone(), when: ago(n.at), fresh: !n.read, urgent: n.urgency == 2, more: n.actions.len(), open },
            ));
            if open {
                for (k, words) in &n.actions {
                    out.push(line(format!("{key}:{k}"), words, "", Kind::Act { depth: 1, mark: None, more: None }));
                }
                out.push(line(format!("{key}:"), "Убрать", "", Kind::Act { depth: 1, mark: None, more: None }));
            }
        }
    }
    out.push(line("link:notes_set".into(), "Настройки уведомлений", "", Kind::Link { page: "notes_set".into(), value: String::new() }));
    out
}

/// A line's key as a note's number and the rest: "n:5:reply".
pub fn parse(key: &str) -> Option<(u32, Option<&str>)> {
    let k = key.strip_prefix("n:")?;
    match k.split_once(':') {
        Some((id, act)) => Some((id.parse().ok()?, Some(act))),
        None => Some((k.parse().ok()?, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u32, app: &str, at: u64) -> Note {
        Note {
            id,
            app: app.into(),
            pic: None,
            title: format!("t{id}"),
            body: String::new(),
            actions: vec![("reply".into(), "Ответить".into())],
            default: true,
            urgency: 1,
            at: SystemTime::UNIX_EPOCH + Duration::from_secs(at),
            read: false,
            sample: false,
            quiet: false,
            transient: false,
            resident: false,
            owner: String::new(),
            pid: None,
            names: Vec::new(),
            steam: None,
        }
    }

    #[test]
    fn markup_goes_text_stays() {
        assert_eq!(words("<b>Анна</b>: 1 &lt; 2 &amp; <a href=\"x\">да</a>"), "Анна: 1 < 2 & да");
        assert_eq!(words("a < b > c, vec<i32>, R&D"), "a < b > c, vec<i32>, R&D");
        assert_eq!(words("один<br/>два <"), "один\nдва <");
        assert_eq!(lines_of("a\n\n\u{202e}b\n"), "a\n\u{fffd}b");
    }

    #[test]
    fn listed_by_program_latest_first() {
        let l = page_of(vec![note(1, "A", 10), note(2, "B", 20), note(3, "A", 30)], true, Some("n:2"), true);
        let keys: Vec<&str> = l.iter().map(|l| l.key.as_str()).collect();
        assert_eq!(l[0].kind, Kind::Toggle(true));
        assert_eq!(keys, ["dnd", "clear", "#app:A", "n:3", "n:1", "#app:B", "n:2", "n:2:reply", "n:2:", "link:notes_set"]);
        assert_eq!(parse("n:2:reply"), Some((2, Some("reply"))));
        assert_eq!(parse("n:2:"), Some((2, Some(""))));
        assert_eq!(parse("n:2"), Some((2, None)));
        assert_eq!(parse("clear"), None);
    }

    #[test]
    fn windows_of_a_program() {
        let n = |s: &str| [s.to_owned()];
        assert_eq!(alike(&n("org.telegram.desktop"), "org.telegram.desktop"), 2);
        assert_eq!(alike(&n("Polka"), "io.github.sendement.Polka"), 1);
        assert_eq!(alike(&n("firefox"), "kitty"), 0);
        assert_eq!(alike(&[], ""), 0);
    }
}
