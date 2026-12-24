//! Records a monitor or a window into a file:
//!   pad-shell-rec --output DP-1 | --window <stable id>  --file a.mp4
//!     [--fps 60] [--codec h264|hevc|av1] [--quality 1..4] [--cursor]
//!     [--sound <device>]…    @DEFAULT_MONITOR@: what plays; @DEFAULT_SOURCE@: the microphone
//! A program of its own: whatever a card's driver does, the shell stands.
//! Told on its input, a word a line: pause, resume, stop; its end, SIGINT and
//! SIGTERM stop it as well. It answers with a line of JSON each time:
//! {"on":…}, {"saved":…}, {"error":…}.

mod audio;
mod video;
mod wl;

use anyhow::{Context, Result, bail};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// µs, the clock the compositor tells its frames' times by.
pub fn now() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec * 1_000_000 + t.tv_nsec / 1000
}

/// The recording's own time: it begins with the first picture and stands
/// while there is a pause.
#[derive(Default)]
struct Clock {
    from: Option<i64>,
    /// Those over: when, and for how long.
    pauses: Vec<(i64, i64)>,
    paused: Option<i64>,
}

impl Clock {
    /// None: that is not in the recording.
    fn at(&self, t: i64) -> Option<i64> {
        let from = self.from.filter(|f| t >= *f)?;
        if self.paused.is_some_and(|p| t >= p) {
            return None;
        }
        let mut off = 0;
        for (p, long) in &self.pauses {
            if t >= p + long {
                off += long;
            } else if t >= *p {
                return None;
            }
        }
        Some(t - from - off)
    }

    /// How long it is by now.
    fn long(&self, now: i64) -> i64 {
        self.at(self.paused.map_or(now, |p| p - 1)).unwrap_or(0)
    }

    fn pause(&mut self, now: i64) {
        self.paused.get_or_insert(now);
    }

    fn resume(&mut self, now: i64) {
        if let Some(p) = self.paused.take() {
            // Before anything was recorded there is nothing to leave out.
            if self.from.is_some_and(|f| p >= f) {
                self.pauses.push((p, now - p));
            }
        }
    }
}

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

fn say(v: serde_json::Value) {
    use std::io::Write;
    let mut o = std::io::stdout().lock();
    // Nobody may be listening any more.
    let _ = writeln!(o, "{v}").and_then(|_| o.flush());
}

/// How long nothing may move before the picture is written once more.
const STILL: i64 = 500_000;
/// Sound this young may still be on its way.
const LATE: i64 = 250_000;

