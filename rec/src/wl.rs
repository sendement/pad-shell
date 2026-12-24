//! What is on a monitor or in a window, drawn by the compositor straight
//! into the card's memory (ext-image-copy-capture into a dmabuf): nothing
//! passes through the processor. A window is taken by itself, with nothing
//! of what lies over it. No rights are needed for it.

use anyhow::{Context, Result, anyhow, bail, ensure};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{ext_foreign_toplevel_handle_v1 as th, ext_foreign_toplevel_list_v1 as tl};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as tsrc, ext_image_capture_source_v1 as src, ext_output_image_capture_source_manager_v1 as osrc,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as fr, ext_image_copy_capture_manager_v1 as cm, ext_image_copy_capture_session_v1 as se,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1 as bp, zwp_linux_dmabuf_v1 as db};

/// What to record.
pub enum What {
    /// A monitor's name.
    Output(String),
    /// A window's stable id (Hyprland's `stableId`).
    Window(String),
}

/// How the frame asked for ended.
pub enum Came {
    /// Drawn; when it was on the screen (µs, the monotonic clock).
    Frame(i64),
    /// Not this time: most often it has another size now.
    Failed,
}

#[derive(Default)]
struct State {
    outputs: Vec<(wl_output::WlOutput, String)>,
    windows: Vec<(th::ExtForeignToplevelHandleV1, String)>,
    device: Option<u64>,
    size: (u32, u32),
    /// Fourcc, modifiers.
    formats: Vec<(u32, Vec<u64>)>,
    /// The next word starts the list anew.
    over: bool,
    stopped: bool,
    transform: u32,
    at: i64,
    came: Option<Came>,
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
            s.windows.push((toplevel, String::new()));
        }
    }
    event_created_child!(State, tl::ExtForeignToplevelListV1, [
        tl::EVT_TOPLEVEL_OPCODE => (th::ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<th::ExtForeignToplevelHandleV1, ()> for State {
    fn event(s: &mut Self, h: &th::ExtForeignToplevelHandleV1, ev: th::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(i) = s.windows.iter().position(|(x, _)| x == h) else { return };
        match ev {
            th::Event::Identifier { identifier } => s.windows[i].1 = identifier,
            th::Event::Closed => s.windows.remove(i).0.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<se::ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(s: &mut Self, _: &se::ExtImageCopyCaptureSessionV1, ev: se::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if std::mem::take(&mut s.over) {
            s.formats.clear();
        }
        match ev {
            se::Event::DmabufDevice { device } => s.device = device.as_slice().try_into().ok().map(u64::from_ne_bytes),
            se::Event::BufferSize { width, height } => s.size = (width, height),
            se::Event::DmabufFormat { format, modifiers } => {
                s.formats.push((format, modifiers.chunks_exact(8).map(|c| u64::from_ne_bytes(c.try_into().expect("8 bytes"))).collect()));
            }
            se::Event::Done => s.over = true,
            se::Event::Stopped => s.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<fr::ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(s: &mut Self, _: &fr::ExtImageCopyCaptureFrameV1, ev: fr::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            fr::Event::Transform { transform: WEnum::Value(t) } => s.transform = t as u32,
            fr::Event::PresentationTime { tv_sec_hi, tv_sec_lo, tv_nsec } => {
                s.at = (((tv_sec_hi as i64) << 32) | tv_sec_lo as i64) * 1_000_000 + tv_nsec as i64 / 1000;
            }
            fr::Event::Ready => s.came = Some(Came::Frame(s.at)),
            fr::Event::Failed { .. } => s.came = Some(Came::Failed),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore cm::ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ignore tsrc::ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ignore osrc::ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ignore src::ExtImageCaptureSourceV1);
delegate_noop!(State: ignore db::ZwpLinuxDmabufV1);
delegate_noop!(State: ignore bp::ZwpLinuxBufferParamsV1);
delegate_noop!(State: ignore WlBuffer);

/// Memory of the card as told to the compositor.
pub struct Memory<'a> {
    pub size: (u32, u32),
    pub fourcc: u32,
    pub modifier: u64,
    /// fd, offset, pitch.
    pub planes: Vec<(BorrowedFd<'a>, u32, u32)>,
}

pub struct Screen {
    conn: Connection,
    queue: EventQueue<State>,
    st: State,
    dmabuf: db::ZwpLinuxDmabufV1,
    sess: se::ExtImageCopyCaptureSessionV1,
    frame: Option<fr::ExtImageCopyCaptureFrameV1>,
}

impl Screen {
    pub fn open(what: &What, cursor: bool) -> Result<Screen> {
        let conn = Connection::connect_to_env().context("Wayland")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let mut st = State::default();
        globals.contents().with_list(|list| {
            for g in list.iter().filter(|g| g.interface == "wl_output") {
                st.outputs.push((globals.registry().bind(g.name, g.version.min(4), &qh, ()), String::new()));
            }
        });
        let copy: cm::ExtImageCopyCaptureManagerV1 = globals.bind(&qh, 1..=1, ()).context("no ext-image-copy-capture")?;
        let dmabuf = globals.bind(&qh, 3..=3, ()).context("no linux-dmabuf")?;
        let _list: Option<tl::ExtForeignToplevelListV1> = globals.bind(&qh, 1..=1, ()).ok();
        queue.roundtrip(&mut st)?;
        queue.roundtrip(&mut st)?;
        let source = match what {
            What::Output(name) => {
                let m: osrc::ExtOutputImageCaptureSourceManagerV1 = globals.bind(&qh, 1..=1, ()).context("no capture of monitors")?;
                let o = st.outputs.iter().find(|o| o.1 == *name).ok_or_else(|| anyhow!("no monitor {name}"))?;
                m.create_source(&o.0, &qh, ())
            }
            What::Window(id) => {
                let m: tsrc::ExtForeignToplevelImageCaptureSourceManagerV1 = globals.bind(&qh, 1..=1, ()).context("no capture of windows")?;
                let w = st.windows.iter().find(|w| w.1 == *id).ok_or_else(|| anyhow!("no window {id}"))?;
                m.create_source(&w.0, &qh, ())
            }
        };
        let options = if cursor { cm::Options::PaintCursors } else { cm::Options::empty() };
        let sess = copy.create_session(&source, options, &qh, ());
        while !st.over && !st.stopped {
            queue.blocking_dispatch(&mut st)?;
        }
        ensure!(!st.stopped, "the compositor does not let it be recorded");
        ensure!(st.size.0 > 0 && st.size.1 > 0, "it has no size");
        Ok(Screen { conn, queue, st, dmabuf, sess, frame: None })
    }

    pub fn size(&self) -> (u32, u32) {
        self.st.size
    }

    /// How the picture is turned on the monitor (wl_output's transform);
    /// known from the first frame on.
    pub fn transform(&self) -> u32 {
        self.st.transform
    }

    /// The window is closed, the monitor gone.
    pub fn over(&self) -> bool {
        self.st.stopped
    }

    /// The card the compositor draws with: /dev/dri/renderD….
    pub fn node(&self) -> Result<String> {
        let dev = self.st.device.context("the compositor names no graphics card")?;
        let dir = format!("/sys/dev/char/{}:{}/device/drm", libc::major(dev), libc::minor(dev));
        std::fs::read_dir(&dir)
            .with_context(|| dir.clone())?
            .flatten()
            .find_map(|e| e.file_name().into_string().ok().filter(|n| n.starts_with("renderD")))
            .map(|n| format!("/dev/dri/{n}"))
            .with_context(|| format!("no render node in {dir}"))
    }

    pub fn takes(&self, fourcc: u32, modifier: u64) -> bool {
        self.st.formats.iter().any(|f| f.0 == fourcc && f.1.contains(&modifier))
    }

    pub fn buffer(&self, m: &Memory) -> Result<WlBuffer> {
        // A mistake here ends the connection, with nothing said.
        ensure!(self.takes(m.fourcc, m.modifier), "the compositor does not draw into {:.4} {:#x}", String::from_utf8_lossy(&m.fourcc.to_le_bytes()), m.modifier);
        let qh = self.queue.handle();
        let p = self.dmabuf.create_params(&qh, ());
        for (n, (fd, offset, pitch)) in m.planes.iter().enumerate() {
            p.add(fd.as_fd(), n as u32, *offset, *pitch, (m.modifier >> 32) as u32, m.modifier as u32);
        }
        let b = p.create_immed(m.size.0 as i32, m.size.1 as i32, m.fourcc, bp::Flags::empty(), &qh, ());
        p.destroy();
        Ok(b)
    }

    /// Have the next change drawn into this one.
    pub fn ask(&mut self, b: &WlBuffer, size: (u32, u32)) -> Result<()> {
        let f = self.sess.create_frame(&self.queue.handle(), ());
        f.attach_buffer(b);
        f.damage_buffer(0, 0, size.0 as i32, size.1 as i32);
        f.capture();
        self.frame = Some(f);
        self.conn.flush()?;
        Ok(())
    }

    pub fn fd(&self) -> i32 {
        self.conn.as_fd().as_raw_fd()
    }

    /// What has come, without waiting.
    pub fn hear(&mut self) -> Result<Option<Came>> {
        self.conn.flush()?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.queue.dispatch_pending(&mut self.st)?;
        if let Some(e) = self.conn.protocol_error() {
            bail!("Wayland: {e}");
        }
        let came = self.st.came.take();
        if came.is_some()
            && let Some(f) = self.frame.take()
        {
            f.destroy();
        }
        Ok(came)
    }
}
