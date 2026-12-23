//! What the machine is connected by, for the dock: NetworkManager's word
//! over D-Bus, without it the kernel's own.

use futures_util::StreamExt;
use std::sync::Mutex;
use std::time::Duration;
use zbus::{OwnedObjectPath, OwnedVariant};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Way {
    /// Nothing to connect with, or not known yet.
    #[default]
    None,
    /// Wi-Fi is there and switched off, no cable.
    Off,
    /// Not connected.
    Down,
    Joining,
    Wire,
    /// How many of the three arcs are lit.
    Wifi(u8),
}

/// What the dock draws.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Link {
    pub way: Way,
    /// Connected, and yet no way out to the internet.
    pub stuck: bool,
}

/// For its card.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Known {
    pub link: Link,
    pub name: String,
    /// Percent; MHz.
    pub signal: Option<u8>,
    pub freq: Option<u32>,
    /// Mbit/s.
    pub speed: Option<u32>,
    pub address: Option<String>,
    /// It asks for a page to be opened first.
    pub portal: bool,
}

static NOW: Mutex<Option<Known>> = Mutex::new(None);

pub fn known() -> Known {
    NOW.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

pub fn now() -> Link {
    known().link
}

/// Arcs lit at so much. One lit already (`was`) stays so a little longer:
/// a signal about the edge would have it blink.
fn arcs(signal: u8, was: Way) -> u8 {
    let lit = if let Way::Wifi(n) = was { n as usize } else { 0 };
    [15, 45, 70].iter().enumerate().filter(|(i, t)| signal > if *i < lit { **t - 10 } else { **t }).count() as u8
}

/// Keeps an eye on it; `changed`: the dock is to draw it anew.
pub fn spawn(changed: impl Fn() + Send + 'static) {
    let run = move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return log::warn!("network: {e}"),
        };
        rt.block_on(async {
            loop {
                if let Err(e) = follow(&changed).await {
                    log::debug!("network: {e:#}");
                }
                // No NetworkManager (now).
                put(plain(), &changed);
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
    };
    if let Err(e) = std::thread::Builder::new().name("network".into()).spawn(run) {
        log::warn!("network: {e}");
    }
}

fn put(k: Known, changed: &impl Fn()) {
    let was = NOW.lock().unwrap_or_else(|e| e.into_inner()).replace(k.clone());
    if was.unwrap_or_default().link != k.link {
        changed();
    }
}

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";

async fn follow(changed: &impl Fn()) -> anyhow::Result<()> {
    let bus = zbus::Connection::system().await?;
    let root = zbus::Proxy::new(&bus, NM, ROOT, "org.freedesktop.DBus.Properties").await?;
    let mut news = root.receive_signal("PropertiesChanged").await?;
    loop {
        put(read(&bus).await?, changed);
        // The strength changes by and by; the rest is told of.
        match tokio::time::timeout(Duration::from_secs(5), news.next()).await {
            Ok(None) => anyhow::bail!("the bus is gone"),
            // Several at once count as one.
            Ok(Some(_)) => {
                tokio::time::sleep(Duration::from_millis(150)).await;
                while futures_util::FutureExt::now_or_never(news.next()).flatten().is_some() {}
            }
            Err(_) => {}
        }
    }
}

async fn get<T: TryFrom<OwnedVariant>>(bus: &zbus::Connection, path: &str, iface: &str, prop: &str) -> Option<T> {
    let iface = if iface.is_empty() { NM.to_owned() } else { format!("{NM}.{iface}") };
    let r = bus.call_method(Some(NM), path, Some("org.freedesktop.DBus.Properties"), "Get", &(iface, prop)).await.ok()?;
    r.body().deserialize::<OwnedVariant>().ok()?.try_into().ok()
}

async fn read(bus: &zbus::Connection) -> anyhow::Result<Known> {
    let state: u32 = get(bus, ROOT, "", "State").await.ok_or_else(|| anyhow::anyhow!("no NetworkManager"))?;
    let connectivity: u32 = get(bus, ROOT, "", "Connectivity").await.unwrap_or(0);
    let radio: bool = get(bus, ROOT, "", "WirelessEnabled").await.unwrap_or(true);
    let active: Vec<OwnedObjectPath> = get(bus, ROOT, "", "ActiveConnections").await.unwrap_or_default();
    // The cable first; then Wi-Fi. What goes over them (a VPN, bridges) is
    // no way of its own.
    let mut best: Option<(u8, bool, OwnedObjectPath)> = None;
    for a in active {
        let kind: String = get(bus, &a, "Connection.Active", "Type").await.unwrap_or_default();
        let on = match get::<u32>(bus, &a, "Connection.Active", "State").await {
            Some(2) => true,
            Some(1) => false,
            _ => continue,
        };
        let rank = match (kind.as_str(), on) {
            ("802-3-ethernet", true) => 4,
            ("802-11-wireless", true) => 3,
            ("802-11-wireless", false) => 2,
            ("802-3-ethernet", false) => 1,
            _ => continue,
        };
        if best.as_ref().is_none_or(|b| rank > b.0) {
            best = Some((rank, on, a));
        }
    }
    let Some((rank, on, a)) = best else {
        let (wifi, wire) = adapters();
        let way = match () {
            _ if !wifi && !wire => Way::None,
            _ if state == 40 => Way::Joining,
            _ if wifi && !radio => Way::Off,
            _ => Way::Down,
        };
        return Ok(Known { link: Link { way, stuck: false }, ..Default::default() });
    };
    let name = get(bus, &a, "Connection.Active", "Id").await.unwrap_or_default();
    if !on {
        return Ok(Known { link: Link { way: Way::Joining, stuck: false }, name, ..Default::default() });
    }
    let mut k = Known { name, portal: connectivity == 2, ..Default::default() };
    let devices: Vec<OwnedObjectPath> = get(bus, &a, "Connection.Active", "Devices").await.unwrap_or_default();
    let dev = devices.first().map(|d| d.as_str()).unwrap_or("/");
    if rank == 3 {
        let point: Option<OwnedObjectPath> = get(bus, &a, "Connection.Active", "SpecificObject").await;
        if let Some(p) = point.filter(|p| p.len() > 1) {
            k.signal = get(bus, &p, "AccessPoint", "Strength").await;
            k.freq = get(bus, &p, "AccessPoint", "Frequency").await;
        }
        k.speed = get::<u32>(bus, dev, "Device.Wireless", "Bitrate").await.map(|b| b / 1000);
        // One's own access point has no strength: all of it.
        k.link.way = Way::Wifi(k.signal.map_or(3, |s| arcs(s, now().way)));
    } else {
        k.speed = get(bus, dev, "Device.Wired", "Speed").await;
        k.link.way = Way::Wire;
    }
    k.speed = k.speed.filter(|s| *s > 0);
    k.link.stuck = matches!(connectivity, 1..=3);
    if let Some(ip) = get::<OwnedObjectPath>(bus, &a, "Connection.Active", "Ip4Config").await.filter(|p| p.len() > 1) {
        let all: Vec<std::collections::HashMap<String, OwnedVariant>> = get(bus, &ip, "IP4Config", "AddressData").await.unwrap_or_default();
        k.address = all.into_iter().next().and_then(|mut a| a.remove("address")?.try_into().ok());
    }
    Ok(k)
}

/// Real adapters of the machine: any wireless, any for a cable.
fn adapters() -> (bool, bool) {
    let mut has = (false, false);
    for p in devices() {
        if p.join("wireless").exists() { has.0 = true } else { has.1 = true }
    }
    has
}

fn devices() -> Vec<std::path::PathBuf> {
    let all = std::fs::read_dir("/sys/class/net").into_iter().flatten().flatten().map(|e| e.path());
    // Those made by programs hang off nothing; 1: Ethernet and Wi-Fi.
    all.filter(|p| p.join("device").exists() && std::fs::read_to_string(p.join("type")).is_ok_and(|t| t.trim() == "1")).collect()
}

/// Without NetworkManager: is anything up.
fn plain() -> Known {
    let up = |p: &std::path::PathBuf| std::fs::read_to_string(p.join("operstate")).is_ok_and(|s| s.trim() == "up");
    let all = devices();
    let (radio, wire): (Vec<_>, Vec<_>) = all.iter().partition(|p| p.join("wireless").exists());
    let way = match () {
        _ if all.is_empty() => Way::None,
        _ if wire.iter().any(|p| up(p)) => Way::Wire,
        _ => match radio.iter().find(|p| up(p)) {
            Some(p) => {
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let signal = quality(&std::fs::read_to_string("/proc/net/wireless").unwrap_or_default(), &name);
                return Known { link: Link { way: Way::Wifi(signal.map_or(3, |s| arcs(s, now().way))), stuck: false }, signal, ..Default::default() };
            }
            None => Way::Down,
        },
    };
    Known { link: Link { way, stuck: false }, ..Default::default() }
}

/// Of the kernel's table: the link's quality is of 70.
fn quality(table: &str, name: &str) -> Option<u8> {
    let l = table.lines().find_map(|l| l.trim().strip_prefix(name)?.strip_prefix(':'))?;
    let q: f32 = l.split_whitespace().nth(1)?.trim_end_matches('.').parse().ok()?;
    Some((q / 70.0 * 100.0).clamp(0.0, 100.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcs_and_the_kernels_table() {
        assert_eq!([0, 16, 50, 71, 100].map(|s| arcs(s, Way::Down)), [0, 1, 2, 3, 3]);
        assert_eq!([72, 65, 60, 40, 5].map(|s| arcs(s, Way::Wifi(3))), [3, 3, 2, 2, 0]);
        assert_eq!([65, 71].map(|s| arcs(s, Way::Wifi(2))), [2, 3]);
        let t = "Inter-| sta-|   Quality\n face | tus | link level noise\n wlan0: 0000   35.  -65.  -256        0      0\n";
        assert_eq!(quality(t, "wlan0"), Some(50));
        assert_eq!(quality(t, "wlan1"), None);
    }
}