fn run() -> Result<()> {
    let (mut what, mut cursor, mut sounds) = (None, false, Vec::new());
    let mut wish = video::Wish { path: String::new(), fps: 60, codec: "h264".into(), quality: 2, sound: false };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut v = || args.next().with_context(|| format!("{a}: what?"));
        match a.as_str() {
            "--output" => what = Some(wl::What::Output(v()?)),
            "--window" => what = Some(wl::What::Window(v()?)),
            "--file" => wish.path = v()?,
            "--fps" => wish.fps = v()?.parse::<u32>()?.clamp(1, 240),
            "--codec" => wish.codec = v()?,
            "--quality" => wish.quality = v()?.parse()?,
            "--sound" => sounds.push(v()?),
            "--cursor" => cursor = true,
            _ => bail!("{a}: no such thing"),
        }
    }
    let what = what.context("--output or --window")?;
    if wish.path.is_empty() {
        bail!("--file");
    }
    unsafe {
        let h = stop as extern "C" fn(i32) as libc::sighandler_t;
        libc::signal(libc::SIGINT, h);
        libc::signal(libc::SIGTERM, h);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::fcntl(0, libc::F_SETFL, libc::fcntl(0, libc::F_GETFL) | libc::O_NONBLOCK);
    }

    let mut screen = wl::Screen::open(&what, cursor)?;
    // Sound that does not come is no reason to have no picture.
    let (tx, heard) = std::sync::mpsc::channel();
    let mut silent = Vec::new();
    for (n, d) in sounds.iter().enumerate() {
        if let Err(e) = audio::listen(n, d, tx.clone()) {
            silent.push(format!("{e:#}"));
        }
    }
    wish.sound = sounds.len() > silent.len();
    // One this card (or this size) has not gives way to another.
    let first = std::mem::take(&mut wish.codec);
    let mut all = vec![first.as_str()];
    all.extend(["h264", "hevc", "av1"].into_iter().filter(|c| *c != first));
    let (mut made, mut why) = (None, None);
    for c in all {
        wish.codec = c.into();
        match video::Video::new(&screen, &wish) {
            Ok(v) => {
                made = Some(v);
                break;
            }
            Err(e) => {
                eprintln!("{c}: {e:#}");
                why.get_or_insert(e);
            }
        }
    }
    let Some(mut video) = made else {
        return Err(why.context("no codec")?.context("this graphics card cannot record"));
    };
    let mut mixer = audio::Mixer::new(sounds.len());
    let mut clock = Clock::default();
    let gap = 1_000_000 / wish.fps as i64;
    let (mut turn, mut asked) = (0, None);
    // When the next one is due, by an even beat.
    let mut due = now();
    let mut failed = 0;
    let mut word = String::new();
    let mut last = 0;

    'all: while !STOP.load(Ordering::Relaxed) && !screen.over() {
        let t = now();
        if asked.is_none() && clock.paused.is_none() && t >= due {
            if !video.fits(&screen) {
                video.refit(&screen, wish.fps)?;
            }
            let (n, b, size) = video.slot(turn);
            screen.ask(b, size)?;
            asked = Some(n);
            turn = n + 1;
            due = if t - due > gap { t + gap } else { due + gap };
        }
        let wait = if asked.is_none() && clock.paused.is_none() { (due - now()).clamp(0, 20_000) } else { 20_000 };
        let mut fds = [
            libc::pollfd { fd: screen.fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 },
        ];
        let ts = libc::timespec { tv_sec: 0, tv_nsec: wait * 1000 };
        unsafe { libc::ppoll(fds.as_mut_ptr(), 2, &ts, std::ptr::null()) };

        match screen.hear()? {
            Some(wl::Came::Frame(at)) => {
                failed = 0;
                let n = asked.take().context("a picture nobody asked for")?;
                // Some give no time of it.
                let t = now();
                let at = if at <= 0 || (t - at).abs() > 1_000_000 { t } else { at };
                if !video.fits(&screen) {
                    // Turned: known only now. The next one is right; before
                    // the first the whole file is made for it.
                    if clock.from.is_none() {
                        drop(video);
                        video = video::Video::new(&screen, &wish)?;
                    }
                } else {
                    if clock.from.is_none() {
                        clock.from = Some(at);
                        let (w, h) = video.size();
                        say(json!({ "on": wish.path, "w": w, "h": h, "codec": wish.codec, "silent": silent }));
                    }
                    if let Some(at) = clock.at(at) {
                        video.picture(n, at)?;
                        last = at;
                    }
                }
            }
            Some(wl::Came::Failed) => {
                asked = None;
                failed += 1;
                if failed > 100 {
                    bail!("the compositor gives no more pictures");
                }
                due = now() + 10_000;
            }
            None => {}
        }

        if fds[1].revents != 0 {
            let mut b = [0u8; 256];
            let n = unsafe { libc::read(0, b.as_mut_ptr().cast(), b.len()) };
            if n == 0 {
                break;
            }
            word.push_str(&String::from_utf8_lossy(&b[..n.max(0) as usize]));
            while let Some(i) = word.find('\n') {
                let w: String = word.drain(..=i).collect();
                match w.trim() {
                    "pause" => clock.pause(now()),
                    "resume" => {
                        clock.resume(now());
                        due = now();
                    }
                    "stop" => break 'all,
                    _ => {}
                }
            }
        }

        let long = clock.long(now());
        if clock.paused.is_none() && long - last > STILL {
            video.same(long)?;
            last = long;
        }
        sound(&mut video, &mut mixer, &heard, &clock, long - LATE)?;
    }

    // The last picture stood till now.
    let end = now();
    let long = clock.long(end);
    video.same(long)?;
    if wish.sound {
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    clock.pause(end);
    sound(&mut video, &mut mixer, &heard, &clock, long)?;
    let frames = video.frames;
    video.finish()?;
    let bytes = std::fs::metadata(&wish.path).map_or(0, |m| m.len());
    say(json!({ "saved": wish.path, "secs": long as f64 / 1e6, "frames": frames, "bytes": bytes }));
    Ok(())
}

fn sound(video: &mut video::Video, mixer: &mut audio::Mixer, heard: &std::sync::mpsc::Receiver<audio::Heard>, clock: &Clock, till: i64) -> Result<()> {
    for h in heard.try_iter() {
        if let Some(at) = clock.at(h.at) {
            mixer.add(h.source, at * audio::RATE / 1_000_000, &h.data);
        }
    }
    while let Some((at, data)) = mixer.take(video.sound_block(), till * audio::RATE / 1_000_000) {
        video.sound(at, &data)?;
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        say(json!({ "error": format!("{e:#}") }));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::Clock;

    #[test]
    fn a_pause_is_not_in_it() {
        let mut c = Clock::default();
        assert_eq!(c.at(5), None);
        c.from = Some(100);
        assert_eq!((c.at(99), c.at(150)), (None, Some(50)));
        c.pause(200);
        assert_eq!((c.at(199), c.at(250), c.long(260)), (Some(99), None, 99));
        c.resume(300);
        assert_eq!((c.at(199), c.at(250), c.at(300), c.at(350)), (Some(99), None, Some(100), Some(150)));
    }
}
