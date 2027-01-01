//! What the window reaches outside itself: the settings file, the keyring, the network and the session. Everything
//! here blocks or starts a thread, so the window calls it away from the thread that draws.

use std::any::Any;
use std::io;
use std::sync::Arc;

use telescope_core::nearby::{Browser, Found};
use telescope_core::probe::{Offer, Timeouts, look};
use telescope_core::secrets::{Keyring, KeyringError, Password};
use telescope_core::wake::{HardwareAddress, hardware_address, wake};
use telescope_core::{Address, Id, Protocol, Store};
use telescope_session::{Desktop, Event, Login, Session};

use crate::remote;

pub trait Backend: Send + Sync {
    fn look(&self, address: &Address) -> Offer;
    /// The password kept for one way of connecting, or for any.
    fn password(
        &self,
        id: &Id,
        protocol: Option<Protocol>,
    ) -> Result<Option<Password>, KeyringError>;
    fn save_password(
        &self,
        id: &Id,
        protocol: Protocol,
        label: &str,
        password: &Password,
    ) -> Result<(), KeyringError>;
    /// Forgets the password for one way of connecting, or all.
    fn forget_password(&self, id: &Id, protocol: Option<Protocol>) -> Result<(), KeyringError>;
    fn wake(&self, address: HardwareAddress) -> io::Result<()>;
    fn hardware_address(&self, host: &str) -> Option<HardwareAddress>;
    /// Looks for computers nearby until what it gives back is dropped.
    fn browse(&self, found: Box<dyn FnMut(Found) + Send>) -> Option<Box<dyn Any + Send>>;
    fn start(
        &self,
        protocol: Protocol,
        target: remote::Target,
        login: Login,
        desktop: Desktop,
        events: Box<dyn FnMut(Event) + Send>,
    ) -> Session;
    /// The fast way to a Mac: `None` where its decoder is not installed, else whether its sound
    /// can be played.
    fn fast_mac(&self) -> Option<bool> {
        None
    }
}

struct Real(Keyring);

impl Backend for Real {
    fn look(&self, address: &Address) -> Offer {
        look(address, Timeouts::default())
    }

    fn password(
        &self,
        id: &Id,
        protocol: Option<Protocol>,
    ) -> Result<Option<Password>, KeyringError> {
        self.0.read(id, protocol)
    }

    fn save_password(
        &self,
        id: &Id,
        protocol: Protocol,
        label: &str,
        password: &Password,
    ) -> Result<(), KeyringError> {
        self.0.save(id, protocol, label, password)
    }

    fn forget_password(&self, id: &Id, protocol: Option<Protocol>) -> Result<(), KeyringError> {
        self.0.forget(id, protocol)
    }

    fn wake(&self, address: HardwareAddress) -> io::Result<()> {
        wake(address)
    }

    fn hardware_address(&self, host: &str) -> Option<HardwareAddress> {
        hardware_address(host)
    }

    fn browse(&self, found: Box<dyn FnMut(Found) + Send>) -> Option<Box<dyn Any + Send>> {
        Some(Box::new(Browser::start(found)))
    }

    fn start(
        &self,
        protocol: Protocol,
        target: remote::Target,
        login: Login,
        desktop: Desktop,
        events: Box<dyn FnMut(Event) + Send>,
    ) -> Session {
        remote::start(protocol, target, login, desktop, events)
    }

    fn fast_mac(&self) -> Option<bool> {
        match telescope_mac::available() {
            Ok(()) => Some(telescope_mac::sound_available().is_ok()),
            Err(why) => {
                cosmic_ext_log::info!("mac-fast-unavailable", "No fast mode for Macs: {why}");
                None
            }
        }
    }
}

#[derive(Clone)]
pub struct World {
    pub store: Store,
    pub backend: Arc<dyn Backend>,
    /// The state of the window to open with made-up data, `""` for none in particular.
    pub demo: Option<String>,
}

impl World {
    pub fn real() -> io::Result<World> {
        Ok(World {
            store: Store::user().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?,
            backend: Arc::new(Real(Keyring::new())),
            demo: None,
        })
    }

    #[cfg(debug_assertions)]
    pub fn demo(state: &str) -> io::Result<World> {
        crate::demo::world(state)
    }
}

impl cosmic::app::CosmicFlags for World {
    type SubCommand = String;
    type Args = Vec<String>;
}
