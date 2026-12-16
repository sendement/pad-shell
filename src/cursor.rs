//! The virtual fingers' circles: a small overlay surface per finger that
//! moves over the screen. Drawn once by the CPU (two looks: hovering and
//! touching) and only moved after that; it takes no input, so the touches
//! made under it reach the windows.
//!
//! Runs on its own thread with its own Wayland connection, driven by
//! [`Cmd`]s.

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm, registry_handlers,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};

/// How many fingers there can be (right stick, left stick).
pub const FINGERS: usize = 2;

#[derive(Debug, Clone)]
pub enum Cmd {
    /// Circles of `size` logical pixels on this monitor.
    Show { output: String, size: u32 },
    /// Finger `i` is at (x, y) on the monitor, touching or not; `None`:
    /// that finger is not in use.
    Move { i: usize, at: Option<(f32, f32)>, down: bool },
    Hide,
}

pub fn spawn() -> anyhow::Result<channel::Sender<Cmd>> {
    let (tx, rx) = channel::channel::<Cmd>();
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("cursor".into()).spawn(move || {
        if let Err(e) = run(rx, &ok_tx) {
            let _ = ok_tx.send(Err(e));
        }
    })?;
    ok_rx.recv()??;
    Ok(tx)
}

struct Dot {
    layer: LayerSurface,
    configured: bool,
    /// Where it should be (top-left corner, logical px) and its look.
    at: Option<(i32, i32)>,
    down: bool,
    /// What the compositor has now.
    drawn: Option<(Option<(i32, i32)>, bool)>,
}

struct Cursor {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: Option<SlotPool>,
    size: u32,
    dots: Vec<Dot>,
}

