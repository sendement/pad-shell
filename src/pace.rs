//! How smoothly the windows move, for measuring: with `PAD_SHELL_PACE` set,
//! every stretch of frames is summed up in the log once it is over. A window
//! is a thread, so its frames are told by the thread's name.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A longer rest than this is not a late frame but the end of a movement.
const REST: Duration = Duration::from_millis(250);
/// Fewer frames are no movement.
const FEW: usize = 4;

#[derive(Default)]
struct Run {
    last: Option<Instant>,
    /// Between the frames, ms; the processor's time and the swap in each.
    gaps: Vec<f32>,
    work: Vec<f32>,
    swap: Vec<f32>,
    cpu: Duration,
    /// The wall clock at the first frame, ms.
    began: u128,
}

/// The processor's time this thread took.
fn cpu() -> Duration {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

fn ms(d: Duration) -> f32 {
    d.as_secs_f32() * 1000.0
}

/// "median / the 95th of a hundred / the longest".
fn spread(v: &[f32]) -> String {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    let at = |k: f32| v.get(((v.len().max(1) - 1) as f32 * k).round() as usize).copied().unwrap_or_default();
    format!("{:.1} / {:.1} / {:.1}", at(0.5), at(0.95), at(1.0))
}

/// Which frames kept waiting, and how long: "3: 45 ms".
fn late(gaps: &[f32]) -> String {
    let all: Vec<String> = gaps.iter().enumerate().filter(|g| *g.1 > 40.0).map(|(i, g)| format!("{}: {g:.0} ms", i + 2)).collect();
    if all.is_empty() { "none".into() } else { all.join(", ") }
}

/// Shows a frame, and counts it if asked to.
pub fn frame(show: impl FnOnce()) {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("PAD_SHELL_PACE").is_some()) {
        return show();
    }
    thread_local!(static RUN: RefCell<Run> = RefCell::default());
    let before = Instant::now();
    show();
    let now = Instant::now();
    RUN.with_borrow_mut(|r| {
        let took = cpu();
        match r.last {
            Some(l) if before - l < REST => {
                r.gaps.push(ms(now - l));
                r.work.push(ms(took.saturating_sub(r.cpu)));
                r.swap.push(ms(now - before));
            }
            _ => {
                if r.gaps.len() >= FEW {
                    log::info!(
                        "pace {}: {} frames from {}; ms between {}, work {}, swap {}, late {}",
                        std::thread::current().name().unwrap_or("?"),
                        r.gaps.len() + 1,
                        r.began,
                        spread(&r.gaps),
                        spread(&r.work),
                        spread(&r.swap),
                        late(&r.gaps)
                    );
                }
                (r.gaps, r.work, r.swap) = Default::default();
                r.began = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis();
            }
        }
        (r.last, r.cpu) = (Some(now), took);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn median_and_the_worst() {
        assert_eq!(super::spread(&[1.0, 9.0, 2.0, 3.0, 4.0]), "3.0 / 9.0 / 9.0");
        assert_eq!(super::spread(&[]), "0.0 / 0.0 / 0.0");
        assert_eq!((super::late(&[16.0, 45.2]), super::late(&[16.0])), ("3: 45 ms".into(), "none".into()));
    }
}
