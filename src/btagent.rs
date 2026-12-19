//! The Bluetooth agent: the one BlueZ asks when a device pairs or wants
//! in. Without one, pairing from the panel left no key behind (headphones
//! connected once, and never again by themselves).
//!
//! Codes are asked in the password window: a number to agree with (phones,
//! computers), one to type on the device (keyboards), an old PIN. Devices already
//! paired or trusted come in; new ones only while the shell's Bluetooth
//! page looks for them (`open()`), not from anyone nearby at any time.

use futures_util::StreamExt;
use std::path::PathBuf;
use std::time::Duration;
use zbus::ObjectPath;
use zbus::{Connection, Proxy};
use crate::auth::{Answer, Ask, Cmd, Kind};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use std::sync::Mutex;
use zeroize::Zeroizing;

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
    window: Mutex<Sender<Cmd>>,
    /// The window open now, and since when.
    shown: Mutex<Option<(String, std::time::Instant)>>,
}

fn ask_id(dev: &ObjectPath<'_>) -> String {
    format!("bt:{dev}")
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

    async fn name(&self, dev: &ObjectPath<'_>) -> String {
        match Proxy::new(&self.conn, "org.bluez", dev.to_owned(), "org.bluez.Device1").await {
            Ok(p) => p.get_property::<String>("Alias").await.unwrap_or_else(|_| "Устройство".into()),
            Err(_) => "Устройство".into(),
        }
    }

    /// Opens the window; its answers.
    async fn ask(&self, kind: Kind, dev: &ObjectPath<'_>, number: Option<String>) -> Result<tokio::sync::mpsc::UnboundedReceiver<Answer>, Error> {
        let name = self.name(dev).await;
        let s = crate::actions::finger_setup(&mut crate::hypr::Hypr::new())
            .await
            .map_err(|e| Error::Rejected(format!("no screen: {e}")))?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let message = match kind {
            Kind::BtConfirm => format!("«{name}» хочет подключиться. На нём должно быть это же число."),
            Kind::BtShow => format!("Наберите это число на «{name}» и нажмите Enter."),
            _ => format!("«{name}» просит PIN-код. Он есть в инструкции к устройству."),
        };
        let id = ask_id(dev);
        let ask = Ask {
            id: id.clone(),
            kind,
            output: s.output,
            ui: s.menu,
            message,
            who: None,
            command: number,
            user: String::new(),
            answer: tx,
        };
        *self.shown.lock().unwrap() = Some((id, std::time::Instant::now()));
        self.window.lock().unwrap().send(Cmd::Ask(ask)).map_err(|_| Error::Rejected("no window".into()))?;
        Ok(rx)
    }

    /// A number or code the device shows us to type there: shown till it
    /// pairs, is cancelled, or a minute.
    async fn show(&self, dev: &ObjectPath<'_>, number: String) {
        let id = ask_id(dev);
        // Told again as keys are typed there: one window.
        if self.shown.lock().unwrap().as_ref().is_some_and(|s| s.0 == id && s.1.elapsed() < Duration::from_secs(60)) {
            return;
        }
        if !is_open() {
            return;
        }
        let Ok(mut rx) = self.ask(Kind::BtShow, dev, Some(number)).await else { return };
        let conn = self.conn.clone();
        let window = self.window.lock().unwrap().clone();
        let dev = dev.to_owned().into();
        tokio::spawn(async move {
            let dev: zbus::OwnedObjectPath = dev;
            let Ok(p) = Proxy::new(&conn, "org.bluez", dev.clone(), "org.bluez.Device1").await else { return };
            let until = tokio::time::Instant::now() + Duration::from_secs(60);
            loop {
                tokio::select! {
                    a = rx.recv() => {
                        // Put aside: the pairing too.
                        if matches!(a, Some(Answer::No)) {
                            let _ = p.call_method("CancelPairing", &()).await;
                        }
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {
                        if p.get_property::<bool>("Paired").await.unwrap_or(false) || tokio::time::Instant::now() > until {
                            let _ = window.send(Cmd::Drop(format!("bt:{}", dev.as_str())));
                            return;
                        }
                    }
                }
            }
        });
    }

    /// A PIN or passkey typed here.
    async fn typed(&self, dev: &ObjectPath<'_>) -> Result<Zeroizing<String>, Error> {
        if !is_open() {
            log::info!("bluetooth agent: code for {dev}: no, nobody is pairing now");
            return Err(Error::Rejected("not now".into()));
        }
        let mut rx = self.ask(Kind::BtPin, dev, None).await?;
        let a = rx.recv().await;
        self.shown.lock().unwrap().take();
        match a {
            Some(Answer::Password(p)) => {
                let _ = self.window.lock().unwrap().send(Cmd::Done);
                Ok(p)
            }
            _ => Err(Error::Rejected("refused".into())),
        }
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

    async fn request_confirmation(&self, device: ObjectPath<'_>, passkey: u32) -> Result<(), Error> {
        self.let_in("pairing (number)", &device).await?;
        // Paired already: it only checks again.
        if !is_open() {
            return Ok(());
        }
        let mut rx = self.ask(Kind::BtConfirm, &device, Some(format!("{passkey:06}"))).await?;
        let a = rx.recv().await;
        self.shown.lock().unwrap().take();
        match a {
            Some(Answer::Yes) => Ok(()),
            _ => {
                log::info!("bluetooth agent: {device}: the number was not agreed");
                Err(Error::Rejected("not the same".into()))
            }
        }
    }

    async fn authorize_service(&self, device: ObjectPath<'_>, _uuid: String) -> Result<(), Error> {
        self.let_in("service", &device).await
    }

    async fn request_pin_code(&self, device: ObjectPath<'_>) -> Result<String, Error> {
        let p = self.typed(&device).await?;
        let p = p.trim();
        if p.is_empty() || p.len() > 16 {
            return Err(Error::Rejected("1 to 16 characters".into()));
        }
        Ok(p.to_owned())
    }

    async fn request_passkey(&self, device: ObjectPath<'_>) -> Result<u32, Error> {
        let p = self.typed(&device).await?;
        p.trim().parse::<u32>().ok().filter(|n| *n <= 999_999).ok_or_else(|| Error::Rejected("not a number".into()))
    }

    async fn display_pin_code(&self, device: ObjectPath<'_>, code: String) {
        self.show(&device, code).await;
    }

    async fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, _entered: u16) {
        self.show(&device, format!("{passkey:06}")).await;
    }

    fn cancel(&self) {
        if let Some((id, _)) = self.shown.lock().unwrap().take() {
            log::info!("bluetooth agent: cancelled");
            let _ = self.window.lock().unwrap().send(Cmd::Drop(id));
        }
    }
}

pub fn spawn(window: Sender<Cmd>) {
    tokio::spawn(async {
        if let Err(e) = serve(window).await {
            log::warn!("bluetooth agent: {e:#}");
        }
    });
}

async fn serve(window: Sender<Cmd>) -> zbus::Result<()> {
    let conn = Connection::system().await?;
    conn.object_server().at(PATH, Agent { conn: conn.clone(), window: Mutex::new(window), shown: Mutex::new(None) }).await?;
    let bluez = Proxy::new(&conn, "org.bluez", "/org/bluez", "org.bluez.AgentManager1").await?;
    // Again whenever bluetoothd starts anew: it forgets us.
    let mut owners = bluez.receive_owner_changed().await?;
    let register = || async {
        let path = ObjectPath::try_from(PATH).expect("a path");
        // A screen to show numbers and a pad to say yes (and type).
        match bluez.call_method("RegisterAgent", &(&path, "KeyboardDisplay")).await {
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
