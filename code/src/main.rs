//! A code pressed on the gamepad instead of the sudo password.
//!
//!   serve                     the root service (systemd starts it)
//!   pam                       sudo's PAM asks through this (pam_exec)
//!   enroll | remove | unlock  for the user who called pkexec
//!
//! The service reads the pad itself, with a grab: while a code is pressed
//! nobody else sees the buttons or can make some up, and only real pads
//! count, not ones programs make (uinput). The shell draws the window and
//! is told how many buttons there were, never which. (A Steam Controller
//! cannot be grabbed: the user's own programs may hear it, as they do a
//! keyboard's password.)
//!
//! Where there is a fingerprint reader with a finger of the user's in it,
//! that finger answers just as well while the window is up (`print.rs`).
//!
//! Anything amiss (no code set, no pad, no shell, too many wrong tries)
//! is a "no", and PAM goes on to the usual password.

mod entry;
mod pads;
mod print;
mod steam;
mod store;
mod talk;

use anyhow::{Context, Result, bail};
use entry::{In, MAX, MIN};
use pads::Pads;
use print::{Print, Said};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::{Record, Store};
use talk::Talk;
use zeroize::Zeroizing;

/// Nothing pressed for this long: never mind.
const IDLE: Duration = Duration::from_secs(45);
/// What the asking side waits for at most.
const WHOLE: Duration = Duration::from_secs(300);

fn socket() -> PathBuf {
    #[cfg(feature = "try")]
    if let Some(p) = std::env::var_os("PAD_CODE_SOCKET") {
        return p.into();
    }
    "/run/pad-shell-code.sock".into()
}

fn store() -> Store {
    #[cfg(feature = "try")]
    if let Some(p) = std::env::var_os("PAD_CODE_DIR") {
        return Store(p.into());
    }
    Store("/var/lib/pad-shell-code".into())
}

