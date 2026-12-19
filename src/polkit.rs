//! The session's polkit agent: when a program asks for administrator
//! rights, polkit asks us to have the user prove who they are. `auth.rs`
//! shows the window; the password goes to polkit's own helper (PAM, as
//! root), which tells polkit itself: nothing here can say "yes" for it.
//!
//! The helper is only called once there is a password to give, so that
//! refusing never counts as a wrong try (pam_faillock locks the account
//! after a few).

use crate::auth::{Answer, Ask, Cmd, Kind};
use crate::hypr::Hypr;
use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{Notify, mpsc};
use zbus::{OwnedVariant, Variant};
use zbus::{Connection, Proxy};
use zeroize::Zeroizing;

const HELPER: &str = "/run/polkit/agent-helper.socket";
const PATH: &str = "/org/padshell/PolkitAgent";
const POLKIT: &str = "org.freedesktop.PolicyKit1";
/// pam_faillock's own limit is three by default.
const TRIES: u32 = 3;

struct Agent {
    window: Sender<Cmd>,
    /// One window at a time; the others wait their turn.
    turn: tokio::sync::Mutex<()>,
    /// By cookie: polkit changed its mind.
    waiting: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
    Cancelled(String),
    NotAuthorized(String),
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &Connection,
        action_id: String,
        message: String,
        _icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedVariant>)>,
    ) -> Result<(), Error> {
        self.only_polkit(&header, conn).await?;
        log::info!("polkit asks: {action_id}");
        log::debug!("polkit tells: {:?}", details.keys());
        let stop = Arc::new(Notify::new());
        self.waiting.lock().expect("not poisoned").insert(cookie.clone(), stop.clone());
        let done = tokio::select! {
            d = async {
                let _turn = self.turn.lock().await;
                let d = self.ask(message, &details, &cookie, &identities).await;
                let _ = self.window.send(Cmd::Done);
                d
            } => d,
            _ = stop.notified() => {
                // Only ours to close if it is ours that is shown.
                let _ = self.window.send(Cmd::Drop(cookie.clone()));
                Ok(false)
            }
        };
        self.waiting.lock().expect("not poisoned").remove(&cookie);
        match done {
            Ok(true) => {
                log::info!("polkit: {action_id} allowed");
                Ok(())
            }
            Ok(false) => {
                log::info!("polkit: {action_id} refused");
                Err(Error::Cancelled("refused".into()))
            }
            Err(e) => {
                log::warn!("polkit: {action_id}: {e:#}");
                Err(Error::Failed(format!("{e:#}")))
            }
        }
    }

    async fn cancel_authentication(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &Connection,
        cookie: String,
    ) -> Result<(), Error> {
        self.only_polkit(&header, conn).await?;
        if let Some(n) = self.waiting.lock().expect("not poisoned").get(&cookie) {
            n.notify_one();
        }
        Ok(())
    }
}

impl Agent {
    /// Nobody else has a reason to show this window.
    async fn only_polkit(&self, h: &zbus::message::Header<'_>, conn: &Connection) -> Result<(), Error> {
        let dbus = zbus::fdo::DBusProxy::new(conn).await?;
        let owner = dbus.get_name_owner(POLKIT.try_into().expect("a name")).await.map_err(zbus::Error::from)?;
        if h.sender().is_some_and(|s| *s == *owner) {
            Ok(())
        } else {
            Err(Error::NotAuthorized("only for polkit".into()))
        }
    }

