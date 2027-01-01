//! What the toolkit does not offer, on the window's own surface: keeping the desktop's
//! shortcuts from acting, and showing the other computer's pointer as the real one.
//!
//! This uses a second event queue on the toolkit's Wayland connection. Its events are read by
//! the toolkit's loop and handled here just before they matter.

use cosmic::iced::window::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1 as shape_device, wp_cursor_shape_manager_v1 as shape_manager,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1 as inhibit_manager,
    zwp_keyboard_shortcuts_inhibitor_v1 as inhibitor,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

/// Pointers from the other computer larger than this are not shown.
const LARGEST_POINTER: u32 = 512;

#[derive(Default)]
struct State {
    capabilities: Option<wl_seat::Capability>,
    /// The serial of the pointer's last arrival on our window.
    entered: Option<u32>,
    /// The window surface's number on the connection.
    surface: u32,
    inhibiting: bool,
    /// The keyboard's locked modifiers, once the compositor said.
    locked: Option<u32>,
}

/// The other computer's pointer as it should look here.
pub struct Shape<'a> {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub rgba: &'a [u8],
    /// Changes when the picture of the pointer does.
    pub revision: u64,
}

struct Cursor {
    surface: wl_surface::WlSurface,
    viewport: wp_viewport::WpViewport,
    buffer: Option<wl_buffer::WlBuffer>,
    /// Revision and size factor of what the surface holds, and its hot spot.
    holds: Option<(u64, u32)>,
    hot: (i32, i32),
}

pub struct Link {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    surface: wl_surface::WlSurface,
    seat: wl_seat::WlSeat,
    shm: wl_shm::WlShm,
    pointer: Option<(wl_pointer::WlPointer, shape_device::WpCursorShapeDeviceV1)>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    cursor: Cursor,
    shapes: shape_manager::WpCursorShapeManagerV1,
    inhibit: Option<inhibit_manager::ZwpKeyboardShortcutsInhibitManagerV1>,
    inhibitor: Option<inhibitor::ZwpKeyboardShortcutsInhibitorV1>,
}

