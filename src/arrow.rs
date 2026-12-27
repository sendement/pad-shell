//! The mouse's cursor over the shell's own surfaces. Whoever the pointer
//! comes to has to say how it looks; unsaid, it stays as the window before
//! left it, and a game, a video or a terminal leave it hidden.

use smithay_client_toolkit::globals::GlobalData;
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::{Dispatch, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;

pub struct Arrow {
    shapes: Option<CursorShapeManager>,
    device: Option<(WlPointer, WpCursorShapeDeviceV1)>,
}

impl Arrow {
    pub fn new<S>(globals: &GlobalList, qh: &QueueHandle<S>) -> Arrow
    where
        S: Dispatch<WpCursorShapeManagerV1, GlobalData> + 'static,
    {
        let shapes = CursorShapeManager::bind(globals, qh).inspect_err(|e| log::warn!("the cursor's look: {e}")).ok();
        Arrow { shapes, device: None }
    }

    /// The plain arrow, each time the pointer comes in.
    pub fn show<S>(&mut self, qh: &QueueHandle<S>, pointer: &WlPointer, events: &[PointerEvent])
    where
        S: Dispatch<WpCursorShapeDeviceV1, GlobalData> + 'static,
    {
        self.shaped(qh, pointer, events, |_| Shape::Default);
    }

    pub fn shaped<S>(&mut self, qh: &QueueHandle<S>, pointer: &WlPointer, events: &[PointerEvent], shape: impl Fn(&PointerEvent) -> Shape)
    where
        S: Dispatch<WpCursorShapeDeviceV1, GlobalData> + 'static,
    {
        let Some(shapes) = &self.shapes else { return };
        for e in events {
            let PointerEventKind::Enter { serial } = e.kind else { continue };
            if self.device.as_ref().is_none_or(|d| d.0 != *pointer) {
                if let Some((_, old)) = self.device.take() {
                    old.destroy();
                }
                self.device = Some((pointer.clone(), shapes.get_shape_device(pointer, qh)));
            }
            if let Some((_, d)) = &self.device {
                d.set_shape(serial, shape(e));
            }
        }
    }
}
