//! What an NVIDIA card is busy with, from its driver's library: nothing of
//! it is in /sys. Asked only while the HUD shows a game that draws on it:
//! asking keeps the card awake.

use std::ffi::{CStr, c_int, c_uint, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

#[derive(Debug, Clone, Copy, Default)]
pub struct Now {
    pub gpu: Option<f32>,
    pub temp: Option<f32>,
    pub watts: Option<f32>,
    /// Bytes used.
    pub vram: Option<u64>,
    /// MHz: the core, the memory.
    pub clock: Option<u32>,
    pub memory_clock: Option<u32>,
    /// What keeps the core from going faster: bits of nvml.h.
    pub held: Option<u64>,
}

static WANT: AtomicBool = AtomicBool::new(false);
/// The thread runs; under it, so that one ending is not taken for one going.
static RUNS: Mutex<bool> = Mutex::new(false);
static LAST: Mutex<Option<Now>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn now() -> Option<Now> {
    *lock(&LAST)
}

pub fn want(on: bool) {
    if WANT.swap(on, Ordering::SeqCst) == on || !on {
        return;
    }
    let mut runs = lock(&RUNS);
    if !*runs {
        *runs = std::thread::Builder::new().name("nvml".into()).spawn(run).is_ok();
    }
}

fn run() {
    let lib = Lib::open();
    if lib.is_none() {
        log::info!("hud: no NVIDIA library, its card's load is not shown");
    }
    loop {
        *lock(&LAST) = lib.as_ref().map(Lib::look);
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(100));
            let mut runs = lock(&RUNS);
            if !WANT.load(Ordering::SeqCst) {
                *lock(&LAST) = None;
                *runs = false;
                return;
            }
        }
    }
}

type Device = *mut c_void;

struct Lib {
    handle: *mut c_void,
    card: Device,
    load: unsafe extern "C" fn(Device, *mut [c_uint; 2]) -> c_int,
    temp: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int,
    power: unsafe extern "C" fn(Device, *mut c_uint) -> c_int,
    memory: unsafe extern "C" fn(Device, *mut [u64; 3]) -> c_int,
    clock: Option<unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int>,
    held: Option<unsafe extern "C" fn(Device, *mut u64) -> c_int>,
}

impl Lib {
    fn open() -> Option<Lib> {
        unsafe {
            let handle = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if handle.is_null() {
                return None;
            }
            let lib = Lib::of(handle);
            if lib.is_none() {
                libc::dlclose(handle);
            }
            lib
        }
    }

    /// The signatures are those of nvml.h.
    unsafe fn of(handle: *mut c_void) -> Option<Lib> {
        unsafe {
            let find = |name: &CStr| Some(libc::dlsym(handle, name.as_ptr())).filter(|f| !f.is_null());
            let init: unsafe extern "C" fn() -> c_int = std::mem::transmute(find(c"nvmlInit_v2")?);
            let first: unsafe extern "C" fn(c_uint, *mut Device) -> c_int = std::mem::transmute(find(c"nvmlDeviceGetHandleByIndex_v2")?);
            let mut lib = Lib {
                handle,
                card: std::ptr::null_mut(),
                load: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Device, *mut [c_uint; 2]) -> c_int>(find(c"nvmlDeviceGetUtilizationRates")?),
                temp: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int>(find(c"nvmlDeviceGetTemperature")?),
                power: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Device, *mut c_uint) -> c_int>(find(c"nvmlDeviceGetPowerUsage")?),
                memory: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Device, *mut [u64; 3]) -> c_int>(find(c"nvmlDeviceGetMemoryInfo")?),
                clock: find(c"nvmlDeviceGetClockInfo").map(|f| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int>(f)),
                // Its older name still works, but is on its way out.
                held: find(c"nvmlDeviceGetCurrentClocksEventReasons")
                    .or_else(|| find(c"nvmlDeviceGetCurrentClocksThrottleReasons"))
                    .map(|f| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Device, *mut u64) -> c_int>(f)),
            };
            if init() != 0 {
                return None;
            }
            if first(0, &mut lib.card) != 0 {
                lib.shut();
                return None;
            }
            Some(lib)
        }
    }

    fn shut(&self) {
        unsafe {
            if let Some(f) = Some(libc::dlsym(self.handle, c"nvmlShutdown".as_ptr())).filter(|f| !f.is_null()) {
                let f: unsafe extern "C" fn() -> c_int = std::mem::transmute(f);
                f();
            }
        }
    }

    fn look(&self) -> Now {
        let (mut load, mut temp, mut power, mut memory, mut held) = ([0; 2], 0, 0, [0; 3], 0);
        let clock = |of: c_int| {
            let mut v = 0;
            self.clock.filter(|f| unsafe { f(self.card, of, &mut v) } == 0).map(|_| v)
        };
        unsafe {
            Now {
                gpu: ((self.load)(self.card, &mut load) == 0).then_some(load[0] as f32),
                temp: ((self.temp)(self.card, 0, &mut temp) == 0).then_some(temp as f32),
                watts: ((self.power)(self.card, &mut power) == 0).then_some(power as f32 / 1000.0),
                // All, free, used.
                vram: ((self.memory)(self.card, &mut memory) == 0).then_some(memory[2]),
                clock: clock(0),
                memory_clock: clock(2),
                held: self.held.filter(|f| f(self.card, &mut held) == 0).map(|_| held),
            }
        }
    }
}

impl Drop for Lib {
    fn drop(&mut self) {
        self.shut();
        unsafe { libc::dlclose(self.handle) };
    }
}
