//! Do not disturb: notifications are kept in the list without coming up
//! or sounding, by hand, at night as set, or over a full-screen game. The
//! important ones (urgency 2) still come.

use crate::config::Config;

/// Is it on now; `full`: a full-screen window is in front.
pub fn active(cfg: &Config, full: bool) -> bool {
    let (h, m) = now();
    on_at(cfg, full, h * 60 + m)
}

/// The same at a minute of the day.
pub fn on_at(cfg: &Config, full: bool, minute: i64) -> bool {
    cfg.dnd || (cfg.dnd_full && full) || (cfg.dnd_night && night(cfg.dnd_from, cfg.dnd_to, minute))
}

/// From one hour to another, over midnight too; the same hour: never.
pub fn night(from: i64, to: i64, minute: i64) -> bool {
    let (from, to) = (from.rem_euclid(24) * 60, to.rem_euclid(24) * 60);
    match from.cmp(&to) {
        std::cmp::Ordering::Less => (from..to).contains(&minute),
        std::cmp::Ordering::Greater => minute >= from || minute < to,
        std::cmp::Ordering::Equal => false,
    }
}

/// Shown on the dock: on by hand or by the clock (a game's own is not).
pub fn shown(cfg: &Config) -> bool {
    on_at(cfg, false, {
        let (h, m) = now();
        h * 60 + m
    })
}

fn now() -> (i64, i64) {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        (tm.tm_hour as i64, tm.tm_min as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_it_is_quiet() {
        assert!(night(22, 8, 23 * 60) && night(22, 8, 7 * 60 + 59) && night(22, 8, 22 * 60));
        assert!(!night(22, 8, 8 * 60) && !night(22, 8, 12 * 60));
        assert!(night(1, 6, 3 * 60) && !night(1, 6, 6 * 60) && !night(1, 6, 0));
        assert!(!night(7, 7, 7 * 60));
        let mut cfg = Config::default();
        assert!(!on_at(&cfg, true, 600));
        cfg.dnd_full = true;
        assert!(on_at(&cfg, true, 600) && !on_at(&cfg, false, 600));
        cfg.dnd_night = true;
        assert!(on_at(&cfg, false, 23 * 60) && !on_at(&cfg, false, 600));
        cfg.dnd = true;
        assert!(on_at(&cfg, false, 600));
    }
}
