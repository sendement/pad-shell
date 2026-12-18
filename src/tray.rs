//! The tray: programs that stay in the background tell of themselves here
//! (StatusNotifierItem; we are the watcher and the host), each with its
//! menu (dbusmenu). The panel lists them, the dock shows them in PC mode.

use crate::icons::{self, Pic};
use crate::polkit::plain;
use crate::settings::{Kind, Line};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zbus::fdo::RequestNameFlags;
use zbus::object_server::SignalEmitter;
use zbus::proxy::CacheProperties;
use zbus::{Connection, OwnedVariant, Proxy, Variant};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const PIC: u32 = 64;
/// More than anyone has: a program gone wrong.
const MOST: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    /// Checked or not, when it can be.
    pub mark: Option<bool>,
    pub rule: bool,
    /// Opens into these.
    pub menu: bool,
    pub kids: Vec<Entry>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    /// Bus name and object path, one string; never has a '|'.
    pub svc: String,
    pub name: String,
    /// What it says of itself now.
    pub note: String,
    pub pic: Option<Pic>,
    /// It asks for attention / has nothing to say.
    pub alert: bool,
    pub passive: bool,
    /// A tap means the menu.
    pub only_menu: bool,
    pub menu_path: Option<String>,
    /// As last read; `None`: not yet.
    pub menu: Option<Vec<Entry>>,
    names: Vec<String>,
    pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Do {
    /// Open the program itself.
    Open(String),
    /// Read its menu, an entry's submenu about to be shown (0: the whole).
    Menu(String, i32),
    Click(String, i32),
}

enum Work {
    Do(Do),
    Came(String),
    Gone(String),
}

type Ear = Box<dyn Fn() + Send>;

static ITEMS: Mutex<Vec<Item>> = Mutex::new(Vec::new());
static EARS: Mutex<Vec<Ear>> = Mutex::new(Vec::new());
static TO: Mutex<Option<UnboundedSender<Work>>> = Mutex::new(None);

fn items() -> std::sync::MutexGuard<'static, Vec<Item>> {
    ITEMS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn list() -> Vec<Item> {
    items().clone()
}

pub fn hear(f: impl Fn() + Send + 'static) {
    EARS.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(f));
}

fn tell() {
    for f in EARS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        f();
    }
}

fn send(w: Work) {
    if let Some(t) = &*TO.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = t.send(w);
    }
}

pub fn act(d: Do) {
    send(Work::Do(d));
}

/// Change an item, and say so if it did change.
fn change(svc: &str, f: impl FnOnce(&mut Item)) {
    let changed = {
        let mut all = items();
        let Some(i) = all.iter_mut().find(|i| i.svc == svc) else { return };
        let was = i.clone();
        f(i);
        *i != was
    };
    if changed {
        tell();
    }
}

pub fn spawn() {
    tokio::spawn(async {
        if let Err(e) = run().await {
            log::warn!("tray: {e:#}");
        }
    });
}

fn split(svc: &str) -> (&str, &str) {
    let at = svc.find('/').unwrap_or(svc.len());
    (&svc[..at], &svc[at..])
}

