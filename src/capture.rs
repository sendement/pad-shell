//! Pictures of the screen and of single windows (also ones on hidden
//! workspaces) through ext-image-copy-capture, into shared memory.
//! Blocking, on its own Wayland connection.

use anyhow::{Context, Result, anyhow, bail};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1 as th, ext_foreign_toplevel_list_v1 as tl,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as tsrc, ext_image_capture_source_v1 as src,
    ext_output_image_capture_source_manager_v1 as osrc,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as fr, ext_image_copy_capture_manager_v1 as cm,
    ext_image_copy_capture_session_v1 as se,
};

/// Straight RGBA, top row first.
pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

/// A window watched for changes: new pictures come only when it changes.
pub struct Live {
    sess: se::ExtImageCopyCaptureSessionV1,
    source: src::ExtImageCaptureSourceV1,
    pool: wl_shm_pool::WlShmPool,
    buf: wl_buffer::WlBuffer,
    map: *mut libc::c_void,
    len: usize,
    format: u32,
    w: u32,
    h: u32,
    frame: Option<fr::ExtImageCopyCaptureFrameV1>,
    /// When the last picture was asked for.
    asked: Option<std::time::Instant>,
    /// A picture is in the buffer.
    pub fresh: bool,
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() {
            f.destroy();
        }
        self.sess.destroy();
        self.source.destroy();
        self.buf.destroy();
        self.pool.destroy();
        unsafe { libc::munmap(self.map, self.len) };
    }
}

#[derive(Default, Clone, Debug)]
pub struct Toplevel {
    pub identifier: String,
    pub app_id: String,
    pub title: String,
}

#[derive(Default)]
struct State {
    outputs: Vec<(wl_output::WlOutput, String)>,
    toplevels: Vec<(th::ExtForeignToplevelHandleV1, Toplevel)>,
    session: SessionState,
    frame: FrameState,
}

#[derive(Default)]
struct SessionState {
    size: Option<(u32, u32)>,
    formats: Vec<u32>,
    done: bool,
    stopped: bool,
}

#[derive(Default)]
struct FrameState {
    ready: bool,
    failed: Option<u32>,
    transform: u32,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(s: &mut Self, o: &wl_output::WlOutput, ev: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = ev
            && let Some(e) = s.outputs.iter_mut().find(|(w, _)| w == o)
        {
            e.1 = name;
        }
    }
}

