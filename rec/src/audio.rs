//! Sound from the sound server (PipeWire or PulseAudio, through libpulse),
//! laid on the recording's own time line: what the computer plays, the
//! microphone, or both mixed into one track, as players play only the first.

use anyhow::{Result, bail};
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::mpsc::Sender;

pub const RATE: i64 = 48_000;
pub const CHANNELS: usize = 2;
/// Read at a time.
const CHUNK: usize = 960;

#[repr(C)]
struct Spec {
    format: c_int,
    rate: u32,
    channels: u8,
}
#[repr(C)]
struct Attr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}
#[link(name = "pulse-simple")]
unsafe extern "C" {
    fn pa_simple_new(server: *const c_char, name: *const c_char, dir: c_int, dev: *const c_char, stream: *const c_char, spec: *const Spec, map: *const c_void, attr: *const Attr, error: *mut c_int) -> *mut c_void;
    fn pa_simple_read(s: *mut c_void, data: *mut c_void, bytes: usize, error: *mut c_int) -> c_int;
    fn pa_simple_get_latency(s: *mut c_void, error: *mut c_int) -> u64;
    fn pa_simple_free(s: *mut c_void);
}
#[link(name = "pulse")]
unsafe extern "C" {
    fn pa_strerror(error: c_int) -> *const c_char;
}
const RECORD: c_int = 2;
const FLOAT32LE: c_int = 5;

/// Heard from one of the sources.
pub struct Heard {
    pub source: usize,
    /// Of the first sample (µs, the monotonic clock).
    pub at: i64,
    pub data: Vec<f32>,
}

struct Stream(*mut c_void);
unsafe impl Send for Stream {}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { pa_simple_free(self.0) }
    }
}

fn said(e: c_int) -> String {
    unsafe { CStr::from_ptr(pa_strerror(e)) }.to_string_lossy().into_owned()
}

/// Listen to `device` on a thread of its own, till the process ends.
pub fn listen(source: usize, device: &str, to: Sender<Heard>) -> Result<()> {
    let dev = CString::new(device)?;
    let spec = Spec { format: FLOAT32LE, rate: RATE as u32, channels: CHANNELS as u8 };
    let bytes = CHUNK * CHANNELS * 4;
    let any = u32::MAX;
    let attr = Attr { maxlength: any, tlength: any, prebuf: any, minreq: any, fragsize: bytes as u32 };
    let mut e = 0;
    let s = unsafe { pa_simple_new(std::ptr::null(), c"pad-shell".as_ptr(), RECORD, dev.as_ptr(), c"Screen recording".as_ptr(), &spec, std::ptr::null(), &attr, &mut e) };
    if s.is_null() {
        bail!("{device}: {}", said(e));
    }
    let s = Stream(s);
    std::thread::Builder::new().name(format!("sound-{source}")).spawn(move || {
        let s = s;
        loop {
            let mut data = vec![0f32; CHUNK * CHANNELS];
            let mut e = 0;
            if unsafe { pa_simple_read(s.0, data.as_mut_ptr().cast(), bytes, &mut e) } < 0 {
                eprintln!("sound {source}: {}", said(e));
                return;
            }
            // What waits to be read is later than what was read.
            let behind = unsafe { pa_simple_get_latency(s.0, &mut e) } as i64;
            let at = crate::now() - behind.clamp(0, 2_000_000) - CHUNK as i64 * 1_000_000 / RATE;
            if to.send(Heard { source, at, data }).is_err() {
                return;
            }
        }
    })?;
    Ok(())
}

/// The sources put together, sample by sample of the recording.
#[derive(Default)]
pub struct Mixer {
    /// The number of the first sample here.
    start: i64,
    /// Both channels, one after another.
    mix: VecDeque<f32>,
    /// Where each source's next sample goes.
    next: Vec<Option<i64>>,
}

