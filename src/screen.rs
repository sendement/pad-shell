//! How big things are on each monitor: its scale in Hyprland, apart for the
//! game and PC profiles, by itself from the screen's real size or as chosen.
//! Wayland programs follow it at once; X11 ones do not know monitors have
//! scales: they are told one for all (Xft.dpi), which they read at start.

use crate::config::Config;
use crate::hypr::{lua_str, request_blocking};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// Hyprland keeps scales in parts of this.
const PART: u64 = 120;

/// The least that must be left of a screen, logical px: by itself, and
/// when chosen by hand.
const ROOM: (f64, f64) = (1280.0, 720.0);
const LEAST: (f64, f64) = (960.0, 540.0);

/// Logical px an inch should hold on a screen with this diagonal (inches):
/// by how far away such screens are looked at. As lenta has it.
fn per_inch(diag: f64) -> f64 {
    const AT: [(f64, f64); 10] = [
        (7.0, 190.0),
        (10.0, 160.0),
        (14.0, 128.0),
        (16.0, 120.0),
        (24.0, 108.0),
        (36.0, 108.0),
        (43.0, 80.0),
        (50.0, 32.0),
        (65.0, 27.0),
        (100.0, 18.0),
    ];
    if diag <= AT[0].0 {
        return AT[0].1;
    }
    for w in AT.windows(2) {
        let ((d0, p0), (d1, p1)) = (w[0], w[1]);
        if diag <= d1 {
            return p0 + (p1 - p0) * (diag - d0) / (d1 - d0);
        }
    }
    AT[AT.len() - 1].1
}

/// A monitor as Hyprland tells of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Mon {
    pub name: String,
    /// The same on whatever port it is.
    pub id: String,
    pub px: (u64, u64),
    mm: (f64, f64),
    pub hz: f64,
    pub scale: f64,
    at_start: bool,
    transform: i64,
    pub focused: bool,
}

impl Mon {
    fn read(m: &Value) -> Option<Mon> {
        if m["mirrorOf"].as_str().is_some_and(|s| s != "none") {
            return None;
        }
        let name = m["name"].as_str()?.to_owned();
        let id = m["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(&name).to_owned();
        let px = (m["width"].as_u64()?, m["height"].as_u64()?);
        Some(Mon {
            name,
            id,
            px: (px.0 > 0 && px.1 > 0).then_some(px)?,
            mm: (m["physicalWidth"].as_f64().unwrap_or(0.0), m["physicalHeight"].as_f64().unwrap_or(0.0)),
            hz: m["refreshRate"].as_f64().unwrap_or(60.0),
            scale: m["scale"].as_f64().unwrap_or(1.0),
            at_start: m["x"].as_i64() == Some(0) && m["y"].as_i64() == Some(0),
            transform: m["transform"].as_i64().unwrap_or(0),
            focused: m["focused"].as_bool() == Some(true),
        })
    }

    /// Part of the device, not plugged in.
    pub fn built_in(&self) -> bool {
        ["eDP", "LVDS", "DSI"].iter().any(|p| self.name.starts_with(p))
    }

    /// Inches across, if it tells the truth.
    pub fn diag(&self) -> Option<f64> {
        let d = self.mm.0.hypot(self.mm.1) / 25.4;
        // TVs often put their shape there (160 × 90 mm).
        (d > if self.built_in() { 3.0 } else { 10.0 }).then_some(d)
    }

    /// The scales it can have: a whole number of logical px both ways.
    fn fit(&self, least: (f64, f64)) -> Vec<f64> {
        let (w, h) = (self.px.0 * PART, self.px.1 * PART);
        let long = (self.px.0.max(self.px.1) as f64, self.px.0.min(self.px.1) as f64);
        let most = (long.0 / least.0).min(long.1 / least.1).max(1.0);
        (PART..=PART * 4)
            .filter(|n| w % n == 0 && h % n == 0)
            .map(|n| n as f64 / PART as f64)
            .filter(|s| *s <= most + 0.001)
            .collect()
    }

    pub fn choices(&self) -> Vec<f64> {
        self.fit(LEAST)
    }

    /// What suits it.
    pub fn auto(&self) -> f64 {
        let want = match self.diag() {
            Some(d) => (self.px.0 as f64).hypot(self.px.1 as f64) / d / per_inch(d),
            None => (self.px.0.max(self.px.1) as f64 / 1920.0).floor(),
        };
        nearest(&self.fit(ROOM), want)
    }

    /// As set for this profile, or by itself.
    pub fn wanted(&self, cfg: &Config, pc: bool) -> f64 {
        match self.chosen(cfg, pc) {
            Some(s) => nearest(&self.choices(), s),
            None => self.auto(),
        }
    }

    pub fn chosen(&self, cfg: &Config, pc: bool) -> Option<f64> {
        let map = if pc { &cfg.scale_pc } else { &cfg.scale_game };
        map.get(&self.id).copied().filter(|s| s.is_finite() && *s > 0.0)
    }

    /// The rest stays as it is now.
    fn rule(&self, scale: f64) -> String {
        format!(
            "hl.monitor({{ output = {}, mode = \"{}x{}@{:.3}\", position = \"{}\", scale = {:.6}, transform = {} }})",
            lua_str(&self.name),
            self.px.0,
            self.px.1,
            self.hz,
            if self.at_start { "0x0" } else { "auto" },
            scale,
            self.transform,
        )
    }
}

fn nearest(of: &[f64], want: f64) -> f64 {
    of.iter().copied().min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs())).unwrap_or(1.0)
}

