//! Pictures of windows that never leave the graphics card: the compositor
//! draws each window into a buffer of ours (ext-image-copy-capture into a
//! dmabuf), and the same buffer is a texture to draw with. Asked for all at
//! once and without waiting, so nothing stutters; asked for again and again,
//! they live (what Quickshell's `ScreencopyView { live: true }` does, as in
//! end-4's overview). The compositor lets a window on a hidden workspace
//! draw while it is captured.
//!
//! Where that does not work the switcher falls back to [`crate::capture`].

use crate::switcher::Gl;
use anyhow::{Context, Result, anyhow, bail, ensure};
use glow::HasContext;
use khronos_egl as egl;
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1 as th, ext_foreign_toplevel_list_v1 as tl,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as tsrc, ext_image_capture_source_v1 as src,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as fr, ext_image_copy_capture_manager_v1 as cm, ext_image_copy_capture_session_v1 as se,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1 as bp, zwp_linux_dmabuf_v1 as db};

#[link(name = "gbm")]
unsafe extern "C" {
    fn gbm_create_device(fd: i32) -> *mut c_void;
    fn gbm_device_destroy(dev: *mut c_void);
    fn gbm_bo_create(dev: *mut c_void, w: u32, h: u32, format: u32, flags: u32) -> *mut c_void;
    fn gbm_bo_create_with_modifiers2(dev: *mut c_void, w: u32, h: u32, format: u32, mods: *const u64, count: u32, flags: u32) -> *mut c_void;
    fn gbm_bo_destroy(bo: *mut c_void);
    fn gbm_bo_get_plane_count(bo: *mut c_void) -> i32;
    fn gbm_bo_get_fd_for_plane(bo: *mut c_void, plane: i32) -> i32;
    fn gbm_bo_get_stride_for_plane(bo: *mut c_void, plane: i32) -> u32;
    fn gbm_bo_get_offset(bo: *mut c_void, plane: i32) -> u32;
    fn gbm_bo_get_modifier(bo: *mut c_void) -> u64;
}
/// A window as big for so long has come to its size.
const STILL: Duration = Duration::from_millis(100);

const GBM_RENDERING: u32 = 1 << 2;
const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

const DMA_BUF: egl::Enum = 0x3270;
const FOURCC: usize = 0x3271;
/// fd, offset, pitch, modifier (low, high) of each plane.
const PLANES: [[usize; 5]; 4] = [
    [0x3272, 0x3273, 0x3274, 0x3443, 0x3444],
    [0x3275, 0x3276, 0x3277, 0x3445, 0x3446],
    [0x3278, 0x3279, 0x327A, 0x3447, 0x3448],
    [0x3440, 0x3441, 0x3442, 0x3449, 0x344A],
];

#[derive(Default)]
struct Sess {
    size: (u32, u32),
    /// It grows or shrinks: since when it is as big as it is.
    sized: Option<Instant>,
    /// Fourcc, modifiers.
    formats: Vec<(u32, Vec<u64>)>,
    /// The next word starts the list anew.
    over: bool,
    stopped: bool,
    ready: bool,
    failed: bool,
}