fn run(rx: channel::Channel<Cmd>, ok: &std::sync::mpsc::Sender<anyhow::Result<()>>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Cursor>(&conn)?;
    let qh = queue.handle();
    let mut c = Cursor {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        shm: Shm::bind(&globals, &qh)?,
        pool: None,
        size: 40,
        dots: Vec::new(),
    };
    let mut event_loop = EventLoop::<Cursor>::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let qh2 = qh.clone();
    event_loop
        .handle()
        .insert_source(rx, move |ev, _, c: &mut Cursor| {
            if let channel::Event::Msg(cmd) = ev {
                c.command(cmd, &qh2);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = ok.send(Ok(()));
    loop {
        event_loop.dispatch(None, &mut c)?;
        c.update();
        let _ = conn.flush();
    }
}

impl Cursor {
    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Cursor>) {
        match cmd {
            Cmd::Show { output, size } => {
                self.hide();
                self.size = size.clamp(8, 400);
                let out = self
                    .outputs
                    .outputs()
                    .find(|o| self.outputs.info(o).and_then(|i| i.name.clone()).as_deref() == Some(output.as_str()));
                for i in 0..FINGERS {
                    let surface = self.compositor.create_surface(qh);
                    // Touches go through to the windows under it.
                    if let Ok(region) = smithay_client_toolkit::compositor::Region::new(&self.compositor) {
                        surface.set_input_region(Some(region.wl_region()));
                    }
                    let layer = self.layer_shell.create_layer_surface(
                        qh,
                        surface,
                        Layer::Overlay,
                        Some(format!("pad-shell-finger{i}")),
                        out.as_ref(),
                    );
                    layer.set_anchor(Anchor::TOP | Anchor::LEFT);
                    layer.set_size(self.size, self.size);
                    layer.set_exclusive_zone(-1);
                    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                    layer.set_margin(-(self.size as i32) * 2, 0, 0, -(self.size as i32) * 2);
                    layer.commit();
                    self.dots.push(Dot { layer, configured: false, at: None, down: false, drawn: None });
                }
            }
            Cmd::Move { i, at, down } => {
                let r = self.size as f32 / 2.0;
                if let Some(d) = self.dots.get_mut(i) {
                    d.at = at.map(|(x, y)| ((x - r).round() as i32, (y - r).round() as i32));
                    d.down = down;
                }
            }
            Cmd::Hide => self.hide(),
        }
    }

    fn hide(&mut self) {
        // Dropping a LayerSurface destroys it.
        self.dots.clear();
    }

    /// Bring every circle to where it should be.
    fn update(&mut self) {
        let size = self.size;
        for i in 0..self.dots.len() {
            let d = &self.dots[i];
            if !d.configured || d.drawn == Some((d.at, d.down)) {
                continue;
            }
            let (at, down) = (d.at, d.down);
            let look_changed = d.drawn.map(|(_, dn)| dn) != Some(down) || d.drawn.is_none();
            let shown_before = d.drawn.and_then(|(a, _)| a).is_some();
            let surface = d.layer.wl_surface().clone();
            match at {
                Some((x, y)) => {
                    self.dots[i].layer.set_margin(y, 0, 0, x);
                    if look_changed || !shown_before {
                        self.draw(&surface, size, down, i);
                    } else {
                        surface.commit();
                    }
                }
                None => {
                    // Off screen, out of the way.
                    self.dots[i].layer.set_margin(-(size as i32) * 2, 0, 0, -(size as i32) * 2);
                    surface.commit();
                }
            }
            self.dots[i].drawn = Some((at, down));
        }
    }

    fn draw(&mut self, surface: &wl_surface::WlSurface, size: u32, down: bool, i: usize) {
        let stride = size as i32 * 4;
        let len = (stride * size as i32) as usize;
        if self.pool.as_ref().is_none_or(|p| p.len() < len * 4) {
            self.pool = SlotPool::new(len * 4, &self.shm).ok();
        }
        let Some(pool) = self.pool.as_mut() else { return };
        let Ok((buffer, canvas)) = pool.create_buffer(size as i32, size as i32, stride, wl_shm::Format::Argb8888) else {
            return;
        };
        paint(canvas, size, down, i);
        surface.damage_buffer(0, 0, size as i32, size as i32);
        if buffer.attach_to(surface).is_ok() {
            surface.commit();
        }
    }
}

/// A ring (and, touching, a filled middle), premultiplied ARGB.
fn paint(canvas: &mut [u8], size: u32, down: bool, i: usize) {
    let r = size as f32 / 2.0;
    let ring = (size as f32 / 12.0).max(2.0);
    // The second finger a little warmer, to tell them apart.
    let (cr, cg, cb) = if i == 0 { (255.0, 255.0, 255.0) } else { (255.0, 214.0, 150.0) };
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - r;
            let dy = y as f32 + 0.5 - r;
            let d = (dx * dx + dy * dy).sqrt();
            // Coverage with a soft 1 px edge.
            let cov = |inner: f32, outer: f32| ((outer - d).clamp(0.0, 1.0)) * ((d - inner + 1.0).clamp(0.0, 1.0));
            let outline = cov(r - ring - 2.0, r) * 0.55;
            let body = cov(r - ring - 1.0, r - 1.0);
            let fill = if down { cov(-1.0, r - ring - 1.0) * 0.45 } else { 0.0 };
            // Dark outline under a light ring, so it shows on any picture.
            let mut a = outline;
            let (mut pr, mut pg, mut pb) = (0.0f32, 0.0f32, 0.0f32);
            for (alpha, col) in [(body * 0.95, (cr, cg, cb)), (fill, (cr, cg, cb))] {
                pr = col.0 * alpha + pr * (1.0 - alpha);
                pg = col.1 * alpha + pg * (1.0 - alpha);
                pb = col.2 * alpha + pb * (1.0 - alpha);
                a = alpha + a * (1.0 - alpha);
            }
            let o = ((y * size + x) * 4) as usize;
            canvas[o] = pb.round() as u8;
            canvas[o + 1] = pg.round() as u8;
            canvas[o + 2] = pr.round() as u8;
            canvas[o + 3] = (a * 255.0).round() as u8;
        }
    }
}

impl CompositorHandler for Cursor {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Cursor {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Cursor {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.dots.retain(|d| d.layer.wl_surface() != layer.wl_surface());
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        if let Some(d) = self.dots.iter_mut().find(|d| d.layer.wl_surface() == layer.wl_surface()) {
            d.configured = true;
            d.drawn = None;
        }
    }
}

impl ShmHandler for Cursor {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Cursor {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Cursor);
delegate_output!(Cursor);
delegate_layer!(Cursor);
delegate_shm!(Cursor);
delegate_registry!(Cursor);