pub fn monitors() -> Vec<Mon> {
    let read = || -> Option<Vec<Mon>> {
        let v: Value = serde_json::from_str(&request_blocking("j/monitors").ok()?).ok()?;
        Some(v.as_array()?.iter().filter_map(Mon::read).collect())
    };
    read().unwrap_or_default()
}

fn eval(lua: &str) {
    match request_blocking(&format!("eval {lua}")) {
        Ok(a) if a.trim() == "ok" => {}
        Ok(a) => log::warn!("screen: {}", a.trim()),
        Err(e) => log::warn!("screen: {e:#}"),
    }
}

enum Why {
    /// Our settings or the profile.
    Ours,
    /// Hyprland read its config again or has another monitor: what we set
    /// may be gone.
    Anew,
    /// Another monitor is looked at.
    Focus,
}

/// Keep the monitors at their scales from now on.
pub fn spawn(resized: tokio::sync::mpsc::UnboundedSender<()>) {
    let (tx, rx) = channel();
    let files = tx.clone();
    let run = |name: &str, f: Box<dyn FnOnce() + Send>| {
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
            log::warn!("screen: {e}");
        }
    };
    run(
        "screen-files",
        Box::new(move || {
            let dirs = [crate::config::path().parent().map(std::path::Path::to_owned), Some(crate::profile::state_dir())];
            if let Err(e) = crate::bar::watch(dirs.into_iter().flatten(), || files.send(Why::Ours).is_ok()) {
                log::warn!("screen: watching the settings: {e}");
            }
        }),
    );
    run("screen-events", Box::new(move || events(&tx)));
    run("screen", Box::new(move || follow(&rx, &resized)));
}