impl Link {
    /// Joins the connection of `window`. `None` without Wayland or what the pointer needs.
    ///
    /// The result must be dropped before the toolkit closes its connection.
    pub fn new<W: HasWindowHandle + HasDisplayHandle + ?Sized>(window: &W) -> Option<Self> {
        let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: both pointers come from the toolkit's live window, whose connection outlives
        // the app's state.
        let (connection, id) = unsafe {
            let backend = Backend::from_foreign_display(display.display.as_ptr().cast());
            let id = ObjectId::from_ptr(
                wl_surface::WlSurface::interface(),
                handle.surface.as_ptr().cast(),
            )
            .ok()?;
            (Connection::from_backend(backend), id)
        };
        let surface = wl_surface::WlSurface::from_id(&connection, id).ok()?;

        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=4, ()).ok()?;
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).ok()?;
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=5, ()).ok()?;
        let viewporter: wp_viewporter::WpViewporter = globals.bind(&qh, 1..=1, ()).ok()?;
        let shapes = globals.bind(&qh, 1..=1, ()).ok()?;
        let inhibit = globals.bind(&qh, 1..=1, ()).ok();
        let cursor_surface = compositor.create_surface(&qh, ());
        let cursor = Cursor {
            viewport: viewporter.get_viewport(&cursor_surface, &qh, ()),
            surface: cursor_surface,
            buffer: None,
            holds: None,
            hot: (0, 0),
        };
        let mut state = State {
            surface: surface.id().protocol_id(),
            ..State::default()
        };
        queue.roundtrip(&mut state).ok()?;
        let mut link = Self {
            connection,
            queue,
            state,
            surface,
            seat,
            shm,
            pointer: None,
            keyboard: None,
            cursor,
            shapes,
            inhibit,
            inhibitor: None,
        };
        // Before the pointer comes to the window, so that its arrival is heard.
        link.catch_up();
        Some(link)
    }

    fn catch_up(&mut self) {
        let _ = self.queue.dispatch_pending(&mut self.state);
        let has_pointer = self
            .state
            .capabilities
            .is_some_and(|c| c.contains(wl_seat::Capability::Pointer));
        if has_pointer && self.pointer.is_none() {
            let qh = self.queue.handle();
            let pointer = self.seat.get_pointer(&qh, ());
            let device = self.shapes.get_pointer(&pointer, &qh, ());
            self.pointer = Some((pointer, device));
            // For the arrival event of a pointer that is already over the window.
            let _ = self.queue.roundtrip(&mut self.state);
        }
        let has_keyboard = self
            .state
            .capabilities
            .is_some_and(|c| c.contains(wl_seat::Capability::Keyboard));
        if has_keyboard && self.keyboard.is_none() {
            let qh = self.queue.handle();
            self.keyboard = Some(self.seat.get_keyboard(&qh, ()));
            // The locks are told to a new keyboard of a window that has the keyboard.
            let _ = self.queue.roundtrip(&mut self.state);
        }
    }

    /// Whether Caps Lock and Num Lock are on.
    pub fn locks(&mut self) -> Option<(bool, bool)> {
        self.catch_up();
        // Where every common keymap has them: "Lock" and "Mod2".
        self.state
            .locked
            .map(|mods| (mods & 0x02 != 0, mods & 0x10 != 0))
    }

    /// Whether the compositor hands its shortcuts to the window right now.
    pub fn inhibiting(&mut self) -> bool {
        self.catch_up();
        self.inhibitor.is_some() && self.state.inhibiting
    }

    /// Asks the compositor to leave its shortcuts to the window, or takes that back.
    pub fn inhibit(&mut self, on: bool) {
        self.catch_up();
        match (&self.inhibit, &self.inhibitor) {
            (Some(manager), None) if on => {
                let qh = self.queue.handle();
                self.inhibitor =
                    Some(manager.inhibit_shortcuts(&self.surface, &self.seat, &qh, ()));
            }
            (_, Some(held)) if !on => {
                held.destroy();
                self.inhibitor = None;
                self.state.inhibiting = false;
            }
            _ => {}
        }
        let _ = self.connection.flush();
    }

    /// Shows `shape`, `factor` screen pixels to each of its pixels, on a display with `scale`
    /// screen pixels to the logical unit. `None` hides the pointer. Call it for every movement:
    /// the toolkit sets its own pointer when the pointer arrives.
    pub fn show(&mut self, shape: Option<Shape>, factor: f32, scale: f32) {
        self.catch_up();
        let Some(serial) = self.state.entered else {
            return;
        };
        match shape {
            None => {
                if let Some((pointer, _)) = &self.pointer {
                    pointer.set_cursor(serial, None, 0, 0);
                }
            }
            Some(shape) => {
                let key = (shape.revision, (factor / scale).to_bits());
                if self.cursor.holds != Some(key) && self.draw(&shape, factor / scale).is_some() {
                    self.cursor.holds = Some(key);
                }
                if self.cursor.holds == Some(key)
                    && let Some((pointer, _)) = &self.pointer
                {
                    let (x, y) = self.cursor.hot;
                    pointer.set_cursor(serial, Some(&self.cursor.surface), x, y);
                }
            }
        }
        let _ = self.connection.flush();
    }

    /// Back to the desktop's own arrow.
    pub fn show_default(&mut self) {
        self.catch_up();
        if let (Some(serial), Some((_, device))) = (self.state.entered, &self.pointer) {
            device.set_shape(serial, shape_device::Shape::Default);
            let _ = self.connection.flush();
        }
    }

    /// Puts the pointer's picture on its surface, `k` logical units to the pixel.
    fn draw(&mut self, shape: &Shape, k: f32) -> Option<()> {
        let (w, h) = (shape.width, shape.height);
        if w == 0 || h == 0 || w > LARGEST_POINTER || h > LARGEST_POINTER {
            return None;
        }
        let length = w as usize * h as usize * 4;
        // Wayland wants blue first, with the colors already multiplied by the opacity.
        let pixels: Vec<u8> = shape
            .rgba
            .get(..length)?
            .chunks_exact(4)
            .flat_map(|p| {
                let a = u16::from(p[3]);
                let mix = |c: u8| (u16::from(c) * a / 255) as u8;
                [mix(p[2]), mix(p[1]), mix(p[0]), p[3]]
            })
            .collect();
        let fd = rustix::fs::memfd_create("telescope-pointer", rustix::fs::MemfdFlags::CLOEXEC);
        let mut file = File::from(fd.ok()?);
        file.write_all(&pixels).ok()?;

        let qh = self.queue.handle();
        let pool = self.shm.create_pool(file.as_fd(), length as i32, &qh, ());
        let format = wl_shm::Format::Argb8888;
        let buffer = pool.create_buffer(0, w as i32, h as i32, w as i32 * 4, format, &qh, ());
        pool.destroy();
        let logical = |v: u32| ((v as f32 * k).round() as i32).max(1);
        self.cursor.viewport.set_destination(logical(w), logical(h));
        self.cursor.surface.attach(Some(&buffer), 0, 0);
        self.cursor.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.cursor.surface.commit();
        if let Some(old) = self.cursor.buffer.replace(buffer) {
            old.destroy();
        }
        self.cursor.hot = (
            (shape.hot_x.min(w) as f32 * k).round() as i32,
            (shape.hot_y.min(h) as f32 * k).round() as i32,
        );
        Some(())
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.inhibit(false);
        if let Some((pointer, device)) = self.pointer.take() {
            device.destroy();
            if pointer.version() >= 3 {
                pointer.release();
            }
        }
        if let Some(keyboard) = self.keyboard.take()
            && keyboard.version() >= 3
        {
            keyboard.release();
        }
        self.cursor.viewport.destroy();
        self.cursor.surface.destroy();
        if let Some(buffer) = self.cursor.buffer.take() {
            buffer.destroy();
        }
        let _ = self.connection.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            state.capabilities = Some(capabilities);
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Modifiers { mods_locked, .. } = event {
            state.locked = Some(mods_locked);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial, surface, ..
            } => state.entered = (surface.id().protocol_id() == state.surface).then_some(serial),
            wl_pointer::Event::Leave { .. } => state.entered = None,
            _ => {}
        }
    }
}

impl Dispatch<inhibitor::ZwpKeyboardShortcutsInhibitorV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &inhibitor::ZwpKeyboardShortcutsInhibitorV1,
        event: inhibitor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.inhibiting = matches!(event, inhibitor::Event::Active);
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wp_viewporter::WpViewporter);
delegate_noop!(State: ignore wp_viewport::WpViewport);
delegate_noop!(State: ignore shape_manager::WpCursorShapeManagerV1);
delegate_noop!(State: ignore shape_device::WpCursorShapeDeviceV1);
delegate_noop!(State: ignore inhibit_manager::ZwpKeyboardShortcutsInhibitManagerV1);

/// Whether Scroll Lock is on, which keymaps give no modifier: its light says.
pub fn scroll_lock() -> bool {
    let Ok(lights) = std::fs::read_dir("/sys/class/leds") else {
        return false;
    };
    lights.flatten().any(|light| {
        light
            .file_name()
            .to_string_lossy()
            .ends_with("::scrolllock")
            && std::fs::read_to_string(light.path().join("brightness"))
                .is_ok_and(|on| on.trim() != "0")
    })
}