async fn run() -> Result<()> {
    let conn = Connection::session().await?;
    let (tx, mut rx) = unbounded_channel();
    *TO.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    conn.object_server().at(PATH, Watcher).await?;
    conn.request_name_with_flags(WATCHER, RequestNameFlags::DO_NOT_QUEUE).await?;
    log::info!("the tray is ours to show");
    // Those that wait for someone to show them.
    Watcher::status_notifier_host_registered(&SignalEmitter::new(&conn, PATH)?).await?;
    let mut followed: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
    loop {
        tokio::select! {
            w = rx.recv() => match w {
                None => return Ok(()),
                Some(Work::Came(svc)) => {
                    if followed.len() >= MOST && !followed.contains_key(&svc) {
                        continue;
                    }
                    let (c, s) = (conn.clone(), svc.clone());
                    // Told of twice: followed anew.
                    if let Some(old) = followed.insert(svc, tokio::spawn(async move {
                        if let Err(e) = follow(&c, &s).await {
                            log::debug!("tray: {s}: {e:#}");
                            send(Work::Gone(s));
                        }
                    })) {
                        old.abort();
                    }
                }
                Some(Work::Gone(svc)) => {
                    if let Some(t) = followed.remove(&svc) {
                        t.abort();
                    }
                    items().retain(|i| i.svc != svc);
                    tell();
                    let _ = Watcher::status_notifier_item_unregistered(&SignalEmitter::new(&conn, PATH)?, &svc).await;
                }
                Some(Work::Do(d)) => {
                    let c = conn.clone();
                    // A program that does not answer holds nobody up.
                    tokio::spawn(async move {
                        match tokio::time::timeout(Duration::from_secs(4), work(&c, d)).await {
                            Ok(Err(e)) => log::info!("tray: {e:#}"),
                            Err(_) => log::info!("tray: no answer"),
                            Ok(Ok(())) => {}
                        }
                    });
                }
            },
            o = owners.next() => {
                let Some(o) = o else { return Ok(()) };
                let Ok(a) = o.args() else { continue };
                if a.new_owner().is_none() {
                    for svc in followed.keys().filter(|s| split(s).0 == a.name().as_str()) {
                        send(Work::Gone(svc.clone()));
                    }
                }
            }
        }
    }
}

async fn proxy<'a>(conn: &Connection, bus: &'a str, path: &'a str, what: &'static str) -> Result<Proxy<'a>> {
    Ok(zbus::proxy::Builder::new(conn)
        .destination(bus)
        .path(path)
        .interface(what)
        .cache_properties(CacheProperties::No)
        .build()
        .await?)
}

/// Read an item, and again whenever it says that it changed.
async fn follow(conn: &Connection, svc: &str) -> Result<()> {
    let (bus, path) = split(svc);
    let p = proxy(conn, bus, path, ITEM).await?;
    let mut news = p.receive_all_signals().await?;
    let dbus = zbus::fdo::DBusProxy::new(conn).await?;
    let pid = dbus.get_connection_unix_process_id(bus.try_into()?).await.ok();
    let mut first = true;
    loop {
        let props = tokio::time::timeout(Duration::from_secs(5), all(conn, bus, path)).await.context("no answer")??;
        let s = svc.to_owned();
        let mut new = tokio::task::spawn_blocking(move || item(s, &props)).await?;
        new.pid = pid;
        if first {
            first = false;
            {
                let mut l = items();
                l.retain(|i| i.svc != svc);
                l.push(new);
                l.sort_by_key(|i| i.name.to_lowercase());
            }
            tell();
            let _ = Watcher::status_notifier_item_registered(&SignalEmitter::new(conn, PATH)?, svc).await;
        } else {
            change(svc, |i| {
                new.menu = i.menu.take();
                // The same picture again: no need for a new texture.
                if let (Some(a), Some(b)) = (&i.pic, &new.pic)
                    && a.img == b.img
                {
                    new.pic = i.pic.clone();
                }
                *i = new;
            });
        }
        news.next().await.context("gone")?;
        // They come in bunches (icon, title, status), and some blink.
        tokio::time::sleep(Duration::from_millis(150)).await;
        while futures_util::FutureExt::now_or_never(news.next()).flatten().is_some() {}
    }
}

async fn all(conn: &Connection, bus: &str, path: &str) -> Result<HashMap<String, OwnedVariant>> {
    let p = proxy(conn, bus, path, "org.freedesktop.DBus.Properties").await?;
    Ok(p.call("GetAll", &(ITEM,)).await?)
}

