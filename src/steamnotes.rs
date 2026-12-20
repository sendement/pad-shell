//! Steam's notifications among ours. The helper (steam/, a user of its own)
//! reads them through the debugging port of Steam's interface and hands them
//! over; here they get their importance, and the port its file. The port is
//! asked for only while the guard (pad-shell-steam.nft) stands.

use crate::config::Config;
use crate::icons;
use crate::notes;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const SOCKET: &str = "/run/pad-shell-steam.sock";
const PORT: u16 = 8080;
const LOOK: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
struct Toast {
    id: u32,
    kind: u32,
    game: bool,
    minor: bool,
    title: String,
    body: String,
    pic: String,
    opens: bool,
}

/// Steam's kinds that matter: achievements, batteries, chat, updates, and
/// what Steam itself shows whatever is turned off.
fn urgency(kind: u32, minor: bool) -> u8 {
    match kind {
        // An achievement; low battery, too hot, the controller's battery.
        5 | 6 | 23 | 62 => if minor { 1 } else { 2 },
        // Messages of a friend and of a group, a call.
        8 | 9 | 17 => 2,
        // Updates of the system and of hardware, a restart for them.
        7 | 61 | 66 => 2,
        // Family sharing and play time run out, no room on the disk, the
        // dock's firmware.
        12 | 22 | 24 | 45 => 2,
        _ => 1,
    }
}

static OPEN: Mutex<Option<UnboundedSender<u32>>> = Mutex::new(None);

/// Do in Steam what a click on its card does.
pub fn open(id: u32) {
    if let Some(t) = &*OPEN.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = t.send(id);
    }
}

/// The helper is installed.
pub fn here() -> bool {
    Path::new(SOCKET).exists()
}

/// The guard refuses us as "prohibited", whether anybody listens or not.
pub fn guarded() -> bool {
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, PORT));
    TcpStream::connect_timeout(&to, Duration::from_millis(300)).is_err_and(|e| e.raw_os_error() == Some(libc::EHOSTUNREACH))
}

/// Steam has its port open: it was started after the file was put there.
pub fn port_open() -> bool {
    std::fs::read_to_string("/proc/net/tcp").is_ok_and(|t| listens(&t))
}

fn listens(table: &str) -> bool {
    table.lines().skip(1).any(|l| {
        let mut f = l.split_whitespace().skip(1);
        f.next().is_some_and(|a| a.ends_with(&format!(":{PORT:04X}"))) && f.nth(1) == Some("0A")
    })
}

fn steam() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/Steam")
}

/// The file that makes Steam open the port. Ours to take away only if it was
/// us who put it there (Decky does as well).
fn port(on: bool, steam: &Path, ours: &Path) -> std::io::Result<()> {
    let file = steam.join(".cef-enable-remote-debugging");
    match (on, file.exists()) {
        (true, false) if steam.is_dir() => {
            std::fs::create_dir_all(ours.parent().unwrap_or(ours))?;
            std::fs::write(ours, "")?;
            std::fs::write(file, "")
        }
        (false, there) if ours.exists() => {
            if there {
                std::fs::remove_file(file)?;
            }
            std::fs::remove_file(ours)
        }
        _ => Ok(()),
    }
}

pub fn spawn() {
    tokio::spawn(async {
        let mut said = String::new();
        loop {
            let on = Config::load().notes_steam;
            let safe = tokio::task::spawn_blocking(guarded).await.unwrap_or(false);
            if let Err(e) = port(on && safe, &steam(), &crate::profile::state_dir().join("steam-port")) {
                log::warn!("steam's port: {e}");
            }
            let now = match (on, safe) {
                (false, _) => String::new(),
                (true, false) => "steam's notifications: no guard, the port stays closed".into(),
                (true, true) => match listen().await {
                    Ok(()) => String::new(),
                    Err(e) => format!("steam's notifications: {e:#}"),
                },
            };
            if now != said && !now.is_empty() {
                log::warn!("{now}");
            }
            said = now;
            tokio::time::sleep(LOOK).await;
        }
    });
}

/// Till it is turned off or the helper leaves.
async fn listen() -> Result<()> {
    let s = UnixStream::connect(SOCKET).await.context(SOCKET)?;
    let (r, mut w) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    let (tx, mut rx): (_, UnboundedReceiver<u32>) = unbounded_channel();
    *OPEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    log::info!("steam's notifications are shown here");
    let mut look = tokio::time::interval(LOOK);
    loop {
        tokio::select! {
            l = lines.next_line() => match l? {
                Some(l) => came(&l),
                None => bail!("the helper left"),
            },
            Some(id) = rx.recv() => w.write_all(format!("open {id}\n").as_bytes()).await?,
            _ = look.tick() => if !Config::load().notes_steam {
                log::info!("steam shows its notifications itself");
                return Ok(());
            },
        }
    }
}

fn came(line: &str) {
    let Ok(t) = serde_json::from_str::<Toast>(line) else { return };
    // What it says is the user's own business: only the kind is logged.
    log::debug!("steam: kind {}{}", t.kind, if t.game { ", in a game" } else { "" });
    let pic = bytes(&t.pic)
        .and_then(|b| image::load_from_memory(&b).ok())
        .and_then(|i| {
            let i = i.to_rgba8();
            let (w, h) = i.dimensions();
            icons::raw(w as i32, h as i32, w as i32 * 4, 4, false, i.as_raw(), notes::PIC)
        })
        .or_else(|| icons::of("steam", notes::PIC));
    let title = if t.kind == 5 { format!("Достижение: {}", t.title) } else { t.title };
    notes::push("Steam", &title, &t.body, pic, urgency(t.kind, t.minor), t.opens.then_some(t.id));
}

/// Base64.
fn bytes(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut n) = (0u32, 0);
    for b in s.trim_end_matches('=').bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
            acc &= (1 << n) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_matters() {
        for k in [5, 6, 7, 8, 9, 61, 62] {
            assert_eq!(urgency(k, false), 2, "{k}");
        }
        // Friends online, downloads, a step towards an achievement.
        assert_eq!((urgency(4, false), urgency(1, false), urgency(5, true)), (1, 1, 1));
    }

    #[test]
    fn pictures_come_as_text() {
        assert_eq!(bytes("UEFEIQ==").unwrap(), b"PAD!");
        assert_eq!(bytes("UEFE").unwrap(), b"PAD");
        assert_eq!((bytes(""), bytes("a b")), (None, None));
    }

    #[test]
    fn the_port_in_the_table() {
        let t = "  sl  local_address rem_address   st\n   0: 0100007F:1F90 00000000:0000 0A 0:0\n";
        assert!(listens(t));
        assert!(!listens(&t.replace(" 0A ", " 01 ")) && !listens(&t.replace("1F90", "1F91")));
    }

    #[test]
    fn only_our_own_file_goes() {
        let d = std::env::temp_dir().join(format!("pad-shell-steam-{}", std::process::id()));
        let (steam, ours) = (d.join("steam"), d.join("state/steam-port"));
        let file = steam.join(".cef-enable-remote-debugging");
        std::fs::create_dir_all(&steam).unwrap();
        port(true, &steam, &ours).unwrap();
        assert!(file.exists() && ours.exists());
        port(false, &steam, &ours).unwrap();
        assert!(!file.exists() && !ours.exists());
        // Somebody else's.
        std::fs::write(&file, "").unwrap();
        port(true, &steam, &ours).unwrap();
        port(false, &steam, &ours).unwrap();
        assert!(file.exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
