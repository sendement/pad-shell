//! The update itself: a user service of its own (it goes on should the shell
//! be started anew), with pacman, paru and Flatpak in a terminal of ours.
//! Read out of what they draw there: how far it is, what is being done, what
//! is asked. All of it goes to a file the page (src/updates.rs) shows; the
//! password is asked in the shell's window (src/askpass.rs).

use crate::term::{MARK, Term};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const UNIT: &str = "pad-shell-update";
/// Wide enough for pacman's bars, and readable in the panel.
const COLS: usize = 120;
const ROWS: usize = 40;
/// Lines of the log in the state itself.
const TAIL: usize = 60;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Is {
    #[default]
    Wait,
    Run,
    Done,
    Failed,
}

/// Something being done, for the page to put in words.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Now {
    /// password, sync, resolve, download, check, install, remove, hooks,
    /// build.
    pub what: String,
    pub name: String,
    pub i: usize,
    pub n: usize,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Step {
    /// system, aur, flatpak.
    pub id: String,
    pub is: Is,
    /// How much of the whole it is, about.
    pub weight: f32,
    pub part: f32,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Question {
    pub id: u32,
    pub text: String,
    /// Yes or no; else something is to be typed.
    pub yes_no: bool,
    pub default: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Run {
    pub pid: u32,
    pub ended: bool,
    pub stopped: bool,
    pub steps: Vec<Step>,
    pub now: Now,
    /// Packages done with.
    pub done: Vec<String>,
    pub question: Option<Question>,
    pub errors: Vec<String>,
    /// Sites that did not say whether they have anything newer.
    #[serde(default)]
    pub silent: Vec<String>,
    /// Settings files the packages brought anew beside the person's own.
    pub pacnew: Vec<String>,
    pub reboot: bool,
    pub tail: Vec<String>,
    /// AUR packages built or being built.
    #[serde(skip)]
    pub built: Vec<String>,
}

impl Run {
    pub fn part(&self) -> f32 {
        let all: f32 = self.steps.iter().map(|s| s.weight).sum();
        self.steps.iter().map(|s| s.weight * s.part).sum::<f32>() / all.max(0.001)
    }

    pub fn running(&self) -> bool {
        !self.ended && std::fs::read(format!("/proc/{}/cmdline", self.pid)).is_ok_and(|c| c.windows(10).any(|w| w == b"update-run"))
    }

    pub fn failed(&self) -> bool {
        !self.running() && (!self.ended || self.steps.iter().any(|s| s.is == Is::Failed))
    }

    /// Not while files are being replaced.
    pub fn may_stop(&self) -> bool {
        !matches!(self.now.what.as_str(), "install" | "remove" | "hooks")
    }
}

fn at(name: &str) -> PathBuf {
    crate::profile::state_dir().join(name)
}

pub fn log_file() -> PathBuf {
    at("update.log")
}

pub fn load() -> Option<Run> {
    serde_json::from_str(&std::fs::read_to_string(at("update-run.json")).ok()?).ok()
}

/// Seen: the page is as before it.
pub fn forget() {
    let _ = std::fs::remove_file(at("update-run.json"));
}

fn save(r: &Run) {
    let tmp = at("update-run.json.new");
    if let Ok(t) = serde_json::to_string(r)
        && std::fs::write(&tmp, t).is_ok()
    {
        let _ = std::fs::rename(&tmp, at("update-run.json"));
    }
}

/// The program that runs now, also when a new one was put in its place.
pub fn exe() -> String {
    let e = std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned();
    e.trim_end_matches(" (deleted)").to_owned()
}

pub fn start() -> Result<()> {
    anyhow::ensure!(!load().is_some_and(|r| r.running()), "Обновление уже идёт");
    let mut c = Command::new("systemd-run");
    c.args(["--user", "--collect", "--quiet", "--unit", UNIT]);
    for k in ["PATH", "XDG_STATE_HOME", "XDG_CONFIG_HOME", "HYPRLAND_INSTANCE_SIGNATURE", "WAYLAND_DISPLAY"] {
        if let Ok(v) = std::env::var(k) {
            c.arg(format!("--setenv={k}={v}"));
        }
    }
    let o = c.arg(exe()).arg("update-run").output().context("systemd-run")?;
    anyhow::ensure!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr).trim());
    Ok(())
}