fn item(svc: String, p: &HashMap<String, OwnedVariant>) -> Item {
    let text = |k: &str| match p.get(k).map(|v| &**v) {
        Some(Variant::Str(s)) => s.as_str().to_owned(),
        Some(Variant::ObjectPath(o)) => o.as_str().to_owned(),
        _ => String::new(),
    };
    let (id, title, status) = (text("Id"), text("Title"), text("Status"));
    let own = text("IconThemePath");
    let alert = status == "NeedsAttention";
    let mut pic = None;
    for (name, map) in [("AttentionIconName", "AttentionIconPixmap"), ("IconName", "IconPixmap")] {
        if pic.is_some() || (name.starts_with('A') && !alert) {
            continue;
        }
        pic = icons::by_name(&text(name), PIC, Some(&own)).or_else(|| pixmap(p.get(map)?));
    }
    let pic = pic.or_else(|| icons::of(&id, PIC)).map(icons::for_dark).map(Pic::new);
    // (icon, pictures, title, words)
    let (tip, more) = match p.get("ToolTip").map(|v| &**v) {
        Some(Variant::Structure(s)) => match s.fields() {
            [_, _, Variant::Str(a), Variant::Str(b)] => (a.as_str().to_owned(), b.as_str().to_owned()),
            _ => Default::default(),
        },
        _ => Default::default(),
    };
    // Electron's and others' ids say nothing to people.
    let odd = |s: &str| s.is_empty() || s.starts_with("chrome_status_icon") || s.chars().all(|c| c.is_ascii_digit() || c == '_');
    let name = [title, icons::name_of(&id).unwrap_or_default(), tip.clone(), id.clone()]
        .into_iter()
        .find(|s| !odd(s))
        .unwrap_or_else(|| "Программа".into());
    let note = [more, tip].into_iter().find(|s| !s.is_empty() && *s != name).unwrap_or_default();
    Item {
        names: vec![id, name.clone()],
        name: plain(&name, 60),
        note: plain(&note, 160),
        pic,
        alert,
        passive: status == "Passive",
        only_menu: matches!(p.get("ItemIsMenu").map(|v| &**v), Some(Variant::Bool(true))),
        menu_path: Some(text("Menu")).filter(|m| m.len() > 1 && m != "/NO_DBUSMENU"),
        svc,
        menu: None,
        pid: None,
    }
}

/// Of several sizes, the one nearest to ours.
fn pixmap(v: &OwnedVariant) -> Option<egui::ColorImage> {
    let Variant::Array(a) = &**v else { return None };
    let sizes = a.inner().iter().filter_map(|s| match s {
        Variant::Structure(s) => match s.fields() {
            [Variant::I32(w), Variant::I32(h), Variant::Array(d)] => Some((*w, *h, d)),
            _ => None,
        },
        _ => None,
    });
    let (w, h, d) = sizes.min_by_key(|s| if s.0 >= PIC as i32 { s.0 - PIC as i32 } else { (PIC as i32).saturating_sub(s.0).saturating_mul(4) })?;
    icons::raw(w, h, w.checked_mul(4)?, 4, true, &crate::notes::bytes(d), PIC)
}

async fn work(conn: &Connection, d: Do) -> Result<()> {
    let of = |svc: &str| list().into_iter().find(|i| i.svc == svc);
    match d {
        Do::Open(svc) => {
            let Some(i) = of(&svc) else { return Ok(()) };
            let (bus, path) = split(&svc);
            proxy(conn, bus, path, ITEM).await?.call_method("Activate", &(0i32, 0i32)).await.context("Activate")?;
            crate::notes::raise(&i.names, i.pid).await;
        }
        Do::Menu(svc, id) => {
            let Some(path) = of(&svc).and_then(|i| i.menu_path) else { return Ok(()) };
            let m = proxy(conn, split(&svc).0, &path, MENU).await?;
            // Many fill it in only now; some do not know the call.
            let _: zbus::Result<bool> = m.call("AboutToShow", &(id,)).await;
            let (_, top): (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>)) =
                m.call("GetLayout", &(0i32, -1i32, Vec::<&str>::new())).await.context("GetLayout")?;
            let menu = tidy(top.2.iter().filter_map(|v| entry(v, 0)).collect());
            change(&svc, |i| i.menu = Some(menu));
        }
        Do::Click(svc, id) => {
            let Some(i) = of(&svc) else { return Ok(()) };
            let Some(path) = &i.menu_path else { return Ok(()) };
            let m = proxy(conn, split(&svc).0, path, MENU).await?;
            m.call_method("Event", &(id, "clicked", Variant::I32(0), 0u32)).await.context("Event")?;
            // What it marks may be other now.
            tokio::time::sleep(Duration::from_millis(120)).await;
            Box::pin(work(conn, Do::Menu(svc, 0))).await?;
        }
    }
    Ok(())
}