/// Who may ask for a check: root (PAM), in a trial ourselves.
fn admin() -> u32 {
    if cfg!(feature = "try") { unsafe { libc::geteuid() } } else { 0 }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Ask {
    /// The shell: "show it here". The connection stays.
    Screen,
    /// Has the caller a code, and may it be used?
    Status,
    /// `polkit`: polkit's helper asks, for the agent in the shell, which
    /// said so first (`Expect`).
    Check {
        uid: u32,
        who: Option<String>,
        command: Option<String>,
        #[serde(default)]
        polkit: bool,
    },
    /// The shell: a check through polkit, or the sudo of its update, comes
    /// next; who asks, for what, and in what words.
    Expect { who: Option<String>, command: Option<String>, message: Option<String> },
    /// The caller itself, with its screen: is it them? (The shell chooser:
    /// a shell that wants a password.) Tries count as sudo's do.
    Verify { message: Option<String> },
    Enroll { uid: u32 },
    Remove { uid: u32 },
    Unlock { uid: u32 },
}

fn main() {
    let what = std::env::args().nth(1).unwrap_or_default();
    let done = match what.as_str() {
        "serve" => serve(),
        "pam" => pam(),
        "enroll" | "remove" | "unlock" => manage(&what),
        _ => Err(anyhow::anyhow!("serve | pam | enroll | remove | unlock")),
    };
    if let Err(e) = done {
        eprintln!("pad-shell-code: {e:#}");
        std::process::exit(1);
    }
}

// ------------------------------------------------------------ asking

fn ask(a: &Ask) -> Result<Value> {
    let s = UnixStream::connect(socket()).context("the service")?;
    let mut t = Talk::new(s)?;
    t.say(&serde_json::to_value(a)?)?;
    t.hear(WHOLE)?.context("no answer")
}

fn ask_ok(a: &Ask) -> Result<()> {
    let v = ask(a)?;
    if v["ok"] == true { Ok(()) } else { bail!("{}", v["error"].as_str().unwrap_or("no")) }
}

/// Run by pam_exec, as root, under the sudo that asks.
fn pam() -> Result<()> {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    if var("PAM_TYPE") != "auth" || !var("PAM_RHOST").is_empty() {
        bail!("only for sudo and polkit");
    }
    let uid = talk::uid_of(&var("PAM_USER")).context("no such user")?;
    // polkit's helper is a service of its own, at no screen: the shell's
    // agent said it was coming, and the service holds it to that.
    if var("PAM_SERVICE") == "polkit-1" {
        return ask_ok(&Ask::Check { uid, who: None, command: None, polkit: true });
    }
    if var("PAM_SERVICE") != "sudo" {
        bail!("only for sudo and polkit");
    }
    let asker = std::os::unix::process::parent_id();
    if !talk::local(asker, uid) {
        bail!("not at this machine's screen");
    }
    let command = talk::cmdline(asker);
    let who = talk::parent(asker).and_then(talk::comm);
    // Of the shell's update: it said this was coming, and in what words.
    ask_ok(&Ask::Check { uid, who, command, polkit: talk::updating(asker, uid) })
}

fn manage(what: &str) -> Result<()> {
    let uid = std::env::var("PKEXEC_UID").ok().and_then(|u| u.parse().ok()).context("run it with pkexec")?;
    ask_ok(&match what {
        "enroll" => Ask::Enroll { uid },
        "remove" => Ask::Remove { uid },
        _ => Ask::Unlock { uid },
    })
}

// ------------------------------------------------------------ the service

struct Service {
    store: Store,
    /// The shells that can show the window, by user.
    screens: Mutex<HashMap<u32, UnixStream>>,
    /// One at a time: there is one pad.
    busy: Mutex<()>,
    /// polkit checks the shells said are coming, by user: when, and what.
    expected: Mutex<HashMap<u32, (Instant, Value)>>,
}

/// How long an `Expect` holds.
const EXPECT: Duration = Duration::from_secs(30);

fn serve() -> Result<()> {
    let var = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    if var("LISTEN_PID") != Some(std::process::id()) || var("LISTEN_FDS") != Some(1) {
        bail!("started by pad-shell-code.socket, not by hand");
    }
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    let s = Arc::new(Service { store: store(), screens: Mutex::default(), busy: Mutex::default(), expected: Mutex::default() });
    loop {
        let (c, _) = listener.accept()?;
        let s = s.clone();
        // Out of threads: the caller gets a closed connection, a "no".
        let _ = std::thread::Builder::new().spawn(move || {
            if let Err(e) = s.answer(c) {
                eprintln!("{e:#}");
            }
        });
    }
}

impl Service {
    fn answer(&self, c: UnixStream) -> Result<()> {
        c.set_nonblocking(false)?;
        let peer = talk::peer(&c)?;
        let keep = c.try_clone()?;
        let mut t = Talk::new(c)?;
        let Some(v) = t.hear(Duration::from_secs(2))? else { return Ok(()) };
        let a: Ask = serde_json::from_value(v).context("not a question")?;
        let root = peer == admin();
        let done = match a {
            Ask::Screen => {
                self.screens.lock().expect("not poisoned").insert(peer, keep);
                return Ok(());
            }
            Ask::Status => {
                let r = self.store.load(peer);
                let left = r.as_ref().map_or(0, Record::left);
                return t.say(&json!({ "set": r.is_some(), "left": left }));
            }
            Ask::Expect { who, command, message } => {
                let v = match self.screens.lock().expect("not poisoned").contains_key(&peer) {
                    true => {
                        let what = json!({ "who": who, "command": command, "message": message });
                        self.expected.lock().expect("not poisoned").insert(peer, (Instant::now(), what));
                        json!({ "ok": true })
                    }
                    false => json!({ "error": "no shell of yours to show it" }),
                };
                return t.say(&v);
            }
            Ask::Verify { message } => {
                let shown = self.screens.lock().expect("not poisoned").contains_key(&peer);
                match shown {
                    true => self.check(peer, json!({ "message": message }), &t),
                    false => Err(anyhow::anyhow!("no screen of yours to show it")),
                }
            }
            _ if !root => Err(anyhow::anyhow!("only for root")),
            Ask::Check { uid, who, command, polkit: true } => {
                let said = self.expected.lock().expect("not poisoned").remove(&uid).filter(|e| e.0.elapsed() < EXPECT);
                match said {
                    Some((_, v)) => self.check(uid, v, &t),
                    // The update's sudo once more: in its own words.
                    None if command.is_some() => self.check(uid, json!({ "who": who, "command": command }), &t),
                    None => Err(anyhow::anyhow!("asked, but not for the shell")),
                }
            }
            Ask::Check { uid, who, command, .. } => self.check(uid, json!({ "who": who, "command": command }), &t),
            Ask::Enroll { uid } => self.enroll(uid, &t),
            Ask::Remove { uid } => self.store.remove(uid),
            Ask::Unlock { uid } => self.store.unlock(uid, None),
        };
        let v = match &done {
            Ok(()) => json!({ "ok": true }),
            Err(e) => json!({ "error": format!("{e:#}") }),
        };
        // Never a button, only how it went.
        println!("{}", v);
        t.say(&v)
    }

    /// `what`: who asks and for what, for the window.
    fn check(&self, uid: u32, mut what: Value, caller: &Talk) -> Result<()> {
        let left = self.store.load(uid).context("no code set")?.left();
        if left == 0 {
            bail!("too many wrong codes: the password only");
        }
        let _one = self.busy.try_lock().ok().context("busy")?;
        what["new"] = json!(false);
        what["left"] = json!(left);
        let mut e = self.start(uid, what, caller)?;
        // Only now: the window says what is being agreed to.
        e.print = talk::name_of(uid).map(Print::start);
        let len = self.store.load(uid).and_then(|r| r.len());
        loop {
            let code = match e.code(len)? {
                Got::Code(c) => c,
                Got::Finger => {
                    println!("by the finger");
                    return self.store.unlock(uid, None);
                }
            };
            e.screen.say(&json!({ "check": true }))?;
            // Counted first: pulling the plug is no way around it.
            let left = self.store.wrong(uid)?;
            if self.store.load(uid).context("no code set")?.matches(&code) {
                self.store.unlock(uid, Some(code.len()))?;
                return Ok(());
            }
            e.screen.say(&json!({ "wrong": "code", "left": left }))?;
            if left == 0 {
                // A moment to read it.
                std::thread::sleep(Duration::from_millis(1500));
                bail!("wrong code, the last try");
            }
        }
    }

    fn enroll(&self, uid: u32, caller: &Talk) -> Result<()> {
        let _one = self.busy.try_lock().ok().context("busy")?;
        let mut e = self.start(uid, json!({ "new": true }), caller)?;
        loop {
            let code = e.new_code()?;
            if let Err(why) = entry::good(&code) {
                e.screen.say(&json!({ "wrong": why }))?;
                continue;
            }
            e.screen.say(&json!({ "again": true }))?;
            if *e.new_code()? != *code {
                e.screen.say(&json!({ "wrong": "differ" }))?;
                continue;
            }
            e.screen.say(&json!({ "check": true }))?;
            return self.store.save(uid, &Record::new(&code)?);
        }
    }

    /// The window up and the pad ours.
    fn start<'a>(&self, uid: u32, show: Value, caller: &'a Talk) -> Result<Entering<'a>> {
        let s = self.screens.lock().expect("not poisoned").get(&uid).and_then(|s| s.try_clone().ok());
        let mut screen = Talk::new(s.context("no shell to show it")?)?;
        // Answers to an earlier question.
        while screen.heard(0)?.is_some() {}
        screen.say(&json!({ "show": show })).context("no shell to show it")?;
        // From here on it goes away with us.
        let mut e = Entering { screen, pads: None, print: None, caller };
        let v = e.screen.hear(Duration::from_secs(5))?.context("the shell is silent")?;
        if v["ready"] != true {
            bail!("refused");
        }
        e.pads = Some(Pads::grab(Duration::from_secs(1))?);
        e.screen.say(&json!({ "take": true }))?;
        Ok(e)
    }
}