pub fn answer(q: u32, text: &str) -> Result<()> {
    Ok(std::fs::write(at("update-answer"), format!("{q}\n{text}"))?)
}

pub fn stop() -> Result<()> {
    Ok(std::fs::write(at("update-stop"), b"")?)
}

// ------------------------------------------------------------- the reading

/// "(3/48) upgrading mesa  [###] 45%" → 3, 48, "upgrading mesa", 45.
fn counted(s: &str) -> Option<(usize, usize, &str, Option<f32>)> {
    let (nums, rest) = s.trim().strip_prefix('(')?.split_once(')')?;
    let (i, n) = nums.split_once('/')?;
    let (i, n) = (i.trim().parse().ok()?, n.trim().parse().ok()?);
    let rest = rest.trim();
    let words = rest.rsplit_once(" [").map_or(rest, |r| r.0).trim_end();
    Some((i, n, words, percent(rest)))
}

/// The one at the end, 0..1.
fn percent(s: &str) -> Option<f32> {
    let w = s.trim_end().strip_suffix('%')?;
    let from = w.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + w[i..].chars().next().map_or(1, char::len_utf8));
    w[from..].parse::<f32>().ok().map(|p| (p / 100.0).min(1.0))
}

impl Run {
    fn step(&mut self) -> Option<&mut Step> {
        self.steps.iter_mut().find(|s| s.is == Is::Run)
    }

    /// Never back.
    fn to(&mut self, part: f32) {
        if let Some(s) = self.step() {
            s.part = s.part.max(part.clamp(0.0, 1.0));
        }
    }

    fn doing(&mut self, what: &str, name: &str, i: usize, n: usize) {
        self.now = Now { what: what.into(), name: name.into(), i, n };
    }

    /// One piece of what was drawn. `aur`: how many of those there are.
    fn read(&mut self, s: &str, aur: usize) {
        let s = s.trim();
        if let Some(m) = s.strip_prefix(MARK) {
            let w: Vec<&str> = m.split_whitespace().collect();
            match w[..] {
                ["step", id] => {
                    self.now = Now::default();
                    if let Some(s) = self.steps.iter_mut().find(|s| s.id == id) {
                        s.is = Is::Run;
                    }
                }
                ["end", code] => {
                    if let Some(s) = self.step() {
                        (s.is, s.part) = if code == "0" { (Is::Done, 1.0) } else { (Is::Failed, s.part) };
                    }
                }
                ["refused"] => self.stopped = true,
                ["password"] => self.doing("password", "", 0, 0),
                _ => {}
            }
            return;
        }
        if let Some(e) = s.strip_prefix("error: ").or(s.strip_prefix("==> ERROR: ")).or(s.strip_prefix("Error: ")) {
            // paru goes on without it: not known if there is a newer one.
            if let Some(site) = e.strip_prefix("timed out looking for devel update: ") {
                self.silent.push(site.to_owned());
                return;
            }
            if self.errors.len() < 8 && !self.errors.iter().any(|x| x == e) {
                self.errors.push(e.to_owned());
            }
            return;
        }
        if let Some((_, new)) = s.split_once(" installed as ")
            && new.ends_with(".pacnew")
        {
            self.pacnew.push(new.to_owned());
            return;
        }
        match self.step().map(|s| s.id.clone()).as_deref() {
            Some("system") => self.pacman(s, 0.0, 1.0),
            Some("aur") => self.paru(s, aur.max(1)),
            Some("flatpak") => self.flatpak(s),
            _ => {}
        }
    }