/// (number, properties, entries under it)
fn entry(v: &Variant, deep: u8) -> Option<Entry> {
    let s = match v {
        Variant::Variant(v) => return entry(v, deep),
        Variant::Structure(s) if deep < 8 => s,
        _ => return None,
    };
    let [Variant::I32(id), Variant::Dict(props), Variant::Array(kids)] = s.fields() else { return None };
    let mut e = Entry { id: *id, label: String::new(), enabled: true, mark: None, rule: false, menu: false, kids: Vec::new() };
    let mut checks = false;
    let mut on = false;
    for (k, v) in props.iter() {
        let Variant::Str(k) = k else { continue };
        let v = if let Variant::Variant(v) = v { v } else { v };
        match (k.as_str(), v) {
            ("visible", Variant::Bool(false)) => return None,
            ("label", Variant::Str(s)) => e.label = plain(&unmarked(s), 80),
            ("enabled", Variant::Bool(b)) => e.enabled = *b,
            ("type", Variant::Str(s)) => e.rule = s.as_str() == "separator",
            ("toggle-type", Variant::Str(s)) => checks = !s.is_empty(),
            ("toggle-state", Variant::I32(n)) => on = *n == 1,
            ("children-display", Variant::Str(s)) => e.menu = s.as_str() == "submenu",
            _ => {}
        }
    }
    e.mark = checks.then_some(on);
    e.kids = tidy(kids.inner().iter().filter_map(|v| entry(v, deep + 1)).collect());
    e.menu |= !e.kids.is_empty();
    Some(e)
}

/// "_File" is "File" with a key; "__" is an underscore.
fn unmarked(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '_' {
            out.push(c);
        } else if it.next_if_eq(&'_').is_some() {
            out.push('_');
        }
    }
    out
}

/// No nameless entries, and rules only between others.
fn tidy(all: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for e in all {
        if e.rule { if out.last().is_none_or(|l| l.rule) { continue } } else if e.label.is_empty() { continue }
        out.push(e);
    }
    if out.last().is_some_and(|l| l.rule) {
        out.pop();
    }
    out
}