impl Dispatch<tl::ExtForeignToplevelListV1, ()> for State {
    fn event(s: &mut Self, _: &tl::ExtForeignToplevelListV1, ev: tl::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let tl::Event::Toplevel { toplevel } = ev {
            s.toplevels.push((toplevel, Toplevel::default()));
        }
    }
    event_created_child!(State, tl::ExtForeignToplevelListV1, [
        tl::EVT_TOPLEVEL_OPCODE => (th::ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<th::ExtForeignToplevelHandleV1, ()> for State {
    fn event(s: &mut Self, h: &th::ExtForeignToplevelHandleV1, ev: th::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(i) = s.toplevels.iter().position(|(x, _)| x == h) else { return };
        match ev {
            th::Event::Identifier { identifier } => s.toplevels[i].1.identifier = identifier,
            th::Event::AppId { app_id } => s.toplevels[i].1.app_id = app_id,
            th::Event::Title { title } => s.toplevels[i].1.title = title,
            th::Event::Closed => {
                let (h, _) = s.toplevels.remove(i);
                h.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<se::ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(s: &mut Self, _: &se::ExtImageCopyCaptureSessionV1, ev: se::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            se::Event::BufferSize { width, height } => s.session.size = Some((width, height)),
            se::Event::ShmFormat { format: WEnum::Value(f) } => s.session.formats.push(f as u32),
            se::Event::Done => s.session.done = true,
            se::Event::Stopped => s.session.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<fr::ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(s: &mut Self, _: &fr::ExtImageCopyCaptureFrameV1, ev: fr::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            fr::Event::Ready => s.frame.ready = true,
            fr::Event::Failed { reason } => {
                s.frame.failed = Some(match reason {
                    WEnum::Value(r) => r as u32,
                    WEnum::Unknown(r) => r,
                })
            }
            fr::Event::Transform { transform: WEnum::Value(t) } => s.frame.transform = t as u32,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore cm::ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ignore tsrc::ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ignore osrc::ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ignore src::ExtImageCaptureSourceV1);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);

pub struct Capture {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    shm: wl_shm::WlShm,
    copy: cm::ExtImageCopyCaptureManagerV1,
    by_output: osrc::ExtOutputImageCaptureSourceManagerV1,
    by_window: Option<tsrc::ExtForeignToplevelImageCaptureSourceManagerV1>,
}

impl Capture {
    pub fn connect() -> Result<Self> {
        let conn = Connection::connect_to_env().context("Wayland")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let mut state = State::default();
        globals.contents().with_list(|list| {
            for g in list.iter().filter(|g| g.interface == "wl_output") {
                let o = globals.registry().bind::<wl_output::WlOutput, _, _>(g.name, g.version.min(4), &qh, ());
                state.outputs.push((o, String::new()));
            }
        });
        let shm = globals.bind(&qh, 1..=1, ()).context("no wl_shm")?;
        let copy = globals.bind(&qh, 1..=1, ()).context("no ext-image-copy-capture")?;
        let by_output = globals.bind(&qh, 1..=1, ()).context("no ext output capture source")?;
        let by_window = globals.bind(&qh, 1..=1, ()).ok();
        let _list: Option<tl::ExtForeignToplevelListV1> = globals.bind(&qh, 1..=1, ()).ok();
        queue.roundtrip(&mut state)?;
        queue.roundtrip(&mut state)?;
        Ok(Capture { conn, queue, state, shm, copy, by_output, by_window })
    }

    /// Windows the compositor lists, up to date.
    pub fn toplevels(&mut self) -> Result<Vec<Toplevel>> {
        self.queue.roundtrip(&mut self.state)?;
        Ok(self.state.toplevels.iter().map(|(_, t)| t.clone()).collect())
    }

    pub fn output(&mut self, name: &str) -> Result<Rgba> {
        let o = self
            .state
            .outputs
            .iter()
            .find(|(_, n)| n == name)
            .map(|(o, _)| o.clone())
            .ok_or_else(|| anyhow!("no output {name}"))?;
        let qh = self.queue.handle();
        let s = self.by_output.create_source(&o, &qh, ());
        let r = self.grab(&s);
        s.destroy();
        r
    }

    /// Start watching a window.
    pub fn live(&mut self, identifier: &str) -> Result<Live> {
        let m = self.by_window.clone().context("no ext toplevel capture source")?;
        let find = |s: &State| s.toplevels.iter().find(|(_, t)| t.identifier == identifier).map(|(h, _)| h.clone());
        let h = match find(&self.state) {
            Some(h) => h,
            None => {
                self.queue.roundtrip(&mut self.state)?;
                find(&self.state).ok_or_else(|| anyhow!("no toplevel {identifier}"))?
            }
        };
        let qh = self.queue.handle();
        let source = m.create_source(&h, &qh, ());
        self.state.session = SessionState::default();
        let sess = self.copy.create_session(&source, cm::Options::empty(), &qh, ());
        while !self.state.session.done && !self.state.session.stopped {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        if self.state.session.stopped {
            sess.destroy();
            source.destroy();
            bail!("capture session stopped");
        }
        let (w, h) = self.state.session.size.context("no buffer size")?;
        // With alpha first: a see-through window shows what is under it.
        let format = *[ABGR, ARGB, XBGR, XRGB]
            .iter()
            .find(|f| self.state.session.formats.contains(f))
            .context("no usable shm format")?;
        let len = (w * 4 * h) as usize;
        let fd = memfd(len)?;
        let pool = self.shm.create_pool(fd.as_fd(), len as i32, &qh, ());
        let fmt = wl_shm::Format::try_from(format).map_err(|_| anyhow!("bad shm format"))?;
        let buf = pool.create_buffer(0, w as i32, h as i32, (w * 4) as i32, fmt, &qh, ());
        let map = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if map == libc::MAP_FAILED {
            bail!("mmap: {}", std::io::Error::last_os_error());
        }
        let live = Live {
            sess,
            source,
            pool,
            buf,
            map,
            len,
            format,
            w,
            h,
            frame: None,
            asked: None,
            fresh: false,
        };
        Ok(live)
    }

    fn next_frame(&mut self, live: &mut Live) {
        let qh = self.queue.handle();
        self.state.frame = FrameState::default();
        let frame = live.sess.create_frame(&qh, ());
        frame.attach_buffer(&live.buf);
        frame.damage_buffer(0, 0, live.w as i32, live.h as i32);
        frame.capture();
        live.frame = Some(frame);
        let _ = self.conn.flush();
    }

    /// Without waiting: has the window changed? (A new picture is then in
    /// `live`; the next one is asked for at the next call, so the picture
    /// stays still while it is used.) An error: watch it anew.
    ///
    /// New pictures at most every `gap`: copying a whole window costs the
    /// compositor, and it sends one whenever the screen changes around it.
    pub fn poll(&mut self, live: &mut Live, gap: std::time::Duration) -> Result<bool> {
        if live.frame.is_none() {
            if live.asked.is_some_and(|t| t.elapsed() < gap) {
                return Ok(false);
            }
            live.asked = Some(std::time::Instant::now());
            self.next_frame(live);
        }
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.queue.dispatch_pending(&mut self.state)?;
        if self.state.session.stopped {
            bail!("capture session stopped");
        }
        if let Some(r) = self.state.frame.failed {
            bail!("capture failed (reason {r})");
        }
        if !self.state.frame.ready {
            return Ok(false);
        }
        if let Some(f) = live.frame.take() {
            f.destroy();
        }
        self.state.frame = FrameState::default();
        live.fresh = true;
        Ok(true)
    }

    pub fn window(&mut self, identifier: &str) -> Result<Rgba> {
        let m = self.by_window.clone().context("no ext toplevel capture source")?;
        let h = self
            .state
            .toplevels
            .iter()
            .find(|(_, t)| t.identifier == identifier)
            .map(|(h, _)| h.clone())
            .ok_or_else(|| anyhow!("no toplevel {identifier}"))?;
        let qh = self.queue.handle();
        let s = m.create_source(&h, &qh, ());
        let r = self.grab(&s);
        s.destroy();
        r
    }

    fn grab(&mut self, source: &src::ExtImageCaptureSourceV1) -> Result<Rgba> {
        let qh = self.queue.handle();
        self.state.session = SessionState::default();
        let sess = self.copy.create_session(source, cm::Options::empty(), &qh, ());
        while !self.state.session.done && !self.state.session.stopped {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        let res = self.grab_frame(&sess);
        sess.destroy();
        let _ = self.conn.flush();
        res
    }

    fn grab_frame(&mut self, sess: &se::ExtImageCopyCaptureSessionV1) -> Result<Rgba> {
        if self.state.session.stopped {
            bail!("capture session stopped");
        }
        let (w, h) = self.state.session.size.context("no buffer size")?;
        let format = *[XBGR, ABGR, XRGB, ARGB]
            .iter()
            .find(|f| self.state.session.formats.contains(f))
            .with_context(|| format!("no usable shm format in {:x?}", self.state.session.formats))?;
        let stride = w * 4;
        let size = (stride * h) as usize;
        let fd = memfd(size)?;
        let qh = self.queue.handle();
        let pool = self.shm.create_pool(fd.as_fd(), size as i32, &qh, ());
        let fmt = wl_shm::Format::try_from(format).map_err(|_| anyhow!("bad shm format"))?;
        let buf = pool.create_buffer(0, w as i32, h as i32, stride as i32, fmt, &qh, ());
        self.state.frame = FrameState::default();
        let frame = sess.create_frame(&qh, ());
        frame.attach_buffer(&buf);
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();
        while !self.state.frame.ready && self.state.frame.failed.is_none() {
            self.queue.blocking_dispatch(&mut self.state)?;
        }
        let res = if let Some(r) = self.state.frame.failed {
            Err(anyhow!("capture failed (reason {r})"))
        } else {
            read(&fd, size, format, w, h, stride)
        };
        frame.destroy();
        buf.destroy();
        pool.destroy();
        res
    }
}

impl Live {
    /// The picture: its bytes, width, height, and whether they are in RGBA
    /// order (else BGRA).
    pub fn raw(&self) -> Option<(&[u8], usize, usize, bool)> {
        self.fresh.then(|| {
            let data = unsafe { std::slice::from_raw_parts(self.map as *const u8, self.len) };
            (data, self.w as usize, self.h as usize, self.format == ABGR || self.format == XBGR)
        })
    }

    /// Its pixels carry alpha (premultiplied): a see-through window.
    pub fn alpha(&self) -> bool {
        self.format == ARGB || self.format == ABGR
    }

    /// Pixels to a logical px of a window that is `logical_w` wide.
    pub fn k(&self, logical_w: f32) -> f32 {
        self.w as f32 / logical_w.max(1.0)
    }
}

const ARGB: u32 = 0;
const XRGB: u32 = 1;
const ABGR: u32 = 0x3432_4241;
const XBGR: u32 = 0x3432_4258;

fn read(fd: &OwnedFd, size: usize, format: u32, w: u32, h: u32, stride: u32) -> Result<Rgba> {
    let map = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
    if map == libc::MAP_FAILED {
        bail!("mmap: {}", std::io::Error::last_os_error());
    }
    let src = unsafe { std::slice::from_raw_parts(map as *const u8, size) };
    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        let row = &src[y * stride as usize..][..w as usize * 4];
        let out = &mut data[y * w as usize * 4..][..w as usize * 4];
        if format == ABGR || format == XBGR {
            out.copy_from_slice(row);
            for px in out.chunks_exact_mut(4) {
                px[3] = 255;
            }
        } else {
            for (o, p) in out.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                o.copy_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
    }
    unsafe { libc::munmap(map, size) };
    Ok(Rgba { w, h, data })
}

fn memfd(size: usize) -> Result<OwnedFd> {
    let fd = unsafe { libc::memfd_create(c"pad-shell-shm".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        bail!("memfd: {}", std::io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    if unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) } != 0 {
        bail!("ftruncate: {}", std::io::Error::last_os_error());
    }
    Ok(fd)
}

pub fn save_png(img: &Rgba, path: &std::path::Path) -> Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut e = png::Encoder::new(f, img.w, img.h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()?.write_image_data(&img.data)?;
    Ok(())
}