#[derive(Default)]
struct State {
    toplevels: Vec<(th::ExtForeignToplevelHandleV1, String)>,
    device: Option<u64>,
    of: HashMap<u64, Sess>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<tl::ExtForeignToplevelListV1, ()> for State {
    fn event(s: &mut Self, _: &tl::ExtForeignToplevelListV1, ev: tl::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let tl::Event::Toplevel { toplevel } = ev {
            s.toplevels.push((toplevel, String::new()));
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
            th::Event::Identifier { identifier } => s.toplevels[i].1 = identifier,
            th::Event::Closed => s.toplevels.remove(i).0.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<se::ExtImageCopyCaptureSessionV1, u64> for State {
    fn event(s: &mut Self, _: &se::ExtImageCopyCaptureSessionV1, ev: se::Event, key: &u64, _: &Connection, _: &QueueHandle<Self>) {
        if let se::Event::DmabufDevice { device } = &ev {
            s.device = device.as_slice().try_into().ok().map(u64::from_ne_bytes);
        }
        let Some(s) = s.of.get_mut(key) else { return };
        if std::mem::take(&mut s.over) {
            s.formats.clear();
        }
        match ev {
            se::Event::BufferSize { width, height } => {
                if s.size != (width, height) {
                    (s.size, s.sized) = ((width, height), Some(Instant::now()));
                }
            }
            se::Event::DmabufFormat { format, modifiers } => {
                s.formats.push((format, modifiers.chunks_exact(8).map(|c| u64::from_ne_bytes(c.try_into().expect("8 bytes"))).collect()));
            }
            se::Event::Done => s.over = true,
            se::Event::Stopped => s.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<fr::ExtImageCopyCaptureFrameV1, u64> for State {
    fn event(s: &mut Self, _: &fr::ExtImageCopyCaptureFrameV1, ev: fr::Event, key: &u64, _: &Connection, _: &QueueHandle<Self>) {
        let Some(s) = s.of.get_mut(key) else { return };
        match ev {
            fr::Event::Ready => s.ready = true,
            fr::Event::Failed { .. } => s.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore cm::ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ignore tsrc::ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ignore src::ExtImageCaptureSourceV1);
delegate_noop!(State: ignore db::ZwpLinuxDmabufV1);
delegate_noop!(State: ignore bp::ZwpLinuxBufferParamsV1);
delegate_noop!(State: ignore wl_buffer::WlBuffer);

/// A buffer of the card's memory: the compositor's to draw into, ours to
/// draw with.
struct Buf {
    bo: *mut c_void,
    wl: wl_buffer::WlBuffer,
    image: egl::Image,
    tex: glow::Texture,
    id: egui::TextureId,
    size: (u32, u32),
}

struct Slot {
    key: u64,
    /// Before the others: seen from the first frame on.
    first: bool,
    source: src::ExtImageCaptureSourceV1,
    sess: se::ExtImageCopyCaptureSessionV1,
    bufs: [Option<Buf>; 2],
    front: Option<usize>,
    /// Being drawn, and into which.
    frame: Option<(fr::ExtImageCopyCaptureFrameV1, usize)>,
    asked: Option<Instant>,
    /// Nothing but one colour so far; not known.
    blank: Option<bool>,
    /// How many pictures it had.
    serial: u32,
    dead: bool,
}

pub struct Feed {
    conn: Connection,
    queue: EventQueue<State>,
    st: State,
    copy: cm::ExtImageCopyCaptureManagerV1,
    by_window: tsrc::ExtForeignToplevelImageCaptureSourceManagerV1,
    dmabuf: db::ZwpLinuxDmabufV1,
    gbm: Option<(*mut c_void, OwnedFd)>,
    to_texture: extern "C" fn(u32, *const c_void),
    slots: Vec<Slot>,
    last: u64,
}

impl Feed {
    pub fn connect(gl: &Gl) -> Result<Feed> {
        ensure!(std::env::var_os("PAD_SHELL_NO_FEED").is_none(), "PAD_SHELL_NO_FEED is set");
        let to_texture = gl.egl.get_proc_address("glEGLImageTargetTexture2DOES").context("no GL_OES_EGL_image")?;
        let to_texture = unsafe { std::mem::transmute::<extern "system" fn(), extern "C" fn(u32, *const c_void)>(to_texture) };
        let ext = gl.egl.query_string(Some(gl.display), egl::EXTENSIONS)?.to_string_lossy().into_owned();
        ensure!(ext.contains("EGL_EXT_image_dma_buf_import"), "no EGL_EXT_image_dma_buf_import");
        let conn = Connection::connect_to_env().context("Wayland")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let mut st = State::default();
        let copy = globals.bind(&qh, 1..=1, ()).context("no ext-image-copy-capture")?;
        let by_window = globals.bind(&qh, 1..=1, ()).context("no capture of windows")?;
        let dmabuf = globals.bind(&qh, 3..=3, ()).context("no linux-dmabuf")?;
        let _list: tl::ExtForeignToplevelListV1 = globals.bind(&qh, 1..=1, ()).context("no list of windows")?;
        queue.roundtrip(&mut st)?;
        queue.roundtrip(&mut st)?;
        Ok(Feed { conn, queue, st, copy, by_window, dmabuf, gbm: None, to_texture, slots: Vec::new(), last: 0 })
    }

    /// What the compositor lists now; before a batch of [`Feed::add`].
    pub fn refresh(&mut self) -> Result<()> {
        self.queue.roundtrip(&mut self.st)?;
        Ok(())
    }

    /// Have this window's pictures (by its stable id).
    pub fn add(&mut self, window: &str, first: bool) -> Option<u64> {
        let h = self.st.toplevels.iter().find(|t| t.1 == window)?.0.clone();
        self.last += 1;
        let (key, qh) = (self.last, self.queue.handle());
        self.st.of.insert(key, Sess::default());
        let source = self.by_window.create_source(&h, &qh, ());
        let sess = self.copy.create_session(&source, cm::Options::empty(), &qh, key);
        self.slots.push(Slot { key, first, source, sess, bufs: [None, None], front: None, frame: None, asked: None, blank: None, serial: 0, dead: false });
        Some(key)
    }

    /// What came, and what to ask for next; never waits. `gap`: how often a
    /// window's picture is to be new (None: the one it has will do). The
    /// GL context is current. An error: this does not work here.
    pub fn poll(&mut self, gl: &Gl, painter: &mut egui_glow::Painter, others: bool, gap: impl Fn(u64) -> Option<Duration>) -> Result<()> {
        self.conn.flush()?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.queue.dispatch_pending(&mut self.st)?;
        // Memory for one more of the others at a time, between two frames.
        let mut spare = others;
        for i in 0..self.slots.len() {
            let s = &mut self.slots[i];
            let Some(st) = self.st.of.get_mut(&s.key) else { continue };
            if s.dead {
                continue;
            }
            if st.stopped {
                s.dead = true;
                continue;
            }
            if std::mem::take(&mut st.ready)
                && let Some((f, n)) = s.frame.take()
            {
                f.destroy();
                s.front = Some(n);
                s.serial += 1;
                if s.blank != Some(false) {
                    s.blank = s.bufs[n].as_ref().map(|b| blank(&gl.gl, b));
                }
            }
            if std::mem::take(&mut st.failed) {
                // Most often it has another size now, and that is told.
                if let Some((f, _)) = s.frame.take() {
                    f.destroy();
                }
            }
            if s.frame.is_some() || st.formats.is_empty() || st.size.0 == 0 || st.size.1 == 0 {
                continue;
            }
            // It has another size now. While it is on the way there (they
            // glide), the picture it has does.
            let other = s.front.and_then(|f| s.bufs[f].as_ref()).is_some_and(|b| b.size != st.size);
            if other && st.sized.is_some_and(|t| t.elapsed() < STILL) {
                continue;
            }
            let next = match (s.asked, gap(s.key)) {
                _ if other => true,
                (None, _) => true,
                (Some(t), Some(g)) => t.elapsed() >= g,
                // It changed its size, or failed, before there was any.
                (Some(t), None) if s.front.is_none() => t.elapsed() >= Duration::from_millis(100),
                // Maybe caught between two of its own pictures.
                (Some(t), None) => s.blank == Some(true) && t.elapsed() >= Duration::from_millis(300),
            };
            if !next {
                continue;
            }
            let n = s.front.map_or(0, |f| 1 - f);
            if s.bufs[n].as_ref().is_none_or(|b| b.size != st.size) {
                if !s.first && !std::mem::take(&mut spare) {
                    continue;
                }
                let (size, formats) = (st.size, st.formats.clone());
                if let Some(b) = s.bufs[n].take() {
                    free(gl, painter, b);
                }
                let b = self.buffer(gl, painter, size, &formats)?;
                self.slots[i].bufs[n] = Some(b);
            }
            let s = &mut self.slots[i];
            let Some(b) = &s.bufs[n] else { continue };
            let f = s.sess.create_frame(&self.queue.handle(), s.key);
            f.attach_buffer(&b.wl);
            f.damage_buffer(0, 0, b.size.0 as i32, b.size.1 as i32);
            f.capture();
            s.frame = Some((f, n));
            s.asked = Some(Instant::now());
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Its newest picture and how big; with whether there is anything on it.
    pub fn picture(&self, key: u64) -> Option<(egui::TextureId, egui::Vec2, bool)> {
        let s = self.slots.iter().find(|s| s.key == key)?;
        let b = s.bufs[s.front?].as_ref()?;
        Some((b.id, egui::vec2(b.size.0 as f32, b.size.1 as f32), s.blank == Some(false)))
    }

    /// How many it had: another number, another picture.
    pub fn serial(&self, key: u64) -> u32 {
        self.slots.iter().find(|s| s.key == key).map_or(0, |s| s.serial)
    }

    /// Nothing more to wait for: it has one, or never will.
    pub fn settled(&self, key: u64) -> bool {
        self.slots.iter().find(|s| s.key == key).is_none_or(|s| s.dead || s.front.is_some())
    }

    pub fn clear(&mut self, gl: &Gl, painter: &mut egui_glow::Painter) {
        for mut s in std::mem::take(&mut self.slots) {
            if let Some((f, _)) = s.frame.take() {
                f.destroy();
            }
            s.sess.destroy();
            s.source.destroy();
            for b in s.bufs.into_iter().flatten() {
                free(gl, painter, b);
            }
        }
        self.st.of.clear();
        let _ = self.conn.flush();
    }

    fn buffer(&mut self, gl: &Gl, painter: &mut egui_glow::Painter, size: (u32, u32), formats: &[(u32, Vec<u64>)]) -> Result<Buf> {
        if self.gbm.is_none() {
            let node = render_node(self.st.device.context("no device told")?)?;
            let fd: OwnedFd = std::fs::File::options().read(true).write(true).open(&node).with_context(|| node.clone())?.into();
            let dev = unsafe { gbm_create_device(fd.as_raw_fd()) };
            ensure!(!dev.is_null(), "gbm: {node}");
            log::debug!("feed: buffers of {node}");
            self.gbm = Some((dev, fd));
        }
        let dev = self.gbm.as_ref().expect("just made").0;
        let (w, h) = size;
        let (format, mods) = pick(formats).context("no format")?;
        let bo = unsafe {
            if mods.is_empty() {
                gbm_bo_create(dev, w, h, format, GBM_RENDERING)
            } else {
                gbm_bo_create_with_modifiers2(dev, w, h, format, mods.as_ptr(), mods.len() as u32, GBM_RENDERING)
            }
        };
        ensure!(!bo.is_null(), "no buffer of {w}×{h}");
        let r = self.import(gl, painter, bo, size, format, !mods.is_empty());
        if r.is_err() {
            unsafe { gbm_bo_destroy(bo) };
        }
        r
    }

    fn import(&mut self, gl: &Gl, painter: &mut egui_glow::Painter, bo: *mut c_void, size: (u32, u32), format: u32, by_mod: bool) -> Result<Buf> {
        let (w, h) = size;
        let modifier = if by_mod { unsafe { gbm_bo_get_modifier(bo) } } else { MOD_INVALID };
        let (hi, lo) = ((modifier >> 32) as u32, modifier as u32);
        let mut attrs = vec![egl::WIDTH as usize, w as usize, egl::HEIGHT as usize, h as usize, FOURCC, format as usize];
        let qh = self.queue.handle();
        // Told only once all is known to be right: a mistake there ends the
        // connection.
        let mut planes = Vec::new();
        for n in 0..unsafe { gbm_bo_get_plane_count(bo) } {
            let fd = unsafe { gbm_bo_get_fd_for_plane(bo, n) };
            if fd < 0 || n > 3 {
                bail!("plane {n}: no fd");
            }
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            let (offset, stride) = unsafe { (gbm_bo_get_offset(bo, n), gbm_bo_get_stride_for_plane(bo, n)) };
            let k = PLANES[n as usize];
            attrs.extend([k[0], fd.as_raw_fd() as usize, k[1], offset as usize, k[2], stride as usize]);
            if by_mod {
                attrs.extend([k[3], lo as usize, k[4], hi as usize]);
            }
            planes.push((fd, offset, stride));
        }
        attrs.push(egl::ATTRIB_NONE);
        let (none, no_buffer) = unsafe { (egl::Context::from_ptr(egl::NO_CONTEXT), egl::ClientBuffer::from_ptr(std::ptr::null_mut())) };
        let image = gl.egl.create_image(gl.display, none, DMA_BUF, no_buffer, &attrs).map_err(|e| anyhow!("eglCreateImage: {e}"))?;
        let tex = unsafe {
            let tex = gl.gl.create_texture().map_err(anyhow::Error::msg)?;
            while gl.gl.get_error() != glow::NO_ERROR {}
            gl.gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            (self.to_texture)(glow::TEXTURE_2D, image.as_ptr());
            for (k, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
            }
            let e = gl.gl.get_error();
            if e != glow::NO_ERROR {
                gl.gl.delete_texture(tex);
                let _ = gl.egl.destroy_image(gl.display, image);
                bail!("texture of a buffer: {e:#x}");
            }
            tex
        };
        let params = self.dmabuf.create_params(&qh, ());
        for (n, (fd, offset, stride)) in planes.iter().enumerate() {
            params.add(fd.as_fd(), n as u32, *offset, *stride, hi, lo);
        }
        let wl = params.create_immed(w as i32, h as i32, format, bp::Flags::empty(), &qh, ());
        params.destroy();
        Ok(Buf { bo, wl, image, tex, id: painter.register_native_texture(tex), size })
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        // What is left of the buffers goes with their maker's thread: it is
        // cleared before that but for a failure.
        if let Some((dev, _)) = self.gbm.take()
            && self.slots.iter().all(|s| s.bufs.iter().all(Option::is_none))
        {
            unsafe { gbm_device_destroy(dev) };
        }
    }
}

fn free(gl: &Gl, painter: &mut egui_glow::Painter, b: Buf) {
    painter.free_texture(b.id);
    let _ = gl.egl.destroy_image(gl.display, b.image);
    b.wl.destroy();
    unsafe { gbm_bo_destroy(b.bo) };
}

/// One without alpha before one with (a window's hole is no hole here); its
/// modifiers, none if they are only implied.
fn pick(formats: &[(u32, Vec<u64>)]) -> Option<(u32, Vec<u64>)> {
    let (f, m) = formats.iter().find(|f| f.0 as u8 == b'X').or(formats.first())?;
    Some((*f, m.iter().copied().filter(|m| *m != MOD_INVALID).collect()))
}

/// /dev/dri/renderD… of a card by its number.
fn render_node(dev: u64) -> Result<String> {
    let at = format!("/sys/dev/char/{}:{}/device/drm", libc::major(dev), libc::minor(dev));
    std::fs::read_dir(&at)
        .with_context(|| at.clone())?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.starts_with("renderD"))
        .map(|n| format!("/dev/dri/{n}"))
        .with_context(|| format!("{at}: no render node"))
}

/// One flat colour all over (sampled on a grid): never drawn yet.
fn blank(gl: &glow::Context, b: &Buf) -> bool {
    const N: i32 = 64;
    let mut px = [0u8; (N * N * 4) as usize];
    unsafe {
        let (Ok(from), Ok(to), Ok(small)) = (gl.create_framebuffer(), gl.create_framebuffer(), gl.create_renderbuffer()) else { return false };
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(small));
        gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, N, N);
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to));
        gl.framebuffer_renderbuffer(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(small));
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from));
        gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(b.tex), 0);
        let whole = |t| gl.check_framebuffer_status(t) == glow::FRAMEBUFFER_COMPLETE;
        let ok = whole(glow::READ_FRAMEBUFFER) && whole(glow::DRAW_FRAMEBUFFER);
        if ok {
            gl.blit_framebuffer(0, 0, b.size.0 as i32, b.size.1 as i32, 0, 0, N, N, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(to));
            gl.read_pixels(0, 0, N, N, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        gl.delete_framebuffer(from);
        gl.delete_framebuffer(to);
        gl.delete_renderbuffer(small);
        ok && px.chunks_exact(4).all(|p| p[..3] == px[..3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_for_a_picture() {
        let cc = |s: &[u8; 4]| u32::from_le_bytes(*s);
        let all = [(cc(b"AR24"), vec![1]), (cc(b"XR24"), vec![0, 5, MOD_INVALID])];
        assert_eq!(pick(&all), Some((cc(b"XR24"), vec![0, 5])));
        assert_eq!(pick(&all[..1]), Some((cc(b"AR24"), vec![1])));
        assert_eq!(pick(&[(cc(b"XB24"), vec![MOD_INVALID])]), Some((cc(b"XB24"), vec![])));
        assert_eq!(pick(&[]), None);
    }
}