struct Watcher;

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(&self, #[zbus(header)] header: zbus::message::Header<'_>, service: String) {
        // Told as a path (ours is the sender) or as a bus name.
        let from = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let svc = if service.starts_with('/') {
            format!("{from}{service}")
        } else if service.contains('/') {
            service
        } else {
            format!("{service}/StatusNotifierItem")
        };
        if !svc.contains('|') && svc.len() < 512 {
            send(Work::Came(svc));
        }
    }

    async fn register_status_notifier_host(&self, _service: String) {}

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        items().iter().map(|i| i.svc.clone()).collect()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(e: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(e: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(e: &SignalEmitter<'_>) -> zbus::Result<()>;
}

// ------------------------------------------------------------ the page

pub const PAGE: &str = "tray";

/// The list. `open`: what is unfolded, a program and the way down its
/// submenus ("t:<svc>|12|15").
pub fn page(open: Option<&str>) -> Vec<Line> {
    page_of(&list(), open)
}

/// One program's mark, short for its `svc` (the dock's icons go by it).
pub fn tag(svc: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    svc.hash(&mut h);
    h.finish()
}

pub fn by_tag(t: u64) -> Option<Item> {
    items().iter().find(|i| tag(&i.svc) == t).cloned()
}

/// One program and its menu, for its own list on the dock.
pub fn page_one(t: u64, open: Option<&str>) -> Vec<Line> {
    let one: Vec<Item> = items().iter().filter(|i| tag(&i.svc) == t).cloned().collect();
    if one.is_empty() {
        return vec![Line { key: "#gone".into(), label: "Программа закрылась".into(), hint: String::new(), off: false, kind: Kind::Text }];
    }
    page_of(&one, open)
}

fn page_of(list: &[Item], open: Option<&str>) -> Vec<Line> {
    let line = |key: String, label: &str, hint: &str, off, kind| Line { key, label: label.into(), hint: hint.into(), off, kind };
    let mut out = Vec::new();
    if list.is_empty() {
        out.push(line("#no".into(), "Программ в фоне нет. Здесь появятся те, что обычно сидят в лотке: Steam, Telegram и другие.", "", false, Kind::Text));
    }
    for i in list {
        let key = format!("t:{}", i.svc);
        let unfolded = open.is_some_and(|o| under(o, &key));
        out.push(line(key.clone(), &i.name, &i.note, false, Kind::Item { pic: i.pic.clone(), alert: i.alert, menu: i.menu_path.is_some(), open: unfolded }));
        if unfolded {
            match &i.menu {
                None => out.push(line(format!("{key}|"), "Читаю меню…", "", true, Kind::Act { depth: 1, mark: None, more: None })),
                Some(m) if m.is_empty() => out.push(line(format!("{key}|"), "Меню пустое", "", true, Kind::Act { depth: 1, mark: None, more: None })),
                Some(m) => entries(&mut out, m, &key, 1, open.unwrap_or_default()),
            }
        }
    }
    out
}

/// Is `open` this very key or further down?
fn under(open: &str, key: &str) -> bool {
    open.strip_prefix(key).is_some_and(|r| r.is_empty() || r.starts_with('|'))
}

fn entries(out: &mut Vec<Line>, menu: &[Entry], at: &str, depth: u8, open: &str) {
    for e in menu {
        let key = format!("{at}|{}", e.id);
        let here = e.menu && under(open, &key);
        let kind = if e.rule { Kind::Rule } else { Kind::Act { depth, mark: e.mark, more: e.menu.then_some(here) } };
        out.push(Line { key: key.clone(), label: e.label.clone(), hint: String::new(), off: !e.enabled, kind });
        if here {
            entries(out, &e.kids, &key, depth + 1, open);
        }
    }
}

/// A line's key as the program and the entry ("t:<svc>|12|15": 15).
pub fn parse(key: &str) -> Option<(&str, Option<i32>)> {
    let k = key.strip_prefix("t:")?;
    let mut parts = k.split('|');
    let svc = parts.next()?;
    Some((svc, parts.next_back().and_then(|n| n.parse().ok())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: i32, label: &str, kids: Vec<Entry>) -> Entry {
        Entry { id, label: label.into(), enabled: true, mark: None, rule: label == "-", menu: !kids.is_empty(), kids }
    }

    #[test]
    fn menus_unfold_in_place() {
        let menu = vec![e(1, "Открыть", vec![]), e(2, "Статус", vec![e(3, "В сети", vec![])]), e(20, "Ещё", vec![e(21, "Нет", vec![])])];
        let i = Item { svc: ":1.5/Item".into(), name: "X".into(), menu_path: Some("/m".into()), menu: Some(menu), ..Default::default() };
        let keys = |open| page_of(std::slice::from_ref(&i), open).into_iter().map(|l| l.key).collect::<Vec<_>>();
        assert_eq!(keys(None), ["t::1.5/Item"]);
        assert_eq!(keys(Some("t::1.5/Item")), ["t::1.5/Item", "t::1.5/Item|1", "t::1.5/Item|2", "t::1.5/Item|20"]);
        assert_eq!(
            keys(Some("t::1.5/Item|2")),
            ["t::1.5/Item", "t::1.5/Item|1", "t::1.5/Item|2", "t::1.5/Item|2|3", "t::1.5/Item|20"]
        );
        assert_eq!(parse("t::1.5/Item|2|3"), Some((":1.5/Item", Some(3))));
        assert_eq!(parse("t::1.5/Item"), Some((":1.5/Item", None)));
    }

    #[test]
    fn rules_only_between() {
        let t = tidy(vec![e(1, "-", vec![]), e(2, "a", vec![]), e(3, "-", vec![]), e(4, "-", vec![]), e(5, "", vec![]), e(6, "b", vec![]), e(7, "-", vec![])]);
        assert_eq!(t.iter().map(|e| e.id).collect::<Vec<_>>(), [2, 3, 6]);
        assert_eq!(unmarked("_Выйти из __x"), "Выйти из _x");
    }
}
