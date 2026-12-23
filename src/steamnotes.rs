//! Steam's notifications among ours. The helper (steam/, a user of its own)
//! reads them through the debugging port of Steam's interface and hands them
//! over; here they get their importance, and the port its file. The port is
//! asked for only while the guard (pad-shell-steam.nft) stands.

use crate::config::{self, Config};
use crate::lenta::Lang;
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

/// Root's part of the switch, run through pkexec.
fn guard() -> String {
    crate::part("pad-shell-steam-guard")
}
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
    Path::new(&guard()).exists()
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

/// Steam itself has it, not some other server.
fn held() -> bool {
    port_open()
        && std::fs::read_dir("/proc").is_ok_and(|d| {
            d.flatten().any(|e| std::fs::read(e.path().join("cmdline")).is_ok_and(|c| debugged(&c)))
        })
}

fn debugged(cmdline: &[u8]) -> bool {
    let mut args = cmdline.split(|b| *b == 0);
    args.next().is_some_and(|p| p.ends_with(b"steamwebhelper")) && args.any(|a| a == format!("--remote-debugging-port={PORT}").as_bytes())
}

/// The two switches of the settings.
pub fn set(l: &Lang, id: &str, on: bool) -> Result<()> {
    if on && !here() {
        bail!("{}", l.t("Needs the Steam helper: the pad-shell installer adds it", "Нужен помощник для Steam: его ставит установщик pad-shell"));
    }
    if id == "steam_guard" && !on {
        // In this order, or the port would stand open for a while.
        if Config::load().notes_steam {
            bail!("{}", l.t("Turn Steam's notifications off first", "Сначала выключите уведомления Steam"));
        }
        if held() {
            bail!("{}", l.t("Steam still holds the port: close it or start it anew, then turn this off", "Steam ещё держит порт: закройте или перезапустите его, потом выключите защиту"));
        }
    }
    config::set(id, toml_edit::value(on))?;
    if on == guarded() || (id == "notes_steam" && !on) {
        return Ok(());
    }
    config::set("steam_guard", toml_edit::value(on))?;
    // On its own: this process ends with the answer, the password takes time.
    let me = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "pad-shell".into());
    let (ok, e) = crate::lenta_net::act("systemd-run", &["--user", "--collect", "--quiet", &me, "steam-guard", if on { "on" } else { "off" }], 5);
    if !ok {
        settle(guarded())?;
        bail!("{e}");
    }
    Ok(())
}

/// The switches as things are: no guard, no notifications.
fn settle(guard: bool) -> Result<()> {
    config::set("steam_guard", toml_edit::value(guard))?;
    if !guard && Config::load().notes_steam {
        config::set("notes_steam", toml_edit::value(false))?;
    }
    Ok(())
}

/// `pad-shell steam-guard on|off`: ask root, then say how it went.
pub async fn switch(on: bool) -> Result<()> {
    // The daemon takes the port's file away first.
    let ours = crate::profile::state_dir().join("steam-port");
    for _ in 0..50 {
        if on || !ours.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let out = std::process::Command::new("pkexec").args([guard().as_str(), if on { "on" } else { "off" }]).output()?;
    let bad = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let now = guarded();
    settle(now)?;
    let words = match out.status.code() {
        Some(0) if now == on => if on { "Защита порта 8080 включена" } else { "Защита порта 8080 выключена, порт свободен" }.to_owned(),
        // Dismissed, or not allowed.
        Some(126 | 127) => "Защита порта 8080: пароль не введён, всё осталось как было".to_owned(),
        Some(3) => "Защита порта 8080 осталась: Steam ещё держит порт, перезапустите его".to_owned(),
        _ => {
            log::warn!("steam's guard: {bad}");
            format!("Защита порта 8080: не получилось. {}", crate::polkit::plain(&bad, 160))
        }
    };
    println!("{words}");
    crate::hypr::Hypr::new().note(&words).await;
    Ok(())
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
    fn who_holds_the_port() {
        assert!(debugged(b"./steamwebhelper\0-lang=ru\0--remote-debugging-port=8080\0"));
        assert!(!debugged(b"./steamwebhelper\0-lang=ru\0"));
        assert!(!debugged(b"grep\0steamwebhelper\0--remote-debugging-port=8080\0"));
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
