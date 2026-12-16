//! InputPlumber over the system bus: find composite devices, put them in
//! InterceptMode::Pass (games get everything except Guide; Guide flips the
//! device to Always and from then on every button comes to us over DBus),
//! and forward their DBus target events.

use anyhow::Result;
use futures_util::StreamExt;
use std::collections::HashSet;
use std::time::Duration;
use tokio::sync::mpsc;
use zbus::{Connection, Proxy};

const DEST: &str = "org.shadowblip.InputPlumber";
const ROOT: &str = "/org/shadowblip/InputPlumber";
const COMPOSITE: &str = "org.shadowblip.Input.CompositeDevice";
const DBUS_DEV: &str = "org.shadowblip.Input.DBusDevice";

#[repr(u32)]
#[derive(Debug, Clone, Copy)]
pub enum Mode {
    None = 0,
    Pass = 1,
    #[allow(dead_code)]
    Always = 2,
}

#[derive(Debug)]
pub struct Event {
    pub name: String,
    pub value: f64,
}

#[derive(Clone)]
pub struct Plumber {
    conn: Connection,
    /// Device kinds each composite shows the system (config `pad_devices`).
    pad_devices: Vec<String>,
}

impl Plumber {
    pub async fn connect(pad_devices: Vec<String>) -> Result<Self> {
        Ok(Plumber {
            conn: Connection::system().await?,
            pad_devices,
        })
    }

    async fn composites(&self) -> Result<Vec<String>> {
        let p = Proxy::new(&self.conn, DEST, ROOT, "org.freedesktop.DBus.Introspectable").await?;
        let xml: String = p.call("Introspect", &()).await?;
        Ok(xml
            .split("<node name=\"")
            .skip(1)
            .filter_map(|s| s.split('"').next())
            .filter(|n| n.starts_with("CompositeDevice"))
            .map(|n| format!("{ROOT}/{n}"))
            .collect())
    }

    async fn proxy(&self, path: &str) -> Result<Proxy<'static>> {
        Ok(Proxy::new(&self.conn, DEST, path.to_owned(), COMPOSITE).await?)
    }

    pub async fn set_mode(&self, path: &str, mode: Mode) -> Result<()> {
        self.proxy(path)
            .await?
            .set_property("InterceptMode", mode as u32)
            .await?;
        Ok(())
    }

    /// Every known composite device to `mode`.
    pub async fn set_mode_all(&self, mode: Mode) {
        match self.composites().await {
            Ok(list) => {
                for c in list {
                    if let Err(e) = self.set_mode(&c, mode).await {
                        log::warn!("{c}: InterceptMode {mode:?}: {e}");
                    }
                }
            }
            Err(e) => log::warn!("InputPlumber: {e}"),
        }
    }

    async fn listen(&self, dev: String, tx: mpsc::Sender<Event>) -> Result<()> {
        let p = Proxy::new(&self.conn, DEST, dev.clone(), DBUS_DEV).await?;
        let mut s = p.receive_signal("InputEvent").await?;
        tokio::spawn(async move {
            while let Some(m) = s.next().await {
                match m.body().deserialize::<(String, f64)>() {
                    Ok((name, value)) => {
                        if tx.send(Event { name, value }).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => log::debug!("{dev}: bad InputEvent: {e}"),
                }
            }
        });
        Ok(())
    }

    /// Keeps every composite device in Pass mode and listening, including
    /// pads plugged later and InputPlumber restarts.
    pub async fn watch(self, tx: mpsc::Sender<Event>) {
        let mut seen: HashSet<String> = HashSet::new();
        let mut owner: Option<String> = None;
        let dbus = zbus::fdo::DBusProxy::new(&self.conn).await.ok();
        loop {
            // InputPlumber restarted: its objects are new, resubscribe.
            if let Some(d) = &dbus {
                let now = d
                    .get_name_owner(DEST.try_into().unwrap())
                    .await
                    .ok()
                    .map(|o| o.to_string());
                if now != owner {
                    if owner.is_some() || now.is_none() {
                        log::info!("InputPlumber owner changed: {now:?}");
                    }
                    seen.clear();
                    owner = now;
                }
            }
            if owner.is_some() {
                match self.composites().await {
                    Ok(list) => {
                        seen.retain(|c| list.contains(c));
                        for c in list {
                            if seen.contains(&c) {
                                continue;
                            }
                            match self.adopt(&c, &tx).await {
                                Ok(()) => {
                                    seen.insert(c);
                                }
                                Err(e) => log::warn!("{c}: {e}"),
                            }
                        }
                    }
                    Err(e) => log::debug!("InputPlumber: {e}"),
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// Makes the composite show `want` (device kinds) to the system, unless
    /// it already does: changing them unplugs the pad from running games.
    async fn set_targets(&self, p: &Proxy<'static>, want: &[String]) -> Result<()> {
        if want.is_empty() {
            return Ok(());
        }
        let paths: Vec<String> = p.get_property("TargetDevices").await?;
        let mut have = Vec::new();
        for t in paths {
            let tp = Proxy::new(&self.conn, "org.shadowblip.InputPlumber", t, "org.shadowblip.Input.Target").await?;
            if let Ok(k) = tp.get_property::<String>("DeviceType").await {
                have.push(k);
            }
        }
        let mut a = have.clone();
        let mut b = want.to_vec();
        a.sort();
        b.sort();
        if a == b {
            return Ok(());
        }
        log::info!("pad devices {have:?} -> {want:?}");
        p.call_method("SetTargetDevices", &(want.to_vec(),)).await?;
        Ok(())
    }

    async fn adopt(&self, c: &str, tx: &mpsc::Sender<Event>) -> Result<()> {
        let p = self.proxy(c).await?;
        let name: String = p.get_property("Name").await.unwrap_or_default();
        if let Err(e) = self.set_targets(&p, &self.pad_devices).await {
            log::warn!("pad devices: {e:#}");
        }
        let devs: Vec<String> = p.get_property("DbusDevices").await?;
        if devs.is_empty() {
            anyhow::bail!("no DBus target device yet");
        }
        for d in devs {
            self.listen(d, tx.clone()).await?;
        }
        self.set_mode(c, Mode::Pass).await?;
        log::info!("pad: {name} ({c})");
        Ok(())
    }
}