    /// True: allowed; false: the user said no.
    async fn ask(
        &self,
        message: String,
        details: &HashMap<String, String>,
        cookie: &str,
        identities: &[(String, HashMap<String, OwnedVariant>)],
    ) -> Result<bool> {
        let user = whose(identities, unsafe { libc::getuid() }).context("no user to ask for a password")?;
        let (who, command) = asker(details);
        let s = crate::actions::finger_setup(&mut Hypr::new()).await?;
        let (tx, mut answers) = mpsc::unbounded_channel();
        let message = plain(&message, 300);
        // With a gamepad code: it first, in polkit's own conversation (PAM
        // asks it before the password); the password window only if the
        // code was put aside.
        let (w, c) = (who.clone(), command.clone());
        let msg = message.clone();
        let code = tokio::task::spawn_blocking(move || crate::code::expect(w.as_deref(), c.as_deref(), &msg)).await.unwrap_or(false);
        let window = Cmd::Ask(Ask {
            id: cookie.to_owned(),
            kind: Kind::Password,
            output: s.output,
            ui: s.menu,
            message,
            who,
            command,
            user: user.clone(),
            answer: tx,
        });
        let mut window = Some(window);
        if !code {
            self.window.send(window.take().expect("there")).ok().context("no window")?;
        }
        for left in (0..TRIES).rev() {
            let p = match window.is_some() {
                // The code goes first, no password yet.
                true => None,
                false => match answers.recv().await {
                    Some(Answer::Password(p)) => Some(p),
                    _ => return Ok(false),
                },
            };
            match check(&user, cookie, p, &self.window, &mut answers, &mut window).await? {
                Checked::Right => return Ok(true),
                Checked::Stopped => return Ok(false),
                Checked::Wrong(_) if left == 0 => bail!("wrong password {TRIES} times"),
                Checked::Wrong(said) => {
                    let mut text = said.unwrap_or_else(|| "Неверный пароль".into());
                    text.push_str(&format!(". Осталось попыток: {left}"));
                    let _ = self.window.send(Cmd::Wrong(text));
                }
            }
        }
        Ok(false)
    }
}

enum Checked {
    Right,
    /// With what PAM said of it.
    Wrong(Option<String>),
    Stopped,
}

/// One try with polkit's helper. Should PAM want more than the password
/// (a code), the window asks for that too. No password: the gamepad code
/// goes first, and `later` is the password window, shown when PAM gets to
/// the password.
async fn check(
    user: &str,
    cookie: &str,
    password: Option<Zeroizing<String>>,
    window: &Sender<Cmd>,
    answers: &mut mpsc::UnboundedReceiver<Answer>,
    later: &mut Option<Cmd>,
) -> Result<Checked> {
    let s = UnixStream::connect(HELPER).await.context(HELPER)?;
    let (r, mut w) = s.into_split();
    w.write_all(format!("{user}\n{cookie}\n").as_bytes()).await?;
    let mut password = password;
    let mut said = None;
    let mut lines = BufReader::new(r).lines();
    while let Some(l) = lines.next_line().await? {
        match Said::parse(&l) {
            Said::Prompt { text, shown } => {
                let p = match password.take() {
                    Some(p) => p,
                    None => {
                        let _ = window.send(match later.take() {
                            Some(w) => w,
                            None => Cmd::More { label: plain(&text, 60), shown },
                        });
                        match answers.recv().await {
                            Some(Answer::Password(p)) => p,
                            _ => return Ok(Checked::Stopped),
                        }
                    }
                };
                let mut line = Zeroizing::new(Vec::with_capacity(p.len() + 1));
                line.extend_from_slice(p.as_bytes());
                line.push(b'\n');
                w.write_all(&line).await?;
            }
            Said::Note(t) if !t.trim().is_empty() => said = Some(plain(t.trim_end_matches('.'), 120)),
            Said::Right => return Ok(Checked::Right),
            Said::Wrong => return Ok(Checked::Wrong(said)),
            _ => {}
        }
    }
    bail!("polkit's helper left without an answer")
}

#[derive(Debug, PartialEq)]
enum Said {
    Prompt { text: String, shown: bool },
    Note(String),
    Right,
    Wrong,
    Other,
}

impl Said {
    fn parse(line: &str) -> Said {
        let l = unescape(line);
        let (word, rest) = l.split_once(' ').unwrap_or((l.trim_end(), ""));
        match word {
            "PAM_PROMPT_ECHO_OFF" => Said::Prompt { text: rest.into(), shown: false },
            "PAM_PROMPT_ECHO_ON" => Said::Prompt { text: rest.into(), shown: true },
            "PAM_ERROR_MSG" | "PAM_TEXT_INFO" => Said::Note(rest.into()),
            "SUCCESS" => Said::Right,
            "FAILURE" => Said::Wrong,
            _ => Said::Other,
        }
    }
}