struct Entering<'a> {
    screen: Talk,
    pads: Option<Pads>,
    print: Option<Print>,
    caller: &'a Talk,
}

impl Drop for Entering<'_> {
    fn drop(&mut self) {
        // The pad first: the shell takes it back at once.
        self.pads = None;
        self.print = None;
        let _ = self.screen.say(&json!({ "gone": true }));
    }
}

enum Got {
    Code(Zeroizing<Vec<u8>>),
    Finger,
}

impl Entering<'_> {
    fn new_code(&mut self) -> Result<Zeroizing<Vec<u8>>> {
        match self.code(None)? {
            Got::Code(c) => Ok(c),
            Got::Finger => bail!("a finger is no code"),
        }
    }

    /// What is pressed, up to Menu, or up to `len` of them; or the finger.
    fn code(&mut self, len: Option<usize>) -> Result<Got> {
        // All the room it may need: growing would leave copies behind.
        let mut code = Zeroizing::new(Vec::with_capacity(MAX));
        let pads = self.pads.as_mut().context("no pad")?;
        let mut last = Instant::now();
        loop {
            let left = IDLE.checked_sub(last.elapsed()).context("nothing pressed")?;
            if let Some(p) = &mut self.print {
                p.tick();
            }
            let mut fds = vec![self.screen.fd(), self.caller.fd(), self.print.as_ref().map_or(-1, Print::fd)];
            fds.extend(pads.fds());
            let ready = talk::poll(&fds, left.min(pads::LOOK))?;
            if ready[1] {
                // It has nothing more to say: it is gone.
                bail!("the caller left");
            }
            if ready[0] {
                while let Some(v) = self.screen.heard(0)? {
                    if v["no"] == true {
                        bail!("refused");
                    }
                }
            }
            if ready[2]
                && let Some(said) = self.print.as_mut().and_then(Print::hear)
            {
                match said {
                    Said::Right => {
                        self.screen.say(&json!({ "check": true }))?;
                        return Ok(Got::Finger);
                    }
                    Said::Ready => self.screen.say(&json!({ "finger": "ready" }))?,
                    Said::Wrong(n) => {
                        last = Instant::now();
                        self.screen.say(&json!({ "finger": "wrong", "left": n }))?;
                    }
                    Said::Off => self.screen.say(&json!({ "finger": "off" }))?,
                }
            }
            let new = if ready[3..].contains(&true) { pads.pressed()? } else { Vec::new() };
            pads.look();
            for i in new {
                last = Instant::now();
                match i {
                    In::Sym(s) if code.len() < MAX => code.push(s),
                    In::Sym(_) => {}
                    In::Erase => {
                        code.pop();
                    }
                    In::Password => bail!("the password instead"),
                    In::Done if code.len() < MIN => {
                        self.screen.say(&json!({ "wrong": "short" }))?;
                        code = Zeroizing::new(Vec::with_capacity(MAX));
                        continue;
                    }
                    In::Done => return Ok(Got::Code(code)),
                }
                self.screen.say(&json!({ "n": code.len() }))?;
                if len.is_some_and(|n| n >= MIN && code.len() == n) {
                    return Ok(Got::Code(code));
                }
            }
        }
    }
}

impl AsRawFd for Talk {
    fn as_raw_fd(&self) -> i32 {
        self.fd()
    }
}
