//! Which shell to start: this one (Hyprland) or another the machine has
//! (Steam's Gaming Mode, KDE…). `pad-shell select` is the session the login
//! manager starts by itself; it starts the shell chosen to start, at once,
//! or, with Xbox held at start, or when that shell wants a password, shows
//! the choice (`pad-shell select-ui`, in a Hyprland of its own).
//!
//! Each shell may be let in without a password (`shells.toml`); the others
//! ask for the gamepad code (or the password), as sudo does. The login is
//! done already by then: this keeps a shell from whoever holds the
//! machine, not from someone with a keyboard and a text console.
//!
//! Another shell next time without the choice: `next` (the power section
//! and Steam's "Switch to Desktop" write it, then end their session).

use crate::chord::Btn;
use anyhow::{Context, Result, bail};
use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Ours: what the login manager starts.
pub const SESSION: &str = "pad-shell-select";
const SESSIONS: &str = "/usr/share/wayland-sessions";
/// The choice, from the next start: `next` file's word for it.
pub const CHOOSE: &str = "choose";

#[derive(Debug, Clone, PartialEq)]
pub struct Shell {
    /// The session file's name: "hyprland", "gamescope-session".
    pub id: String,
    pub name: String,
    exec: String,
    desktops: String,
}

impl Shell {
    pub fn ours(&self) -> bool {
        self.id == "hyprland"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// The shell started at once.
    pub default: String,
    /// Shells let in without a password.
    pub free: Vec<String>,
    /// Shells left out of the choice (ours and the one set to start never).
    pub hidden: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { default: "hyprland".into(), free: vec!["hyprland".into(), "gamescope-session".into()], hidden: Vec::new() }
    }
}

fn prefs_path() -> PathBuf {
    crate::config::path().with_file_name("shells.toml")
}

impl Prefs {
    pub fn load() -> Prefs {
        std::fs::read_to_string(prefs_path()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let p = prefs_path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&p, toml::to_string(self)?)?;
        Ok(())
    }

    pub fn free(&self, id: &str) -> bool {
        self.free.iter().any(|f| f == id)
    }

    pub fn hidden(&self, s: &Shell) -> bool {
        !s.ours() && s.id != self.default && self.hidden.iter().any(|h| *h == s.id)
    }
}

/// The shells of this machine, ours first.
pub fn shells() -> Vec<Shell> {
    shells_in(Path::new(SESSIONS))
}

/// The shells to choose from: not the hidden ones.
pub fn shown(prefs: &Prefs) -> Vec<Shell> {
    shells().into_iter().filter(|s| !prefs.hidden(s)).collect()
}

fn shells_in(dir: &Path) -> Vec<Shell> {
    let mut out: Vec<Shell> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let id = p.file_stem()?.to_str()?.to_owned();
            if p.extension()? != "desktop" || id == SESSION {
                return None;
            }
            let text = std::fs::read_to_string(&p).ok()?;
            let get = |k: &str| {
                text.lines()
                    .skip_while(|l| l.trim() != "[Desktop Entry]")
                    .find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('=').map(|v| v.trim().to_owned()))
            };
            if get("Hidden").as_deref() == Some("true") || get("NoDisplay").as_deref() == Some("true") {
                return None;
            }
            let name = get("Name")?;
            Some(Shell { name: plain_name(&id, &name), exec: get("Exec")?, desktops: get("DesktopNames").unwrap_or_else(|| name.clone()), id })
        })
        .collect();
    // The same Hyprland through uwsm: one is enough.
    if out.iter().any(|s| s.id == "hyprland") {
        out.retain(|s| s.id != "hyprland-uwsm");
    }
    out.sort_by_key(|s| (!s.ours(), s.id != "gamescope-session", s.name.to_lowercase()));
    out
}

fn plain_name(id: &str, name: &str) -> String {
    match id {
        "hyprland" => "pad-shell".into(),
        "gamescope-session" | "gamescope-session-steam" => "Steam".into(),
        "plasma" | "plasmawayland" => "KDE Plasma".into(),
        _ => name.into(),
    }
}