/// What g_strescape did, undone: octal bytes and the usual letters.
fn unescape(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut b = s.bytes().peekable();
    while let Some(c) = b.next() {
        if c != b'\\' {
            out.push(c);
            continue;
        }
        match b.next() {
            Some(d @ b'0'..=b'7') => {
                let mut n = (d - b'0') as u32;
                for _ in 0..2 {
                    match b.peek() {
                        Some(d @ b'0'..=b'7') => n = n * 8 + (d - b'0') as u32,
                        _ => break,
                    }
                    b.next();
                }
                out.push(n as u8);
            }
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'r') => out.push(b'\r'),
            Some(b'b' | b'f' | b'v') => out.push(b' '),
            Some(c) => out.push(c),
            None => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Text others wrote, safe to show: one line, nothing that hides or turns
/// the words around, not too long.
pub fn plain(s: &str, most: usize) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let mut t: String = s.chars().map(|c| if c == '\n' || c == '\t' { ' ' } else if odd(c) { '\u{fffd}' } else { c }).collect();
    if t.chars().count() > most {
        t = t.chars().take(most).collect();
        t.push('…');
    }
    t
}

/// Whose password: ours if it will do, else the first that will (root).
fn whose(identities: &[(String, HashMap<String, OwnedVariant>)], me: u32) -> Option<String> {
    let uids: Vec<u32> = identities
        .iter()
        .filter(|i| i.0 == "unix-user")
        .filter_map(|i| u32::try_from(i.1.get("uid")?).ok())
        .collect();
    let uid = if uids.contains(&me) { me } else { *uids.first()? };
    let all = std::fs::read_to_string("/etc/passwd").ok()?;
    all.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.get(2)?.parse() == Ok(uid)).then(|| f[0].to_owned())
    })
}

/// Which program asks, and the command it would run (pkexec tells).
fn asker(details: &HashMap<String, String>) -> (Option<String>, Option<String>) {
    let mut pid = details.get("polkit.caller-pid").or(details.get("polkit.subject-pid")).and_then(|p| p.parse::<u32>().ok());
    let mut name = pid.and_then(comm);
    let mut command = details.get("command_line").or(details.get("program")).cloned();
    // Not pkexec itself: who called it.
    for _ in 0..4 {
        if !matches!(name.as_deref(), Some("pkexec")) {
            break;
        }
        // Its own words on what it is to run: polkit may not pass them.
        command = command.or_else(|| pid.and_then(wanted));
        pid = pid.and_then(parent);
        name = pid.and_then(comm);
    }
    // Started for the user by systemd: that says nothing.
    let name = name.filter(|n| n != "systemd");
    (name.map(|n| plain(&n, 40)), command.map(|c| plain(&c, 400)))
}

/// What a pkexec was told to run.
fn wanted(pid: u32) -> Option<String> {
    let all = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    joined(&all)
}

/// A command line without its first word; words with spaces quoted.
fn joined(cmdline: &[u8]) -> Option<String> {
    let words = String::from_utf8_lossy(cmdline.strip_suffix(b"\0").unwrap_or(cmdline)).into_owned();
    let quote = |w: &str| if w.is_empty() || w.contains(char::is_whitespace) { format!("'{w}'") } else { w.to_owned() };
    let rest: Vec<String> = words.split('\0').skip(1).map(quote).collect();
    (!rest.is_empty()).then(|| rest.join(" "))
}

fn comm(pid: u32) -> Option<String> {
    // The file is the truer name; another user's is not for us to see.
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let exe = exe.and_then(|p| Some(p.file_name()?.to_string_lossy().trim_end_matches(" (deleted)").to_owned()));
    exe.or_else(|| Some(std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim().to_owned()))
}

fn parent(pid: u32) -> Option<u32> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    s.lines().find_map(|l| l.strip_prefix("PPid:"))?.trim().parse().ok().filter(|p| *p > 1)
}

pub fn spawn(window: Sender<Cmd>) {
    tokio::spawn(async move {
        if let Err(e) = serve(window).await {
            log::warn!("polkit agent: {e:#}");
        }
    });
}

