//! The day: a clock and a month's calendar for the panel.

use crate::settings::{Kind, Line};
use std::sync::atomic::{AtomicI32, Ordering};

pub const PAGE: &str = "today";

/// The month looked at, counted from this one.
static OFF: AtomicI32 = AtomicI32::new(0);

const MONTHS: [(&str, &str); 12] = [
    ("Январь", "января"), ("Февраль", "февраля"), ("Март", "марта"), ("Апрель", "апреля"), ("Май", "мая"), ("Июнь", "июня"),
    ("Июль", "июля"), ("Август", "августа"), ("Сентябрь", "сентября"), ("Октябрь", "октября"), ("Ноябрь", "ноября"), ("Декабрь", "декабря"),
];
const DAYS: [&str; 7] = ["воскресенье", "понедельник", "вторник", "среда", "четверг", "пятница", "суббота"];

#[derive(Debug, Clone, PartialEq)]
pub struct Month {
    /// "14:05", "суббота, 19 декабря".
    pub clock: String,
    pub date: String,
    pub title: String,
    /// Empty places before the first (the week begins on Monday).
    pub skip: u32,
    pub days: u32,
    /// Today, if it is this month.
    pub today: Option<u32>,
}

/// The month `by` further on (0: back to this one).
pub fn turn(by: i32) {
    if by == 0 {
        OFF.store(0, Ordering::Relaxed);
    } else {
        OFF.fetch_add(by, Ordering::Relaxed);
    }
}

fn leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days(y: i32, m: i32) -> u32 {
    match m {
        1 => if leap(y) { 29 } else { 28 },
        3 | 5 | 8 | 10 => 30,
        _ => 31,
    }
}

/// The weekday of a month's first, Monday 0 (Sakamoto's way). `m` from 0.
fn first(y: i32, m: i32) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 2 { y - 1 } else { y };
    let sunday0 = (y + y / 4 - y / 100 + y / 400 + T[m as usize] + 1).rem_euclid(7);
    (sunday0 as u32 + 6) % 7
}

fn month(tm: &libc::tm, off: i32) -> Month {
    let (year, mon) = (tm.tm_year + 1900, tm.tm_mon);
    let n = year * 12 + mon + off;
    let (y, m) = (n.div_euclid(12), n.rem_euclid(12));
    Month {
        clock: format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
        date: format!("{}, {} {}", DAYS[tm.tm_wday.rem_euclid(7) as usize], tm.tm_mday, MONTHS[mon.rem_euclid(12) as usize].1),
        title: format!("{} {y}", MONTHS[m as usize].0),
        skip: first(y, m),
        days: days(y, m),
        today: (off == 0).then_some(tm.tm_mday as u32),
    }
}

pub fn page() -> Vec<Line> {
    let tm = unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    let month = Line { key: "month".into(), label: String::new(), hint: String::new(), off: false, kind: Kind::Month(month(&tm, OFF.load(Ordering::Relaxed))) };
    let none = || Line { key: "weather".into(), label: "Погода".into(), hint: String::new(), off: false, kind: Kind::Link { page: crate::weather::PAGE.into(), value: "выбрать город".into() } };
    vec![month, crate::weather::line().unwrap_or_else(none)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months() {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_wday) = (126, 11, 19, 6);
        let m = month(&tm, 0);
        assert_eq!((m.title.as_str(), m.date.as_str()), ("Декабрь 2026", "суббота, 19 декабря"));
        // The first of December 2026 is a Tuesday.
        assert_eq!((m.skip, m.days, m.today), (1, 31, Some(19)));
        let m = month(&tm, 1);
        assert_eq!((m.title.as_str(), m.skip, m.today), ("Январь 2027", 4, None));
        // February of a leap year: 1 February 2028 is a Tuesday.
        let m = month(&tm, 14);
        assert_eq!((m.title.as_str(), m.skip, m.days), ("Февраль 2028", 1, 29));
        assert_eq!(month(&tm, -12).title, "Декабрь 2025");
    }
}