    /// pacman's, as the part `from`..`to` of the step.
    fn pacman(&mut self, s: &str, from: f32, to: f32) {
        let at = |p: f32| from + (to - from) * p;
        if let Some(t) = s.strip_prefix(":: ") {
            match t {
                _ if t.starts_with("Synchronizing") => self.doing("sync", "", 0, 0),
                _ if t.starts_with("Starting full") => self.doing("resolve", "", 0, 0),
                _ if t.starts_with("Retrieving packages") => self.doing("download", "", 0, 0),
                _ if t.starts_with("Running pre-") => self.doing("hooks", "", 0, 0),
                _ if t.starts_with("Processing") => self.to(at(0.55)),
                _ if t.starts_with("Running post-") => {
                    self.doing("hooks", "", 0, 0);
                    self.to(at(0.92));
                }
                _ => {}
            }
            return;
        }
        if let Some(t) = s.strip_prefix("Total (") {
            // All the downloads together.
            let Some((i, n, _, p)) = counted(&format!("({t}")) else { return };
            self.doing("download", "", i, n);
            self.to(at(0.02 + 0.43 * p.unwrap_or(0.0)));
            return;
        }
        let Some((i, n, words, p)) = counted(s) else { return };
        let full = i as f32 / n.max(1) as f32;
        const CHECKS: [&str; 5] = ["checking keys", "checking package", "loading package", "checking for file", "checking available"];
        if let Some(k) = CHECKS.iter().position(|c| words.starts_with(c)) {
            self.doing("check", "", i, n);
            self.to(at(0.45 + 0.02 * (k as f32 + p.unwrap_or(full))));
            return;
        }
        let (verb, name) = words.split_once(' ').unwrap_or((words, ""));
        let what = match verb {
            "upgrading" | "installing" | "reinstalling" | "downgrading" => "install",
            "removing" => "remove",
            // "(2/9) Reloading system manager configuration..."
            _ => {
                self.doing("hooks", words.trim_end_matches('.'), i, n);
                if self.step().is_some_and(|s| s.part >= at(0.55)) {
                    self.to(at(0.92 + 0.08 * full));
                }
                return;
            }
        };
        let p = p.unwrap_or(0.0);
        self.doing(what, name, i, n);
        self.to(at(0.55 + 0.37 * ((i as f32 - 1.0 + p) / n.max(1) as f32)));
        if p >= 1.0 && what == "install" && !self.done.iter().any(|d| d == name) {
            self.done.push(name.to_owned());
        }
    }

    fn paru(&mut self, s: &str, n: usize) {
        // "==> Making package: foo 1.2-1 (Mon …)", more than once each.
        if let Some(t) = s.strip_prefix("==> Making package: ") {
            let name = t.split_whitespace().next().unwrap_or_default();
            if !self.built.iter().any(|b| b == name) {
                self.built.push(name.to_owned());
            }
            let i = self.built.len().min(n);
            self.doing("build", name, i, n);
            self.to(0.75 * (i as f32 - 1.0) / n as f32);
        } else if s.starts_with("==> Starting build") {
            self.to(0.75 * (self.now.i as f32 - 0.7) / n as f32);
        } else if s.starts_with("==> Finished making") {
            self.to(0.75 * self.now.i as f32 / n as f32);
        } else if s.starts_with(":: Resolving") || s.starts_with(":: Calculating") || s.starts_with(":: Looking for") {
            self.doing("resolve", "", 0, 0);
        } else if self.now.what != "build"
            // A build counts what it compiles in the same way.
            || counted(s).is_some_and(|c| ["checking ", "installing ", "upgrading ", "reinstalling ", "downgrading ", "removing "].iter().any(|v| c.2.starts_with(v)))
        {
            self.pacman(s, 0.75, 1.0);
        }
    }

    /// "Updating 1/3… ████ 45%  2.3 MB/s"
    fn flatpak(&mut self, s: &str) {
        let Some(t) = s.strip_prefix("Updating ").or(s.strip_prefix("Installing ")).or(s.strip_prefix("Uninstalling ")) else {
            if s.starts_with("Looking for") {
                self.doing("resolve", "", 0, 0);
            }
            return;
        };
        let (nums, rest) = t.split_once('…').or(t.split_once("...")).unwrap_or((t, ""));
        let (i, n) = nums.split_once('/').and_then(|(i, n)| Some((i.trim().parse().ok()?, n.trim().parse().ok()?))).unwrap_or((1usize, 1usize));
        let p = rest.split_whitespace().find_map(percent).unwrap_or(0.0);
        self.doing("download", "", i, n);
        self.to((i as f32 - 1.0 + p) / n.max(1) as f32);
    }
}

