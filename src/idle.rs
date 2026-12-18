//! How long nobody has touched the machine: the pad (`pad.rs` notes it)
//! and the seat (touch, mouse, keyboard) as Hyprland tells it through
//! ext-idle-notify, which also leaves out idling while a program asks for
//! the screen to stay on (a video).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};

/// The seat counts as idle after this long without input.
const QUIET: Duration = Duration::from_secs(5);

/// When the seat went idle (ms of [`now_ms`]), 0 while it is in use; u64::MAX
/// while there is no telling (no notifier).
static SEAT: AtomicU64 = AtomicU64::new(u64::MAX);
static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// The seat's idle time (QUIET included), or None while in use.
pub fn seat_idle() -> Option<Duration> {
    match SEAT.load(Ordering::Relaxed) {
        0 => None,
        u64::MAX => Some(Duration::MAX),
        at => Some(Duration::from_millis(now_ms().saturating_sub(at)) + QUIET),
    }
}

/// Nobody has used the pad or the seat for this long.
pub fn idle_for() -> Duration {
    let pad = crate::pad::used_ago();
    match seat_idle() {
        None => Duration::ZERO,
        Some(seat) => seat.min(pad),
    }
}

struct State;

pub fn spawn() {
    let _ = START.get_or_init(Instant::now);
    std::thread::Builder::new()
        .name("idle".into())
        .spawn(|| {
            if let Err(e) = run() {
                log::warn!("idle: {e:#}");
            }
        })
        .ok();
}

fn run() -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let notifier: ext_idle_notifier_v1::ExtIdleNotifierV1 = globals.bind(&qh, 1..=1, ())?;
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ())?;
    let _n = notifier.get_idle_notification(QUIET.as_millis() as u32, &seat, &qh, ());
    // In use, till told otherwise.
    SEAT.store(0, Ordering::Relaxed);
    let mut st = State;
    loop {
        queue.blocking_dispatch(&mut st)?;
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        ev: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match ev {
            ext_idle_notification_v1::Event::Idled => SEAT.store(now_ms(), Ordering::Relaxed),
            ext_idle_notification_v1::Event::Resumed => SEAT.store(0, Ordering::Relaxed),
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore ext_idle_notifier_v1::ExtIdleNotifierV1);
