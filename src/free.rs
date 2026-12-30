//! A game that takes the mouse for itself (a shooter) leaves the pointer
//! standing, and hypr/shell/hold.lua sees no motion of it. It gives the mouse
//! back once the keyboard is another's: a layer of one see-through pixel has
//! it for as long as the button is held.

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{EventLoop, channel},
        calloop_wayland_source::WaylandSource,
        client::{Connection, QueueHandle, globals::registry_queue_init, protocol::{wl_output, wl_shm, wl_surface}},
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    },
    shm::{Shm, ShmHandler, slot::{Buffer, SlotPool}},
};
use std::time::{Duration, Instant};

/// No hand holds a button for so long: whoever was to say so is gone.
const LONGEST: Duration = Duration::from_secs(60);

struct Free {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layers: LayerShell,
    shm: Shm,
    pool: SlotPool,
    layer: Option<(LayerSurface, Instant)>,
    buffer: Option<Buffer>,
}

/// Told true: the keyboard is taken; false: given back.
pub fn spawn() -> channel::Sender<bool> {
    let (tx, rx) = channel::channel();
    let r = std::thread::Builder::new().name("free".into()).spawn(move || {
        if let Err(e) = run(rx) {
            log::warn!("the mouse out of a game: {e:#}");
        }
    });
    if let Err(e) = r {
        log::warn!("the mouse out of a game: {e}");
    }
    tx
}

fn run(rx: channel::Channel<bool>) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Free>(&conn)?;
    let qh = queue.handle();
    let shm = Shm::bind(&globals, &qh)?;
    let mut f = Free {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layers: LayerShell::bind(&globals, &qh)?,
        pool: SlotPool::new(64, &shm)?,
        shm,
        layer: None,
        buffer: None,
    };
    let mut events = EventLoop::<Free>::try_new()?;
    WaylandSource::new(conn, queue).insert(events.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    events
        .handle()
        .insert_source(rx, move |e, _, f: &mut Free| {
            if let channel::Event::Msg(on) = e {
                f.set(&qh, on);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    loop {
        let wait = f.layer.as_ref().map(|l| LONGEST.saturating_sub(l.1.elapsed()));
        events.dispatch(wait, &mut f)?;
        if f.layer.as_ref().is_some_and(|l| l.1.elapsed() >= LONGEST) {
            f.layer = None;
        }
    }
}

impl Free {
    fn set(&mut self, qh: &QueueHandle<Self>, on: bool) {
        if !on {
            (self.layer, self.buffer) = (None, None);
            return;
        }
        if self.layer.is_some() {
            return;
        }
        let surface = self.compositor.create_surface(qh);
        // The pointer goes through it.
        if let Ok(none) = Region::new(&self.compositor) {
            surface.set_input_region(Some(none.wl_region()));
        }
        let layer = self.layers.create_layer_surface(qh, surface, Layer::Overlay, Some("pad-shell-free"), None);
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_size(1, 1);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();
        self.layer = Some((layer, Instant::now()));
    }
}

impl LayerShellHandler for Free {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        (self.layer, self.buffer) = (None, None);
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        let Ok((buffer, canvas)) = self.pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888) else { return };
        canvas.fill(0);
        let surface = layer.wl_surface();
        surface.damage_buffer(0, 0, 1, 1);
        if buffer.attach_to(surface).is_ok() {
            surface.commit();
        }
        self.buffer = Some(buffer);
    }
}

impl CompositorHandler for Free {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Free {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for Free {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Free {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Free);
delegate_output!(Free);
delegate_layer!(Free);
delegate_shm!(Free);
delegate_registry!(Free);