async fn serve(window: Sender<Cmd>) -> Result<()> {
    if !std::path::Path::new(HELPER).exists() {
        bail!("no {HELPER}: this polkit has no helper we can talk to");
    }
    let conn = Connection::system().await?;
    let agent = Agent { window, turn: tokio::sync::Mutex::new(()), waiting: Arc::default() };
    conn.object_server().at(PATH, agent).await?;
    let polkit = Proxy::new(&conn, POLKIT, "/org/freedesktop/PolicyKit1/Authority", "org.freedesktop.PolicyKit1.Authority").await?;
    // Again when polkit itself starts anew: it forgets us.
    let mut owners = polkit.receive_owner_changed().await?;
    register(&conn, &polkit).await?;
    let mut known = owner(&conn).await;
    while let Some(o) = owners.next().await {
        let Some(o) = o.map(|o| o.to_string()) else { continue };
        if known.as_ref() == Some(&o) {
            continue;
        }
        known = Some(o);
        if let Err(e) = register(&conn, &polkit).await {
            log::warn!("polkit agent: {e:#}");
        }
    }
    Ok(())
}

async fn owner(conn: &Connection) -> Option<String> {
    let dbus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    Some(dbus.get_name_owner(POLKIT.try_into().ok()?).await.ok()?.to_string())
}

async fn register(conn: &Connection, polkit: &Proxy<'_>) -> Result<()> {
    // We run as a user service, outside the session: the graphical one.
    let me = Proxy::new(conn, "org.freedesktop.login1", "/org/freedesktop/login1/user/self", "org.freedesktop.login1.User").await?;
    let (session, _): (String, zbus::OwnedObjectPath) = me.get_property("Display").await.context("no graphical session")?;
    let subject = ("unix-session", HashMap::from([("session-id", Variant::from(session.as_str()))]));
    let locale = std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into());
    polkit
        .call_method("RegisterAuthenticationAgent", &(subject, locale, PATH))
        .await
        .with_context(|| format!("session {session}"))?;
    log::info!("polkit agent for session {session}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_is_understood() {
        assert_eq!(Said::parse("PAM_PROMPT_ECHO_OFF Password: "), Said::Prompt { text: "Password: ".into(), shown: false });
        assert_eq!(Said::parse("PAM_PROMPT_ECHO_ON Code"), Said::Prompt { text: "Code".into(), shown: true });
        assert_eq!(Said::parse(r"PAM_ERROR_MSG \320\235\320\265\321\202"), Said::Note("Нет".into()));
        assert_eq!(Said::parse(r#"PAM_TEXT_INFO a\"b\\c\n"#), Said::Note("a\"b\\c\n".into()));
        assert_eq!(Said::parse("SUCCESS"), Said::Right);
        assert_eq!(Said::parse("FAILURE"), Said::Wrong);
        assert_eq!(Said::parse("SUCCESSFUL-ish"), Said::Other);
        assert_eq!(Said::parse(""), Said::Other);
    }

    #[test]
    fn ours_first_then_whoever_may() {
        let id = |uid: u32| ("unix-user".to_owned(), HashMap::from([("uid".to_owned(), OwnedVariant::from(uid))]));
        let group = ("unix-group".to_owned(), HashMap::from([("gid".to_owned(), OwnedVariant::from(0u32))]));
        assert_eq!(whose(&[group.clone(), id(0)], 1000).as_deref(), Some("root"));
        assert_eq!(whose(&[id(4_000_000), id(0)], 0).as_deref(), Some("root"));
        assert_eq!(whose(&[group], 1000), None);
    }

    #[test]
    fn others_text_is_made_safe() {
        assert_eq!(plain("a\nb\u{202e}c\x1b[1m", 99), "a b\u{fffd}c\u{fffd}[1m");
        assert_eq!(plain("абвг", 2), "аб…");
    }

    #[test]
    fn who_asks() {
        let d = HashMap::from([
            ("polkit.caller-pid".to_owned(), std::process::id().to_string()),
            ("command_line".to_owned(), "/usr/bin/true x".to_owned()),
        ]);
        let (who, command) = asker(&d);
        assert!(who.unwrap().starts_with("pad_shell"));
        assert_eq!(command.as_deref(), Some("/usr/bin/true x"));
        assert_eq!(asker(&HashMap::new()), (None, None));
        assert_eq!(joined(b"pkexec\0sh\0-c\0rm a\0").as_deref(), Some("sh -c 'rm a'"));
        assert_eq!(joined(b"pkexec\0"), None);
    }
}
