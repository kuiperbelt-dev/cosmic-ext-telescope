//! What is on the clipboard here: text and PNG pictures.
//!
//! The toolkit reads the clipboard on the window thread and waits for as long as the program that
//! owns it takes. This listens on the toolkit's Wayland connection instead, so that a session
//! learns when something new is there and reads it on a thread of its own.

use cosmic::iced::Task;
use cosmic::iced::window::raw_window_handle::RawDisplayHandle;
use cosmic::iced::window::{self, raw_window_handle::HasDisplayHandle};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::fs::File;
use std::io::Read as _;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, Mutex, PoisonError};
use telescope_session::Copied;
use wayland_backend::client::Backend;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_data_device, wl_data_device_manager, wl_data_offer, wl_registry, wl_seat,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};

const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const PNG: &str = "image/png";
/// Password managers mark what must not be kept or passed on with this type.
const SECRET: &str = "x-kde-passwordManagerHint";
const MOST: u64 = 64 * 1024 * 1024;
/// A program that says nothing for this long has hung.
const PATIENCE: Timespec = Timespec {
    tv_sec: 5,
    tv_nsec: 0,
};

/// What of an offer to take.
#[derive(Debug, PartialEq, Eq)]
enum Pick {
    Secret,
    Text(&'static str),
    Picture,
    Nothing,
}

fn pick(offered: &[String]) -> Pick {
    let has = |mime: &str| offered.iter().any(|m| m == mime);
    if has(SECRET) {
        Pick::Secret
    } else if let Some(mime) = TEXT.into_iter().find(|m| has(m)) {
        Pick::Text(mime)
    } else if has(PNG) {
        Pick::Picture
    } else {
        Pick::Nothing
    }
}

/// What a new look at the clipboard found.
pub enum Found {
    /// Nothing that may be passed on: it is empty, a secret, or of another kind.
    Nothing,
    Something(Pending),
}

/// Contents on their way from the program that owns them.
pub struct Pending {
    pipe: OwnedFd,
    picture: bool,
}

impl Pending {
    /// Waits for the contents; not for the window thread.
    pub fn read(self) -> Option<Copied> {
        let mut file = File::from(self.pipe);
        let mut bytes = Vec::new();
        let mut part = [0; 65536];
        loop {
            let mut wait = [PollFd::from_borrowed_fd(file.as_fd(), PollFlags::IN)];
            if poll(&mut wait, Some(&PATIENCE)).ok()? == 0 {
                return None;
            }
            match file.read(&mut part).ok()? {
                0 => break,
                n => bytes.extend_from_slice(&part[..n]),
            }
            if bytes.len() as u64 > MOST {
                return None;
            }
        }
        if self.picture {
            Some(Copied::Picture(bytes))
        } else {
            String::from_utf8(bytes).ok().map(Copied::Text)
        }
    }
}

#[derive(Default)]
struct Seen {
    selection: Option<wl_data_offer::WlDataOffer>,
    /// Counts what the compositor told; 0 before it told anything.
    change: u64,
    dragged: Option<wl_data_offer::WlDataOffer>,
}

/// The types an offer can be had in.
#[derive(Default)]
struct Types(Mutex<Vec<String>>);

struct Watch {
    connection: Connection,
    queue: EventQueue<Seen>,
    seen: Seen,
    device: wl_data_device::WlDataDevice,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.device.version() >= 2 {
            self.device.release();
        }
        let _ = self.connection.flush();
    }
}

fn watch<W: HasDisplayHandle + ?Sized>(window: &W) -> Option<Watch> {
    let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: the pointer is the toolkit's live connection, which outlives the app's state.
    let connection = Connection::from_backend(unsafe {
        Backend::from_foreign_display(display.display.as_ptr().cast())
    });
    let (globals, mut queue) = registry_queue_init::<Seen>(&connection).ok()?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=5, ()).ok()?;
    let manager: wl_data_device_manager::WlDataDeviceManager = globals.bind(&qh, 1..=3, ()).ok()?;
    let device = manager.get_data_device(&seat, &qh, ());
    let mut seen = Seen::default();
    queue.roundtrip(&mut seen).ok()?;
    Some(Watch {
        connection,
        queue,
        seen,
        device,
    })
}

/// The app's one watch over the clipboard. It hears what every window of the app is told.
#[derive(Clone, Default)]
pub struct Clipboard(Arc<Mutex<Option<Watch>>>);

impl Clipboard {
    /// Starts listening on the connection of the window `id`, unless it already does.
    pub fn attach<T: Send + 'static>(&self, id: window::Id) -> Task<T> {
        let shared = self.0.clone();
        window::run(id, move |window| {
            let mut held = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if held.is_none() {
                *held = watch(window);
            }
        })
        .discard()
    }

    /// What is there, if it is not what `last` already saw. Call it while a window of the app has
    /// the keyboard.
    pub fn newer(&self, last: &mut u64) -> Option<Found> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let watch = held.as_mut()?;
        let _ = watch.queue.dispatch_pending(&mut watch.seen);
        if watch.seen.change == *last {
            return None;
        }
        *last = watch.seen.change;
        let Some(offer) = &watch.seen.selection else {
            return Some(Found::Nothing);
        };
        let types = offer.data::<Types>()?;
        let picked = pick(&types.0.lock().unwrap_or_else(PoisonError::into_inner));
        let (mime, picture) = match picked {
            Pick::Text(mime) => (mime, false),
            Pick::Picture => (PNG, true),
            Pick::Secret | Pick::Nothing => return Some(Found::Nothing),
        };
        let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).ok()?;
        offer.receive(mime.to_owned(), write.as_fd());
        watch.connection.flush().ok()?;
        Some(Found::Something(Pending {
            pipe: read,
            picture,
        }))
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Seen {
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

impl Dispatch<wl_data_device::WlDataDevice, ()> for Seen {
    fn event(
        seen: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_data_device::Event;
        match event {
            Event::Selection { id } => {
                if let Some(old) = std::mem::replace(&mut seen.selection, id) {
                    old.destroy();
                }
                seen.change += 1;
            }
            // Something dragged over a window of the app, which this does not take.
            Event::Enter { id, .. } => seen.dragged = id,
            Event::Leave | Event::Drop => {
                if let Some(offer) = seen.dragged.take() {
                    offer.destroy();
                }
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(Seen, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, Types::default()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, Types> for Seen {
    fn event(
        _: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        types: &Types,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            let mut types = types.0.lock().unwrap_or_else(PoisonError::into_inner);
            types.push(mime_type);
        }
    }
}

delegate_noop!(Seen: ignore wl_seat::WlSeat);
delegate_noop!(Seen: ignore wl_data_device_manager::WlDataDeviceManager);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_managers_secret_is_never_taken() {
        let offered = ["text/plain", "x-kde-passwordManagerHint"].map(String::from);
        assert_eq!(pick(&offered), Pick::Secret);
        assert_eq!(pick(&offered[..1]), Pick::Text("text/plain"));
    }
}
