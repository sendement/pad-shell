//! What keeps the machine awake besides the seat: programs that ask so.
//! Hyprland's idle notifications already leave out the Wayland way
//! (idle-inhibit, which the idle time in `idle.rs` heeds); here are the
//! other two:
//!
//! - org.freedesktop.ScreenSaver on the session bus (Firefox, Chromium,
//!   mpv, VLC…), served here when nobody else serves it;
//! - logind's inhibitors ("idle" keeps the screen on and the machine up,
//!   "sleep" the machine up: downloads, `systemd-inhibit`).

use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use zbus::Connection;
use zbus::fdo::RequestNameFlags;

const NAME: &str = "org.freedesktop.ScreenSaver";

/// Cookie: the program's bus name, its name, why.
static HELD: Mutex<Option<HashMap<u32, (String, String, String)>>> = Mutex::new(None);

fn held<R>(f: impl FnOnce(&mut HashMap<u32, (String, String, String)>) -> R) -> R {
    let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// Who keeps it awake now (a program's name and why), if anybody: for the
/// screen to go dark (`sleep` false) or the machine to sleep (true).
pub fn kept(sleep: bool) -> Option<String> {
    if let Some((_, app, why)) = held(|h| h.values().next().cloned()) {
        return Some(format!("{app}: {why}"));
    }
    let v: Value = serde_json::from_str(&crate::lenta_net::run(
        "busctl",
        &["--system", "--json=short", "call", "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager", "ListInhibitors"],
    ))
    .unwrap_or(Value::Null);
    blocking(&v, sleep)
}

/// Of logind's list (what, who, why, mode, uid, pid): a block on idle, or
/// on sleep when it is sleep that is to be.
fn blocking(v: &Value, sleep: bool) -> Option<String> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    v["data"][0].as_array()?.iter().find_map(|x| {
        let what = s(&x[0]);
        let stops = what.split(':').any(|w| w == "idle" || (sleep && w == "sleep"));
        (x[3] == "block" && stops).then(|| format!("{}: {}", s(&x[1]), s(&x[2])))
    })
}

pub fn spawn() {
    tokio::spawn(async {
        if let Err(e) = run().await {
            log::info!("screensaver: {e:#}");
        }
    });
}

async fn run() -> Result<()> {
    let conn = Connection::session().await?;
    // Programs use either.
    conn.object_server().at("/org/freedesktop/ScreenSaver", Server).await?;
    conn.object_server().at("/ScreenSaver", Server).await?;
    conn.request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE).await?;
    log::info!("screensaver: ours (programs that play keep it awake)");
    // A program gone takes its asks with it.
    let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
    let mut gone = dbus.receive_name_owner_changed().await?;
    use futures_util::StreamExt;
    while let Some(sig) = gone.next().await {
        let Ok(a) = sig.args() else { continue };
        if a.new_owner().is_none() {
            let name = a.name().to_string();
            held(|h| h.retain(|_, v| v.0 != name));
        }
    }
    Ok(())
}

struct Server;

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl Server {
    async fn inhibit(&self, #[zbus(header)] header: zbus::message::Header<'_>, application_name: String, reason_for_inhibit: String) -> u32 {
        let owner = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let cookie = held(|h| {
            let c = (1..).find(|c| !h.contains_key(c)).unwrap_or(1);
            h.insert(c, (owner, application_name.clone(), reason_for_inhibit.clone()));
            c
        });
        log::debug!("screensaver: {application_name} keeps it awake ({reason_for_inhibit}), #{cookie}");
        cookie
    }

    async fn un_inhibit(&self, cookie: u32) {
        if let Some((_, app, _)) = held(|h| h.remove(&cookie)) {
            log::debug!("screensaver: {app} lets it rest, #{cookie}");
        }
    }

    /// The seat's idle time is Hyprland's: nothing to do.
    async fn simulate_user_activity(&self) {}

    async fn get_active(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_logind_blocks() {
        let v = serde_json::json!({ "data": [[
            ["sleep", "pad-shell", "The screen locks first", "delay", 1000, 10],
            ["handle-power-key", "pad-shell", "The shell handles the power button", "block", 1000, 10],
        ]] });
        assert_eq!(blocking(&v, true), None, "a delay and a key are no block");
        let v = serde_json::json!({ "data": [[["sleep", "paru", "Updating", "block", 0, 20]]] });
        assert_eq!(blocking(&v, false), None, "the screen may go dark");
        assert_eq!(blocking(&v, true).as_deref(), Some("paru: Updating"));
        let v = serde_json::json!({ "data": [[["idle:sleep", "mpv", "Playing", "block", 1000, 30]]] });
        assert_eq!(blocking(&v, false).as_deref(), Some("mpv: Playing"));
    }
}