fn next_path() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    state.join("pad-shell/next-shell")
}

/// The next start goes to this shell (or `CHOOSE`), once.
pub fn set_next(id: &str) -> Result<()> {
    let p = next_path();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, id)?;
    Ok(())
}

fn take_next() -> Option<String> {
    let p = next_path();
    let v = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    Some(v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Gamepads, not the shell's own made-up ones.
fn pads() -> Vec<Device> {
    pads_at().into_iter().map(|(_, d)| d).collect()
}

fn pads_at() -> Vec<(PathBuf, Device)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir("/dev/input")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|p| Device::open(&p).ok().map(|d| (p, d)))
        .filter(|(_, d)| d.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_SOUTH)))
        .filter(|(_, d)| d.input_id().bus_type() != evdev::BusType::BUS_VIRTUAL || !d.name().unwrap_or("").starts_with("pad-shell"))
        .collect()
}

/// The key that asks for the choice at start: Xbox (Guide).
const ASK: KeyCode = KeyCode::BTN_MODE;

/// Xbox is held, or pressed, on a pad at start. Pads send nothing till they
/// are opened (a key held from before is not in their state yet), so any
/// word of the key in a short while counts: held, pressed or let go.
pub fn held() -> bool {
    use std::collections::HashMap;
    let start = Instant::now();
    let mut open: HashMap<PathBuf, Device> = HashMap::new();
    let mut first: Option<Instant> = None;
    loop {
        for (p, d) in pads_at() {
            if open.contains_key(&p) {
                continue;
            }
            let _ = d.set_nonblocking(true);
            log::info!("select: pad after {:?}: {}", start.elapsed(), d.name().unwrap_or("?"));
            first.get_or_insert_with(Instant::now);
            open.insert(p, d);
        }
        for d in open.values_mut() {
            if d.get_key_state().is_ok_and(|k| k.contains(ASK)) {
                log::info!("select: Xbox held, after {:?}", start.elapsed());
                return true;
            }
            if let Ok(events) = d.fetch_events()
                && events.into_iter().any(|e| e.event_type() == evdev::EventType::KEY && e.code() == ASK.code())
            {
                log::info!("select: Xbox pressed, after {:?}", start.elapsed());
                return true;
            }
        }
        let over = match first {
            Some(f) => f.elapsed() > Duration::from_millis(2000),
            None => start.elapsed() > Duration::from_secs(5),
        };
        if over {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Become that shell: its session command, in this login.
fn exec(s: &Shell) -> anyhow::Error {
    use std::os::unix::process::CommandExt;
    log::info!("select: starting {} ({})", s.id, s.exec);
    // For the session's script: a shell ran (its end is the session's).
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::write(run.join("pad-shell-select.ran"), &s.id);
    // The chooser's Hyprland put its display into the user manager's
    // environment; a shell started there (gamescope) would look for it.
    const GONE: [&str; 4] = ["WAYLAND_DISPLAY", "DISPLAY", "HYPRLAND_INSTANCE_SIGNATURE", "XDG_CURRENT_DESKTOP"];
    let _ = std::process::Command::new("systemctl").args(["--user", "unset-environment"]).args(GONE).status();
    std::process::Command::new("/bin/sh")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .arg("-c")
        .arg(format!("exec {}", s.exec))
        .env("XDG_SESSION_DESKTOP", &s.id)
        .env("DESKTOP_SESSION", &s.id)
        .env("XDG_CURRENT_DESKTOP", s.desktops.replace(';', ":").trim_end_matches(':'))
        .exec()
        .into()
}

fn result_path() -> PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    run.join("pad-shell-select")
}

/// `pad-shell select`: the login session.
pub fn session() -> Result<()> {
    let all = shells();
    let prefs = Prefs::load();
    let next = take_next();
    let find = |id: &str| all.iter().find(|s| s.id == id);
    let want = match next.as_deref() {
        Some(CHOOSE) => None,
        Some(id) => find(id),
        None if held() => None,
        None => find(&prefs.default).or(all.first()),
    };
    if let Some(s) = want.filter(|s| prefs.free(&s.id)) {
        return Err(exec(s));
    }
    // The choice, in a Hyprland of its own; what was chosen comes back.
    let _ = std::fs::remove_file(result_path());
    let conf = write_conf(want.map(|s| s.id.as_str()))?;
    let status = std::process::Command::new("Hyprland")
        .arg("-c")
        .arg(&conf)
        .env("XDG_CURRENT_DESKTOP", "Hyprland")
        .env("XDG_SESSION_DESKTOP", "hyprland")
        .status();
    log::info!("select: the choice is over: {status:?}");
    let chosen = std::fs::read_to_string(result_path()).ok();
    let _ = std::fs::remove_file(result_path());
    match chosen.as_deref().and_then(|id| find(id.trim())) {
        Some(s) => Err(exec(s)),
        None => {
            // Gone without a choice: the login manager starts us again;
            // not in a hurry, should it keep failing.
            std::thread::sleep(Duration::from_secs(2));
            bail!("nothing chosen")
        }
    }
}

fn write_conf(asked: Option<&str>) -> Result<PathBuf> {
    let me = std::env::current_exe().context("own path")?;
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let p = dir.join("pad-shell-select.lua");
    let ask = asked.map(|a| format!(" --ask {a}")).unwrap_or_default();
    std::fs::write(
        &p,
        format!(
            r#"-- pad-shell: the shell chooser's own Hyprland (written anew each time).
hl.monitor({{ output = "", mode = "preferred", position = "auto", scale = 1 }})
hl.config({{
    misc = {{ disable_hyprland_logo = true, disable_watchdog_warning = true, disable_splash_rendering = true, background_color = 0xff0f1118 }},
    animations = {{ enabled = false }},
    cursor = {{ inactive_timeout = 1 }},
}})
hl.on("hyprland.start", function()
    -- (However it ends, this Hyprland does with it: never an empty screen.)
    hl.exec_cmd([[{me} select-ui{ask}; hyprctl dispatch 'hl.dsp.exit()']])
end)
"#,
            me = me.display()
        ),
    )?;
    Ok(p)
}

// ------------------------------------------------------------ the pads

/// Buttons of all pads, as they come (a thread; nav from sticks too).
pub fn read_pads(tx: tokio::sync::mpsc::UnboundedSender<(Btn, bool)>) {
    std::thread::spawn(move || {
        let mut known: Vec<PathBuf> = Vec::new();
        loop {
            for d in pads() {
                let Some(path) = d.physical_path().map(PathBuf::from).or_else(|| d.name().map(PathBuf::from)) else { continue };
                if known.contains(&path) {
                    continue;
                }
                known.push(path.clone());
                let tx = tx.clone();
                std::thread::spawn(move || {
                    read_one(d, &tx);
                    log::info!("select: pad {} gone", path.display());
                });
            }
            std::thread::sleep(Duration::from_secs(2));
            if tx.is_closed() {
                return;
            }
        }
    });
}

fn read_one(mut d: Device, tx: &tokio::sync::mpsc::UnboundedSender<(Btn, bool)>) {
    let range = |c: AbsoluteAxisCode| {
        d.get_absinfo().ok().and_then(|mut a| a.find(|(code, _)| *code == c).map(|(_, i)| (i.minimum(), i.maximum())))
    };
    let (x, y) = (range(AbsoluteAxisCode::ABS_X), range(AbsoluteAxisCode::ABS_Y));
    // Tilted past half: a press of that way.
    let mut stick = [0i8; 2];
    loop {
        let Ok(events) = d.fetch_events() else { return };
        for e in events.collect::<Vec<_>>() {
            let mut send = |b, down| {
                let _ = tx.send((b, down));
            };
            match e.destructure() {
                EventSummary::Key(_, k, v) if v != 2 => {
                    let b = match k {
                        KeyCode::BTN_DPAD_UP => Some(Btn::Up),
                        KeyCode::BTN_DPAD_DOWN => Some(Btn::Down),
                        KeyCode::BTN_DPAD_LEFT => Some(Btn::Left),
                        KeyCode::BTN_DPAD_RIGHT => Some(Btn::Right),
                        _ => crate::pad::btn_of(k),
                    };
                    if let Some(b) = b {
                        send(b, v == 1);
                    }
                }
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_HAT0X, v) => hat(v, Btn::Left, Btn::Right, &mut send),
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_HAT0Y, v) => hat(v, Btn::Up, Btn::Down, &mut send),
                EventSummary::AbsoluteAxis(_, c @ (AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y), v) => {
                    let (i, r, ways) = if c == AbsoluteAxisCode::ABS_X { (0, x, (Btn::Left, Btn::Right)) } else { (1, y, (Btn::Up, Btn::Down)) };
                    let Some((lo, hi)) = r else { continue };
                    let k = (v - lo) as f32 / (hi - lo).max(1) as f32 * 2.0 - 1.0;
                    let now = if k < -0.5 { -1 } else if k > 0.5 { 1 } else { 0 };
                    if now != stick[i] {
                        if now != 0 {
                            send(if now < 0 { ways.0 } else { ways.1 }, true);
                        }
                        stick[i] = now;
                    }
                }
                _ => {}
            }
        }
    }
}

