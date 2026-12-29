//! Hyprland IPC over its request socket. Hyprland 0.57 takes Lua in
//! `dispatch` (e.g. `dispatch hl.dsp.window.close()`).

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

pub struct Hypr {
    sock: Option<PathBuf>,
}

fn find_socket() -> Result<PathBuf> {
    let run = std::env::var("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR not set")?;
    let base = PathBuf::from(run).join("hypr");
    if let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
        let p = base.join(sig).join(".socket.sock");
        if p.exists() {
            return Ok(p);
        }
    }
    // Started outside Hyprland (ssh, systemd): newest live instance.
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for e in std::fs::read_dir(&base).with_context(|| format!("{base:?}"))? {
        let p = e?.path().join(".socket.sock");
        if let Ok(m) = std::fs::metadata(&p).and_then(|m| m.modified())
            && best.as_ref().is_none_or(|(t, _)| m > *t)
        {
            best = Some((m, p));
        }
    }
    best.map(|(_, p)| p).context("no running Hyprland found")
}

/// Hyprland's event socket (".socket2.sock"), for listening.
pub fn event_socket() -> Result<PathBuf> {
    Ok(find_socket()?.with_file_name(".socket2.sock"))
}

/// One request, blocking (for threads without tokio).
pub fn request_blocking(req: &str) -> Result<String> {
    use std::io::{Read, Write};
    let mut s = std::os::unix::net::UnixStream::connect(find_socket()?)?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(1)))?;
    s.write_all(req.as_bytes())?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    Ok(out)
}

impl Hypr {
    pub fn new() -> Self {
        Hypr { sock: None }
    }

    async fn request_once(&mut self, req: &str) -> Result<String> {
        if self.sock.is_none() {
            self.sock = Some(find_socket()?);
        }
        let mut s = UnixStream::connect(self.sock.as_ref().unwrap()).await?;
        s.write_all(req.as_bytes()).await?;
        let mut out = String::new();
        s.read_to_string(&mut out).await?;
        Ok(out)
    }

    pub async fn request(&mut self, req: &str) -> Result<String> {
        match self.request_once(req).await {
            Ok(r) => Ok(r),
            Err(_) => {
                // Hyprland restarted: look the socket up again.
                self.sock = None;
                self.request_once(req).await
            }
        }
    }

    pub async fn dispatch(&mut self, lua: &str) -> Result<()> {
        let r = self.request(&format!("dispatch {lua}")).await?;
        if r.trim() != "ok" {
            bail!("dispatch {lua}: {}", r.trim());
        }
        Ok(())
    }

    pub async fn json(&mut self, what: &str) -> Result<Value> {
        let r = self.request(&format!("j/{what}")).await?;
        serde_json::from_str(&r).with_context(|| format!("{what}: {r}"))
    }

    pub async fn eval(&mut self, lua: &str) -> Result<()> {
        let r = self.request(&format!("eval {lua}")).await?;
        if r.trim() != "ok" {
            bail!("eval {lua}: {}", r.trim());
        }
        Ok(())
    }

    /// What a Lua expression gives, as text: `eval` has no other way to tell.
    pub async fn ask(&mut self, lua: &str) -> Result<String> {
        let r = self.request(&format!("eval error(\"=\" .. tostring({lua}), 0)")).await?;
        match r.split_once("error: =") {
            Some((_, v)) => Ok(v.trim_end().to_owned()),
            None => bail!("ask {lua}: {}", r.trim()),
        }
    }

    /// On-screen note through Hyprland's own notifications (no daemon needed).
    pub async fn note(&mut self, text: &str) {
        let lua = format!(
            "hl.notification.create({{ text = {}, timeout = 2500, font_size = 18 }})",
            lua_str(text)
        );
        if let Err(e) = self.eval(&lua).await {
            log::debug!("note: {e}");
        }
    }
}

/// A dispatcher for the focus to a window (`address:…`). What has the full
/// screen of a canvas makes way first: Hyprland gives the focus to nothing
/// under it (`padshell.focus`, hypr/shell/canvas.lua).
pub fn focus(window: &str) -> String {
    focus_by(&format!("{{ window = {} }}", lua_str(window)))
}

pub fn focus_by(what: &str) -> String {
    format!("(padshell and padshell.focus or hl.dsp.focus)({what})")
}

/// The canvases as they lie now (hypr/shell/canvas.lua writes them down).
pub async fn canvas(h: &mut Hypr) -> std::collections::HashMap<i64, crate::switcher::map::Plane> {
    let read = async {
        h.eval("padshell.canvas.save()").await?;
        let sig = find_socket()?.parent().and_then(|p| p.file_name()).context("no instance")?.to_string_lossy().into_owned();
        let run = std::env::var("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR not set")?;
        Ok::<_, anyhow::Error>(std::fs::read_to_string(PathBuf::from(run).join(format!("pad-shell-canvas-{sig}")))?)
    };
    match read.await {
        Ok(t) => crate::switcher::map::read(&t),
        Err(e) => {
            log::warn!("canvas: {e:#}");
            Default::default()
        }
    }
}

/// A workspace's number from Hyprland's JSON; a special one (the hidden
/// desk) has a name only: -1 here. None: no workspace.
pub fn ws_id(ws: &serde_json::Value) -> Option<i64> {
    if ws["type"] == "special" || ws["name"].as_str().is_some_and(|n| n.starts_with("special:")) {
        return Some(-1);
    }
    ws["id"].as_i64().filter(|i| *i != 0)
}

/// A Lua string literal.
pub fn lua_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[cfg(test)]
mod ws_tests {
    use serde_json::json;

    #[test]
    fn special_ones_have_no_number() {
        let id = |v| super::ws_id(&v);
        assert_eq!(id(json!({ "id": 3, "type": "normal", "name": "3" })), Some(3));
        assert_eq!(id(json!({ "type": "special", "name": "special:hidden" })), Some(-1));
        assert_eq!(id(json!({ "address": "", "type": "", "name": "" })), None);
    }
}
