//! Night light: the screens warmer, by hand or from one hour to another,
//! through Hyprland's gamma tables (wlr-gamma-control). A table is held
//! while it is on; let go, Hyprland puts the screen's own colours back.

use crate::config::Config;
use std::io::{Seek, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::gamma_control::v1::client::{zwlr_gamma_control_manager_v1 as mgr, zwlr_gamma_control_v1 as ctl};

/// The warmth wanted now, K; None: the screens as they are.
pub fn wanted(cfg: &Config, minute: i64) -> Option<u32> {
    let on = cfg.night || (cfg.night_auto && crate::dnd::night(cfg.night_from, cfg.night_to, minute));
    on.then(|| cfg.night_temp.clamp(2000, 6500) as u32)
}

/// A colour temperature as red, green and blue against daylight (6500 K:
/// all 1), Tanner Helland's fit of the black body.
pub fn tint(k: u32) -> [f64; 3] {
    let of = |k: f64| {
        let t = k / 100.0;
        let r = if t <= 66.0 { 255.0 } else { 329.698727446 * (t - 60.0).powf(-0.1332047592) };
        let g = if t <= 66.0 { 99.4708025861 * t.ln() - 161.1195681661 } else { 288.1221695283 * (t - 60.0).powf(-0.0755148492) };
        let b = if t >= 66.0 {
            255.0
        } else if t <= 19.0 {
            0.0
        } else {
            138.5177312231 * (t - 10.0).ln() - 305.0447927307
        };
        [r, g, b].map(|v: f64| v.clamp(0.0, 255.0))
    };
    let (c, day) = (of(k as f64), of(6500.0));
    [0, 1, 2].map(|i| (c[i] / day[i]).clamp(0.0, 1.0))
}

/// The table: red ramp, green, blue, `size` u16 each.
pub fn table(size: usize, k: u32) -> Vec<u8> {
    let m = tint(k);
    let mut out = Vec::with_capacity(size * 6);
    for c in m {
        for i in 0..size {
            let v = (i as f64 / (size.max(2) - 1) as f64 * c * 65535.0).round() as u16;
            out.extend_from_slice(&v.to_ne_bytes());
        }
    }
    out
}

struct Out {
    name: u32,
    out: wl_output::WlOutput,
    ctl: Option<ctl::ZwlrGammaControlV1>,
    size: Option<u32>,
    /// The warmth it has now, and when it was put.
    put: Option<(u32, Instant)>,
    failed: bool,
}

struct State {
    outs: Vec<Out>,
}

pub fn spawn() {
    std::thread::Builder::new()
        .name("night".into())
        .spawn(|| {
            if let Err(e) = run() {
                log::warn!("night light: {e:#}");
            }
        })
        .ok();
}

fn minute_now() -> i64 {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_hour as i64 * 60 + tm.tm_min as i64
    }
}

fn run() -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let gamma: mgr::ZwlrGammaControlManagerV1 = globals.bind(&qh, 1..=1, ())?;
    let mut st = State { outs: Vec::new() };
    for g in globals.contents().clone_list() {
        if g.interface == "wl_output" {
            let out = globals.registry().bind::<wl_output::WlOutput, _, _>(g.name, g.version.min(4), &qh, ());
            st.outs.push(Out { name: g.name, out, ctl: None, size: None, put: None, failed: false });
        }
    }
    loop {
        let want = wanted(&Config::load(), minute_now());
        for o in &mut st.outs {
            match want {
                Some(k) if !o.failed => {
                    if o.ctl.is_none() {
                        o.ctl = Some(gamma.get_gamma_control(&o.out, &qh, o.name));
                    }
                    // Again now and then: a screen turned off and on forgets.
                    let stale = o.put.is_none_or(|(had, at)| had != k || at.elapsed() > Duration::from_secs(60));
                    if let (Some(c), Some(size), true) = (&o.ctl, o.size, stale) {
                        match put(c, size as usize, k) {
                            Ok(()) => {
                                if o.put.is_none_or(|(had, _)| had != k) {
                                    log::info!("night light: {k} K on a screen ({size} steps)");
                                }
                                o.put = Some((k, Instant::now()));
                            }
                            Err(e) => log::warn!("night light: {e:#}"),
                        }
                    }
                }
                _ => {
                    if let Some(c) = o.ctl.take() {
                        c.destroy();
                        log::info!("night light: off on a screen");
                    }
                    (o.size, o.put) = (None, None);
                    // Tried again when it is next wanted.
                    if want.is_none() {
                        o.failed = false;
                    }
                }
            }
        }
        queue.roundtrip(&mut st)?;
        // A new table's size has come: put it at once.
        if want.is_some() && st.outs.iter().any(|o| o.ctl.is_some() && o.size.is_some() && o.put.is_none() && !o.failed) {
            continue;
        }
        std::thread::sleep(Duration::from_secs(2));
        queue.dispatch_pending(&mut st)?;
    }
}

fn put(c: &ctl::ZwlrGammaControlV1, size: usize, k: u32) -> anyhow::Result<()> {
    let fd = unsafe { libc::memfd_create(c"pad-shell-gamma".as_ptr(), libc::MFD_CLOEXEC) };
    anyhow::ensure!(fd >= 0, "memfd: {}", std::io::Error::last_os_error());
    let mut f = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    f.write_all(&table(size, k))?;
    f.rewind()?;
    c.set_gamma(f.as_fd());
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(st: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &GlobalListContents, _: &Connection, qh: &QueueHandle<Self>) {
        match ev {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_output" => {
                let out = reg.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                st.outs.push(Out { name, out, ctl: None, size: None, put: None, failed: false });
            }
            wl_registry::Event::GlobalRemove { name } => {
                st.outs.retain(|o| {
                    if o.name != name {
                        return true;
                    }
                    if let Some(c) = &o.ctl {
                        c.destroy();
                    }
                    if o.out.version() >= 3 {
                        o.out.release();
                    }
                    false
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<ctl::ZwlrGammaControlV1, u32> for State {
    fn event(st: &mut Self, _: &ctl::ZwlrGammaControlV1, ev: ctl::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        let Some(o) = st.outs.iter_mut().find(|o| o.name == *name) else { return };
        match ev {
            ctl::Event::GammaSize { size } => o.size = Some(size),
            ctl::Event::Failed => {
                log::warn!("night light: a screen's colours are held by another program");
                if let Some(c) = o.ctl.take() {
                    c.destroy();
                }
                o.failed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(_: &mut Self, _: &wl_output::WlOutput, _: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<mgr::ZwlrGammaControlManagerV1, ()> for State {
    fn event(_: &mut Self, _: &mgr::ZwlrGammaControlManagerV1, _: mgr::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warmth() {
        let day = tint(6500);
        assert!(day.iter().all(|c| (c - 1.0).abs() < 0.01), "{day:?}");
        let [r, g, b] = tint(3500);
        assert!(r > 0.99 && g < 0.85 && b < g && b > 0.3, "{:?}", [r, g, b]);
        let t = table(4, 6500);
        assert_eq!(t.len(), 4 * 3 * 2);
        assert_eq!(u16::from_ne_bytes([t[6], t[7]]), 65535);
        let mut cfg = Config::default();
        assert_eq!(wanted(&cfg, 23 * 60), None);
        cfg.night_auto = true;
        assert_eq!(wanted(&cfg, 23 * 60), Some(4000));
        assert_eq!(wanted(&cfg, 12 * 60), None);
        cfg.night = true;
        assert_eq!(wanted(&cfg, 12 * 60), Some(4000));
    }
}