fn hat(v: i32, neg: Btn, pos: Btn, send: &mut impl FnMut(Btn, bool)) {
    match v {
        -1 => send(neg, true),
        1 => send(pos, true),
        _ => {
            send(neg, false);
            send(pos, false);
        }
    }
}

/// The user's own password, as PAM's unix helper checks it (no root needed
/// for one's own).
pub fn password_right(password: &str) -> bool {
    use std::io::Write;
    let user = std::env::var("USER").unwrap_or_default();
    let child = std::process::Command::new("/usr/bin/unix_chkpwd")
        .args([user.as_str(), "nullok"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    if let Some(mut i) = child.stdin.take() {
        let mut buf = zeroize::Zeroizing::new(password.as_bytes().to_vec());
        buf.push(0);
        let _ = i.write_all(&buf);
    }
    child.wait().is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_of_the_machine() {
        let d = std::env::temp_dir().join(format!("pad-shell-sessions-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = |n: &str, t: &str| std::fs::write(d.join(n), format!("[Desktop Entry]\n{t}")).unwrap();
        f("hyprland.desktop", "Name=Hyprland\nExec=/usr/bin/start-hyprland\n");
        f("hyprland-uwsm.desktop", "Name=Hyprland (uwsm)\nExec=uwsm start hyprland\n");
        f("gamescope-session.desktop", "Name=Gamescope\nExec=start-gamescope-session\nDesktopNames=gamescope\n");
        f("plasma.desktop", "Name=Plasma (Wayland)\nExec=/usr/lib/plasma-dbus-run-session-if-needed startplasma-wayland\nDesktopNames=KDE\n");
        f("pad-shell-select.desktop", "Name=pad-shell\nExec=pad-shell select\n");
        f("hidden.desktop", "Name=X\nExec=x\nHidden=true\n");
        let s = shells_in(&d);
        let names: Vec<(&str, &str)> = s.iter().map(|s| (s.id.as_str(), s.name.as_str())).collect();
        assert_eq!(names, [("hyprland", "pad-shell"), ("gamescope-session", "Steam"), ("plasma", "KDE Plasma")]);
        assert_eq!(s[1].desktops, "gamescope");
        let _ = std::fs::remove_dir_all(&d);
        let p = Prefs::default();
        assert!(p.free("hyprland") && p.free("gamescope-session") && !p.free("plasma"));
    }
}