/// What to do with something unfinished on the terminal's last line.
#[derive(Debug, PartialEq)]
enum Asked {
    /// This at once: it was agreed to by starting.
    Say(&'static str),
    Ask(Question),
    /// A password asked in the terminal: not one to type through a file.
    Secret,
}

fn asked(s: &str) -> Option<Asked> {
    let text = s.trim_start_matches(":: ").trim_start_matches("==> ").trim();
    // paru: "Proceed with installation? [Y/n]:"
    let text = text.strip_suffix(':').map(str::trim_end).filter(|t| t.to_lowercase().ends_with("[y/n]")).unwrap_or(text);
    let low = text.to_lowercase();
    let yes = if low.ends_with("[y/n]") { text.ends_with("[Y/n]") } else {
        if low.ends_with("assword:") || low.contains("[sudo] password") || low.contains("passphrase") {
            return Some(Asked::Secret);
        }
        // "Enter a number (default=1):"
        let d = low.split_once("(default=").and_then(|d| d.1.split(')').next()).unwrap_or_default().to_owned();
        return (low.ends_with(':') && low.contains("(default=")).then(|| {
            Asked::Ask(Question { id: 0, text: text.trim_end_matches(':').to_owned(), yes_no: false, default: d })
        });
    };
    if yes && (text.starts_with("Proceed") || text.starts_with("Replace ")) {
        return Some(Asked::Say("y"));
    }
    let text = text[..text.len() - 5].trim_end().to_owned();
    Some(Asked::Ask(Question { id: 0, text, yes_no: true, default: if yes { "y" } else { "n" }.into() }))
}

/// Silent for long with something like this last: a question we do not know,
/// better shown than waited on for ever.
fn stuck(s: &str) -> Option<Asked> {
    let text = s.trim_start_matches(":: ").trim_start_matches("==> ").trim();
    text.ends_with([':', '?', ']', '>'])
        .then(|| Asked::Ask(Question { id: 0, text: text.to_owned(), yes_no: false, default: String::new() }))
}

/// Since the machine was started: what the last update left to a restart.
fn left_to_restart() -> bool {
    let booted = std::fs::read_to_string("/proc/stat").ok().and_then(|t| t.lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse::<u64>().ok()));
    let when = std::fs::metadata(at("update-run.json")).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let (Some(booted), Some(when), Some(old)) = (booted, when, load()) else { return false };
    when.as_secs() > booted && (old.reboot || wants_reboot(&old.done))
}

/// Do these want the machine started anew to be in use?
fn wants_reboot(done: &[String]) -> bool {
    let kernel = |n: &str| n == "linux" || (n.starts_with("linux-") && !["linux-api", "linux-firmware-", "linux-tools"].iter().any(|x| n.starts_with(x)) && !n.ends_with("-headers") && !n.ends_with("-docs"));
    done.iter().any(|n| {
        kernel(n) || n.starts_with("nvidia-utils") || matches!(n.as_str(), "systemd" | "glibc" | "amd-ucode" | "intel-ucode" | "hyprland" | "dbus-broker")
    })
}

// ------------------------------------------------------------- the running

/// What runs in the terminal: one session, so sudo asks once for all of it.
fn script(aur: bool, flatpak: bool) -> String {
    let mut s = String::from(
        r#"m() { printf '\036%s\n' "$*"; }
trap 'exit 130' INT
m step system
m password
# The window first: sudo asking in vain counts as a wrong password.
sudo -n -v 2>/dev/null || "$SUDO_ASKPASS" update-ask || { m refused; m end 1; exit 1; }
sudo -A -v || { m end 1; exit 1; }
( while sleep 50; do sudo -n -v; done >/dev/null 2>&1 ) & keep=$!
trap 'kill $keep 2>/dev/null' EXIT
all=0
sudo -A pacman -Syu; r=$?; m end $r
[ $r = 0 ] || exit $r
[ -e "$STOP" ] && exit 130
"#,
    );
    if aur {
        s += "m step aur\nparu -Sua --skipreview --sudoflags=-A; r=$?; m end $r\n[ $r = 0 ] || all=$r\n[ -e \"$STOP\" ] && exit 130\n";
    }
    if flatpak {
        s += "m step flatpak\nflatpak update -y; r=$?; m end $r\n[ $r = 0 ] || all=$r\n";
    }
    s + "exit $all\n"
}

