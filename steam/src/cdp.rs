//! The little of the DevTools protocol that is needed: the list of pages over
//! HTTP, a WebSocket to one of them.

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

const PORT: u16 = 8080;
const LONGEST: usize = 4 << 20;

fn dial() -> Result<TcpStream> {
    let s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, PORT)), Duration::from_secs(2))?;
    // A frame once begun comes whole.
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(s)
}

/// The page where Steam's interface does its thinking.
pub fn page() -> Result<String> {
    let mut s = dial()?;
    s.write_all(format!("GET /json HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nConnection: close\r\n\r\n").as_bytes())?;
    let mut r = BufReader::new(s.take(LONGEST as u64));
    let mut len = None;
    for l in head(&mut r)? {
        if let Some((k, v)) = l.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut b = vec![0; len.filter(|n| *n <= LONGEST).context("the list of pages has no length")?];
    r.read_exact(&mut b)?;
    pick(&serde_json::from_slice(&b)?).context("no SharedJSContext yet")
}

fn pick(all: &Value) -> Option<String> {
    let p = all.as_array()?.iter().find(|p| p["title"] == "SharedJSContext" && p["url"].as_str().is_some_and(|u| u.starts_with("https://steamloopback.host/")))?;
    let id = p["id"].as_str()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then(|| format!("/devtools/page/{id}"))
}

/// A head's lines, the first one too.
fn head(r: &mut impl BufRead) -> Result<Vec<String>> {
    let mut out = Vec::new();
    loop {
        let mut l = String::new();
        ensure!(r.read_line(&mut l)? > 0 && out.len() < 100, "cut short");
        match l.trim_end() {
            "" => return Ok(out),
            l => out.push(l.to_owned()),
        }
    }
}

pub struct Page {
    r: BufReader<TcpStream>,
    n: u64,
}

impl Page {
    pub fn open(path: &str) -> Result<Page> {
        let mut s = dial()?;
        // The key only tells a WebSocket from a cache; a fixed one will do.
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: cGFkLXNoZWxsLXN0ZWFtIQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes(),
        )?;
        let mut r = BufReader::new(s);
        let h = head(&mut r)?;
        ensure!(h.first().is_some_and(|l| l.contains(" 101 ")), "refused: {:?}", h.first());
        Ok(Page { r, n: 0 })
    }

    pub fn socket(&self) -> &TcpStream {
        self.r.get_ref()
    }

    /// Something is read already, though the socket itself may be quiet.
    pub fn waiting(&self) -> bool {
        !self.r.buffer().is_empty()
    }

    pub fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        self.n += 1;
        let text = json!({ "id": self.n, "method": method, "params": params }).to_string();
        self.r.get_mut().write_all(&frame(1, text.as_bytes()))?;
        Ok(self.n)
    }

    pub fn eval(&mut self, js: &str) -> Result<u64> {
        self.send("Runtime.evaluate", json!({ "expression": js, "returnByValue": true }))
    }

    /// The next message, none for what is only between the two ends.
    pub fn read(&mut self) -> Result<Option<Value>> {
        let mut whole = Vec::new();
        loop {
            let (last, op, data) = read_frame(&mut self.r, LONGEST - whole.len())?;
            match op {
                8 => bail!("the page is gone"),
                9 => self.r.get_mut().write_all(&frame(10, &data))?,
                10 => {}
                _ => {
                    whole.extend(data);
                    if last {
                        return Ok(Some(serde_json::from_slice(&whole)?));
                    }
                    continue;
                }
            }
            if whole.is_empty() {
                return Ok(None);
            }
        }
    }
}

/// From us they are masked; what with does not matter between two programs
/// of one machine.
fn frame(op: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80 | op];
    match data.len() {
        n @ 0..126 => out.push(0x80 | n as u8),
        n @ 126..65536 => {
            out.push(0x80 | 126);
            out.extend((n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend((n as u64).to_be_bytes());
        }
    }
    out.extend([0; 4]);
    out.extend(data);
    out
}

fn read_frame(r: &mut impl Read, most: usize) -> Result<(bool, u8, Vec<u8>)> {
    let mut h = [0; 2];
    r.read_exact(&mut h)?;
    ensure!(h[1] & 0x80 == 0, "masked from the server");
    let len = match h[1] {
        126 => {
            let mut b = [0; 2];
            r.read_exact(&mut b)?;
            u16::from_be_bytes(b) as usize
        }
        127 => {
            let mut b = [0; 8];
            r.read_exact(&mut b)?;
            usize::try_from(u64::from_be_bytes(b))?
        }
        n => n as usize,
    };
    ensure!(len <= most, "too long: {len}");
    let mut data = vec![0; len];
    r.read_exact(&mut data)?;
    Ok((h[0] & 0x80 != 0, h[0] & 15, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_of_all_lengths() {
        for n in [0, 1, 125, 126, 65535, 65536, 70000] {
            let data = vec![7u8; n];
            let mut f = frame(1, &data);
            // As the server sends it: no mask.
            let at = match n {
                0..126 => 2,
                126..65536 => 4,
                _ => 10,
            };
            f[1] &= 0x7f;
            f.drain(at..at + 4);
            assert_eq!(read_frame(&mut f.as_slice(), 1 << 20).unwrap(), (true, 1, data));
        }
        assert!(read_frame(&mut [0x81, 127, 0, 0, 0, 1, 0, 0, 0, 0].as_slice(), 1000).is_err());
    }

    #[test]
    fn only_steams_own_page() {
        let p = |title: &str, url: &str, id: &str| json!([{ "title": "Steam", "url": "about:blank", "id": "1" }, { "title": title, "url": url, "id": id }]);
        let ours = "https://steamloopback.host/index.html?x";
        assert_eq!(pick(&p("SharedJSContext", ours, "A1-b")), Some("/devtools/page/A1-b".into()));
        // A web page may call itself anything.
        assert_eq!(pick(&p("SharedJSContext", "https://evil.example/", "A1")), None);
        assert_eq!(pick(&p("SharedJSContext", ours, "x\r\nHost: y")), None);
        assert_eq!(pick(&json!({})), None);
    }
}