/// Off by so many samples, a source is where its time says; by less, right
/// behind what it said before (its time shakes a little).
const JUMP: i64 = RATE / 10;
/// By so many: one sample more or less in each chunk, till it is there again
/// (its clock is not quite ours).
const SLOW: i64 = RATE / 60;

impl Mixer {
    pub fn new(sources: usize) -> Mixer {
        Mixer { next: vec![None; sources], ..Mixer::default() }
    }

    /// `at`: the number of its first sample.
    pub fn add(&mut self, source: usize, at: i64, data: &[f32]) {
        let mut data = data.to_vec();
        let at = match self.next[source] {
            Some(n) if (at - n).abs() < JUMP => {
                if at - n > SLOW && data.len() >= CHANNELS {
                    data.extend_from_within(data.len() - CHANNELS..);
                } else if n - at > SLOW {
                    data.truncate(data.len().saturating_sub(CHANNELS));
                }
                n
            }
            _ => at,
        };
        self.next[source] = Some(at + (data.len() / CHANNELS) as i64);
        for (i, v) in data.iter().enumerate() {
            let k = (at - self.start) * CHANNELS as i64 + i as i64;
            // Too late: that part is written already.
            let Ok(k) = usize::try_from(k) else { continue };
            if k >= self.mix.len() {
                self.mix.resize(k + 1, 0.0);
            }
            self.mix[k] += v;
        }
    }

    /// The next `n` samples, if they end before `till`; silence where there
    /// was none.
    pub fn take(&mut self, n: usize, till: i64) -> Option<(i64, Vec<f32>)> {
        if self.start + n as i64 > till {
            return None;
        }
        let have = self.mix.len().min(n * CHANNELS);
        let mut out: Vec<f32> = self.mix.drain(..have).map(|v| v.clamp(-1.0, 1.0)).collect();
        out.resize(n * CHANNELS, 0.0);
        let at = self.start;
        self.start += n as i64;
        Some((at, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_sources_on_one_line() {
        let mut m = Mixer::new(2);
        m.add(0, 0, &[0.5; 200]);
        m.add(1, 50, &[0.75; 100]);
        assert!(m.take(100, 99).is_none());
        let (at, v) = m.take(100, 100).unwrap();
        assert_eq!((at, v[0], v[99], v[100], v[199]), (0, 0.5, 0.5, 1.0, 1.0));
        // Nothing heard: silence, and the time goes on.
        let (at, v) = m.take(100, 200).unwrap();
        assert_eq!((at, v.iter().all(|v| *v == 0.0)), (100, true));
        // Too late for its place.
        m.add(0, 0, &[1.0; 200]);
        assert_eq!(m.take(100, 300).unwrap().1[0], 0.0);
    }

    #[test]
    fn a_shaking_time_leaves_no_gaps() {
        let mut m = Mixer::new(1);
        let mut at = 0;
        for shake in [0, 300, -200, 500, 100] {
            m.add(0, at + shake, &[0.25; 960 * 2]);
            at += 960;
        }
        let (_, v) = m.take(960 * 5, at).unwrap();
        assert!(v.iter().all(|v| *v == 0.25));
        // A pause of its own is a pause.
        m.add(0, at + RATE, &[0.25; 4]);
        assert_eq!(m.take(RATE as usize, at + RATE).unwrap().1[5], 0.0);
        assert_eq!(m.take(2, at + RATE + 2).unwrap().1, [0.25; 4]);
    }

    #[test]
    fn another_clock_is_followed() {
        // Its samples are 0.05 % slow: never further off than a jump.
        let mut m = Mixer::new(1);
        for i in 0..5000i64 {
            m.add(0, i * 960 + i / 2, &[0.1; 960 * 2]);
            let off = (i * 960 + i / 2 + 960 - m.next[0].unwrap()).abs();
            assert!(off <= SLOW + 2, "{i}: {off}");
            m.take(960, i * 960);
        }
    }
}