fn in_pty(script: &str) -> Result<(Child, std::fs::File)> {
    let size = libc::winsize { ws_row: ROWS as u16, ws_col: COLS as u16, ws_xpixel: 0, ws_ypixel: 0 };
    let (mut m, mut s) = (0, 0);
    let r = unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), &size) };
    anyhow::ensure!(r == 0, "openpty: {}", std::io::Error::last_os_error());
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
    unsafe {
        libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(s, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let mut c = Command::new("sh");
    c.args(["-c", script])
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave))
        .env("LC_ALL", "C.UTF-8")
        .env_remove("LANGUAGE")
        .env("TERM", "xterm-256color")
        .env("PAGER", "cat")
        .env("STOP", at("update-stop"))
        .env("SUDO_ASKPASS", exe())
        .env(crate::askpass::ENV, "1");
    unsafe {
        c.pre_exec(|| {
            // Ctrl+C works whatever we were started by.
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGQUIT, libc::SIG_DFL);
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = c.spawn().context("sh")?;
    Ok((child, std::fs::File::from(master)))
}

fn tell(body: &str) {
    let _ = Command::new("notify-send").args(["-a", "pad-shell", "-i", "system-software-update", "Обновления", body]).status();
}

/// No sleep and no shutdown meanwhile, the lid closed too.
async fn awake() -> Option<(zbus::Connection, zbus::OwnedFd)> {
    let c = zbus::Connection::system().await.ok()?;
    let p = zbus::Proxy::new(&c, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await.ok()?;
    for what in ["sleep:shutdown:handle-lid-switch", "sleep:shutdown", "sleep"] {
        match p.call_method("Inhibit", &(what, "pad-shell", "Идёт обновление системы", "block")).await {
            Ok(r) => {
                let fd = r.body().deserialize().ok()?;
                return Some((c, fd));
            }
            Err(e) => log::warn!("update: {what} not held off: {e}"),
        }
    }
    None
}

/// `pad-shell update-run`.
pub async fn run() -> Result<()> {
    anyhow::ensure!(!load().is_some_and(|r| r.running() && r.pid != std::process::id()), "an update runs already");
    let _awake = awake().await;
    tokio::task::spawn_blocking(work).await?
}

fn work() -> Result<()> {
    std::fs::create_dir_all(crate::profile::state_dir())?;
    let _ = std::fs::remove_file(at("update-answer"));
    let _ = std::fs::remove_file(at("update-stop"));
    let found = crate::updates::load();
    let restart = left_to_restart();
    let has = crate::updates::has;
    let aur = has("paru") && crate::config::Config::load().updates_aur;
    let flatpak = has("flatpak");
    let step = |id: &str, weight: f32| Step { id: id.into(), weight, ..Default::default() };
    let mut run = Run { pid: std::process::id(), ..Default::default() };
    run.steps.push(step("system", 5.0 + found.pacman.len() as f32));
    if aur {
        run.steps.push(step("aur", 1.0 + 8.0 * found.aur.len() as f32));
    }
    if flatpak {
        run.steps.push(step("flatpak", 1.0 + 2.0 * found.flatpak.len() as f32));
    }
    save(&run);
    let (mut child, mut tty) = in_pty(&script(aur, flatpak))?;
    unsafe { libc::fcntl(tty.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    let mut term = Term::new(COLS, ROWS);
    let (mut heard, mut saved, mut logged) = (Instant::now(), Instant::now(), Instant::now());
    let (mut changed, mut questions, mut fresh_log) = (true, 0, true);
    let mut asked_stop = None;
    let mut buf = [0u8; 16384];
    let status = loop {
        let over = child.try_wait()?;
        let mut p = libc::pollfd { fd: tty.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, if over.is_some() { 0 } else { 100 }) };
        let mut got = false;
        // In turns, or a flood of output would leave the page behind.
        for _ in 0..64 {
            let Ok(n) = tty.read(&mut buf) else { break };
            if n == 0 {
                break;
            }
            got = true;
            for s in term.feed(&buf[..n]) {
                run.read(&s, found.aur.len());
            }
        }
        if !term.reply.is_empty() {
            let r = std::mem::take(&mut term.reply);
            let _ = tty.write_all(&r);
        }
        if got {
            (heard, changed, fresh_log) = (Instant::now(), true, true);
            // It went on by itself.
            if run.question.is_some() && asked(term.pending()).or_else(|| stuck(term.pending())).is_none() {
                run.question = None;
            }
        }
        if let Some(s) = over
            && !got
        {
            break s;
        }
        if run.question.is_none() && heard.elapsed() >= Duration::from_millis(200) {
            let late = heard.elapsed() >= Duration::from_secs(15);
            match asked(term.pending()).or_else(|| late.then(|| stuck(term.pending())).flatten()) {
                Some(Asked::Say(t)) => {
                    term.answered();
                    let _ = tty.write_all(format!("{t}\n").as_bytes());
                }
                Some(Asked::Ask(mut q)) => {
                    questions += 1;
                    q.id = questions;
                    let _ = std::fs::remove_file(at("update-answer"));
                    let text = format!("Нужен ответ: {}", q.text);
                    run.question = Some(q);
                    changed = true;
                    std::thread::spawn(move || tell(&text));
                }
                Some(Asked::Secret) => {
                    term.answered();
                    run.errors.push("a password was asked in the terminal".into());
                    let _ = tty.write_all(b"\x03");
                }
                None => {}
            }
        }
        if let Some(q) = &run.question
            && let Ok(a) = std::fs::read_to_string(at("update-answer"))
        {
            let _ = std::fs::remove_file(at("update-answer"));
            if let Some((id, text)) = a.split_once('\n')
                && id.parse() == Ok(q.id)
            {
                let text: String = text.chars().filter(|c| !c.is_control()).collect();
                let _ = tty.write_all(format!("{text}\n").as_bytes());
                term.answered();
                run.question = None;
                changed = true;
            }
        }
        // Again now and then, should the first not be heard.
        if run.may_stop() && asked_stop.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(4)) && at("update-stop").exists() {
            asked_stop = Some(Instant::now());
            run.stopped = true;
            let _ = tty.write_all(b"\x03");
            changed = true;
        }
        if changed && saved.elapsed() >= Duration::from_millis(250) {
            let all = term.text();
            run.tail = all[all.len().saturating_sub(TAIL)..].to_vec();
            save(&run);
            (saved, changed) = (Instant::now(), false);
        }
        if fresh_log && logged.elapsed() >= Duration::from_secs(2) {
            let _ = std::fs::write(log_file(), term.text().join("\n"));
            (logged, fresh_log) = (Instant::now(), false);
        }
    };
    for s in run.steps.iter_mut().filter(|s| s.is == Is::Run) {
        s.is = Is::Failed;
    }
    let all = term.text();
    std::fs::write(log_file(), all.join("\n"))?;
    run.tail = all[all.len().saturating_sub(TAIL)..].to_vec();
    (run.ended, run.question, run.now) = (true, None, Now::default());
    run.reboot = restart || wants_reboot(&run.done);
    save(&run);
    let _ = std::fs::remove_file(at("update-stop"));
    crate::updates::check_again();
    log::info!("update: {status}, {} packages", run.done.len());
    tell(match () {
        _ if run.stopped => "Обновление остановлено",
        _ if run.failed() || !status.success() => "Обновление не закончено: подробности в настройках",
        _ if run.reboot => "Готово. Чтобы всё заработало, перезагрузите компьютер",
        _ => "Готово: всё обновлено",
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str) -> Run {
        Run { steps: vec![Step { id: id.into(), is: Is::Run, weight: 1.0, part: 0.0 }], ..Default::default() }
    }

    #[test]
    fn pacman_as_it_goes() {
        let (mut t, mut r) = (Term::new(COLS, ROWS), run("system"));
        let mut last = 0.0;
        for c in include_bytes!("testdata/pacman.raw").chunks(700) {
            for s in t.feed(c) {
                r.read(&s, 0);
            }
            assert!(r.part() >= last);
            last = r.part();
        }
        assert_eq!(r.done, ["tree", "which", "lsof", "jq"]);
        assert_eq!((r.now.what.as_str(), r.now.i, r.now.n), ("install", 4, 4));
        assert!(!r.may_stop() && r.errors.is_empty() && last > 0.9, "{r:?}");
        r.read("(2/9) Reloading system manager configuration...", 0);
        assert_eq!((r.now.what.as_str(), r.now.name.as_str()), ("hooks", "Reloading system manager configuration"));
        r.read("warning: /etc/pacman.conf installed as /etc/pacman.conf.pacnew", 0);
        r.read("error: target not found: x", 0);
        assert_eq!((r.pacnew.len(), r.errors.len()), (1, 1));
        r.read("\u{1e}end 0", 0);
        assert_eq!((r.steps[0].is, r.part()), (Is::Done, 1.0));
    }

    #[test]
    fn the_others() {
        let mut r = run("aur");
        for s in ["==> Making package: foo 1-1 (now)", "==> Making package: foo 1-1 (now)", "==> Starting build()...", "(12/90) Compiling x", "==> Making package: bar 2-1 (now)"] {
            r.read(s, 2);
        }
        assert_eq!((r.now.what.as_str(), r.now.name.as_str(), r.now.i, r.now.n), ("build", "bar", 2, 2));
        assert!(r.may_stop());
        let mut r = run("flatpak");
        r.read("Updating 2/4… ██████      50%  2.3 MB/s  00:02", 0);
        assert_eq!((r.now.i, r.now.n, r.part()), (2, 4, 0.375));
    }

    #[test]
    fn questions() {
        assert_eq!(asked(":: Proceed with installation? [Y/n]"), Some(Asked::Say("y")));
        assert_eq!(asked(":: Replace a with extra/b? [Y/n]"), Some(Asked::Say("y")));
        let q = |s: &str| match asked(s) {
            Some(Asked::Ask(q)) => (q.text, q.yes_no, q.default),
            a => panic!("{a:?}"),
        };
        assert_eq!(q(":: a and b are in conflict. Remove b? [y/N]"), ("a and b are in conflict. Remove b?".into(), true, "n".into()));
        assert_eq!(q("Enter a number (default=1):"), ("Enter a number (default=1)".into(), false, "1".into()));
        // As paru puts them.
        assert_eq!(asked(":: Proceed with installation? [Y/n]:"), Some(Asked::Say("y")));
        assert_eq!(q(":: Remove make dependencies after install? [y/N]:"), ("Remove make dependencies after install?".into(), true, "n".into()));
        assert_eq!(asked("Which one:"), None);
        assert!(matches!(stuck("Which one:"), Some(Asked::Ask(_))) && stuck("compiling").is_none());
        let mut r = run("aur");
        r.read("error: timed out looking for devel update: https://x.y/z.git", 1);
        assert_eq!((r.errors.len(), r.silent.len()), (0, 1));
        assert_eq!(asked("[sudo] password for me:"), Some(Asked::Secret));
        assert_eq!(asked("resolving dependencies..."), None);
        assert_eq!(asked(""), None);
    }

    #[test]
    fn when_to_reboot() {
        let r = |n: &str| wants_reboot(&[n.to_owned()]);
        assert!(r("linux-cachyos") && r("linux") && r("glibc") && r("nvidia-utils"));
        assert!(!r("linux-api-headers") && !r("linux-cachyos-headers") && !r("jq"));
    }
}