fn events(tx: &Sender<Why>) {
    use std::io::BufRead;
    loop {
        if let Ok(path) = crate::hypr::event_socket()
            && let Ok(s) = std::os::unix::net::UnixStream::connect(path)
        {
            if tx.send(Why::Anew).is_err() {
                return;
            }
            for line in std::io::BufReader::new(s).lines() {
                let Ok(line) = line else { break };
                let why = match line.split(">>").next().unwrap_or_default() {
                    "configreloaded" | "monitoraddedv2" => Why::Anew,
                    "focusedmonv2" => Why::Focus,
                    _ => continue,
                };
                if tx.send(why).is_err() {
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn follow(rx: &Receiver<Why>, resized: &tokio::sync::mpsc::UnboundedSender<()>) {
    // What was asked for: not again if Hyprland would not have it so.
    let mut asked: HashMap<String, f64> = HashMap::new();
    let mut dpi = None;
    let mut sizes = Vec::new();
    while let Ok(why) = rx.recv() {
        let mut anew = matches!(why, Why::Anew);
        // Several at once count as one.
        while let Ok(w) = rx.recv_timeout(Duration::from_millis(60)) {
            anew |= matches!(w, Why::Anew);
        }
        if anew {
            asked.clear();
        }
        let (cfg, pc) = (Config::load(), crate::profile::current() == "pc");
        let mons = monitors();
        for m in &mons {
            let want = m.wanted(&cfg, pc);
            if (want - m.scale).abs() < 0.005 || asked.get(&m.name) == Some(&want) {
                continue;
            }
            log::info!("{}: scale {:.2} -> {want:.2}", m.name, m.scale);
            asked.insert(m.name.clone(), want);
            eval(&m.rule(want));
        }
        // As they are now, whoever changed them.
        let now: Vec<_> = monitors().into_iter().map(|m| (m.name, m.px, m.scale)).collect();
        if now != sizes {
            sizes = now;
            let _ = resized.send(());
            crate::bar::nudge();
        }
        let Some(at) = mons.iter().find(|m| m.focused).or(mons.first()) else { continue };
        let now = (96.0 * at.wanted(&cfg, pc)).round() as u32;
        if dpi != Some(now) {
            dpi = Some(now);
            // From Hyprland: it knows its own X server.
            eval(&format!("hl.exec_cmd(\"echo 'Xft.dpi: {now}' | xrdb -merge -nocpp\")"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, px: (u64, u64), mm: (f64, f64)) -> Mon {
        Mon {
            name: name.into(),
            id: "a".into(),
            px,
            mm,
            hz: 60.0,
            scale: 1.0,
            at_start: true,
            transform: 0,
            focused: true,
        }
    }

    #[test]
    fn suits_the_screen() {
        // The Ally, a desk monitor, 27" 4K, a 55" 4K TV and one that tells
        // only its shape.
        assert_eq!(mon("eDP-1", (1920, 1080), (150.0, 90.0)).auto(), 1.5);
        assert_eq!(mon("DP-1", (1920, 1080), (531.0, 299.0)).auto(), 1.0);
        assert_eq!(mon("DP-1", (3840, 2160), (597.0, 336.0)).auto(), 1.5);
        assert!(mon("HDMI-A-1", (3840, 2160), (1210.0, 680.0)).auto() >= 2.4);
        assert_eq!(mon("HDMI-A-1", (3840, 2160), (160.0, 90.0)).auto(), 2.0);
        assert_eq!(mon("HDMI-A-1", (1920, 1080), (160.0, 90.0)).auto(), 1.0);
    }

    #[test]
    fn only_whole_sizes() {
        for px in [(1920, 1080), (1920, 1200), (2560, 1440), (3840, 2160), (1080, 1920), (1366, 768)] {
            let m = mon("eDP-1", px, (0.0, 0.0));
            assert!(m.choices().contains(&1.0), "{px:?}");
            for s in m.choices() {
                let (w, h) = (px.0 as f64 / s, px.1 as f64 / s);
                assert!((w - w.round()).abs() < 1e-6 && (h - h.round()).abs() < 1e-6, "{px:?} {s}");
            }
        }
    }

    #[test]
    fn chosen_for_the_profile() {
        let m = mon("eDP-1", (1920, 1080), (150.0, 90.0));
        let mut c = Config::default();
        c.scale_pc.insert("a".into(), 1.26);
        assert_eq!((m.wanted(&c, true), m.wanted(&c, false)), (1.25, 1.5));
        assert!(m.rule(1.25).contains("mode = \"1920x1080@60.000\", position = \"0x0\", scale = 1.25"));
    }
}
