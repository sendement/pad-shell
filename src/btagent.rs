//! The Bluetooth agent: the one BlueZ asks when a device pairs or wants
//! in. Without one, pairing from the panel left no key behind (headphones
//! connected once, and never again by themselves).
//!
//! No screen of its own: "just works" pairing (no codes). Devices already
//! paired or trusted come in; new ones only while the shell's Bluetooth
//! page looks for them (`open()`), not from anyone nearby at any time.

use futures_util::StreamExt;
use std::path::PathBuf;
use std::time::Duration;
use zbus::ObjectPath;
use zbus::{Connection, Proxy};

const PATH: &str = "/io/github/sendement/PadShell/BluetoothAgent";
/// How long after looking for devices new ones may pair.
const OPEN: Duration = Duration::from_secs(120);

fn mark() -> PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    run.join("pad-shell-bt-open")
}

/// New devices may pair for a while (the Bluetooth page is looking).
pub fn open() {
    let _ = std::fs::write(mark(), "");
}

fn is_open() -> bool {
    std::fs::metadata(mark()).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e < OPEN)
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
}

struct Agent {
    conn: Connection,
}

impl Agent {
    /// Paired or trusted already.
    async fn known(&self, dev: &ObjectPath<'_>) -> bool {
        let Ok(p) = Proxy::new(&self.conn, "org.bluez", dev.to_owned(), "org.bluez.Device1").await else { return false };
        let get = |n: &'static str| {
            let p = p.clone();
            async move { p.get_property::<bool>(n).await.unwrap_or(false) }
        };
        get("Paired").await || get("Trusted").await
    }

    async fn let_in(&self, what: &str, dev: &ObjectPath<'_>) -> Result<(), Error> {
        if is_open() || self.known(dev).await {
            log::info!("bluetooth agent: {what} {dev}: yes");
            return Ok(());
        }
        log::info!("bluetooth agent: {what} {dev}: no, nobody is pairing now");
        Err(Error::Rejected("not now".into()))
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {
        log::info!("bluetooth agent: released");
    }

    async fn request_authorization(&self, device: ObjectPath<'_>) -> Result<(), Error> {
        self.let_in("pairing", &device).await
    }

    async fn request_confirmation(&self, device: ObjectPath<'_>, _passkey: u32) -> Result<(), Error> {
        self.let_in("pairing (code)", &device).await
    }

    async fn authorize_service(&self, device: ObjectPath<'_>, _uuid: String) -> Result<(), Error> {
        self.let_in("service", &device).await
    }

    // Codes to type or show: there is nowhere to, these devices can't pair
    // here (yet).
    fn request_pin_code(&self, _device: ObjectPath<'_>) -> Result<String, Error> {
        Err(Error::Rejected("no keyboard".into()))
    }

    fn request_passkey(&self, _device: ObjectPath<'_>) -> Result<u32, Error> {
        Err(Error::Rejected("no keyboard".into()))
    }

    fn display_pin_code(&self, _device: ObjectPath<'_>, _code: String) {}

    fn display_passkey(&self, _device: ObjectPath<'_>, _passkey: u32, _entered: u16) {}

    fn cancel(&self) {}
}

pub fn spawn() {
    tokio::spawn(async {
        if let Err(e) = serve().await {
            log::warn!("bluetooth agent: {e:#}");
        }
    });
}

async fn serve() -> zbus::Result<()> {
    let conn = Connection::system().await?;
    conn.object_server().at(PATH, Agent { conn: conn.clone() }).await?;
    let bluez = Proxy::new(&conn, "org.bluez", "/org/bluez", "org.bluez.AgentManager1").await?;
    // Again whenever bluetoothd starts anew: it forgets us.
    let mut owners = bluez.receive_owner_changed().await?;
    let register = || async {
        let path = ObjectPath::try_from(PATH).expect("a path");
        match bluez.call_method("RegisterAgent", &(&path, "NoInputNoOutput")).await {
            Ok(_) => {}
            Err(zbus::Error::MethodError(n, ..)) if n.as_str() == "org.bluez.Error.AlreadyExists" => {}
            Err(e) => return Err(e),
        }
        bluez.call_method("RequestDefaultAgent", &(&path,)).await?;
        log::info!("bluetooth agent: registered");
        Ok(())
    };
    if let Err(e) = register().await {
        log::debug!("bluetooth agent: {e} (no bluetoothd yet?)");
    }
    while let Some(o) = owners.next().await {
        if o.is_some()
            && let Err(e) = register().await
        {
            log::warn!("bluetooth agent: {e}");
        }
    }
    Ok(())
}
