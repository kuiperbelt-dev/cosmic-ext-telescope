//! Passwords, in the Secret Service. Every call can wait for the person to unlock the keyring.

use std::collections::HashMap;
use std::fmt;

use secret_service::blocking::{Item, SecretService};
use secret_service::{EncryptionType, Error as ServiceError};
use zeroize::Zeroizing;

use crate::address::Protocol;
use crate::computers::Id;

/// The application's id in the keyring.
const APPLICATION: &str = "dev.kuiperbelt.Telescope";

#[derive(Clone, PartialEq, Eq)]
pub struct Password(Zeroizing<String>);

impl Password {
    pub fn new(text: impl Into<String>) -> Password {
        Password(Zeroizing::new(text.into()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password")
    }
}

/// Why the keyring did not answer. None of these means that no password is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyringError {
    /// Locked, and it could not be unlocked.
    Locked,
    /// No Secret Service is running.
    NoService,
    /// The person closed the question to unlock.
    Dismissed,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct Keyring {
    /// Another bus than the session's.
    bus: Option<String>,
    /// Sends secrets over the bus in the clear.
    plain: bool,
}

impl Keyring {
    /// The keyring on the session bus.
    pub fn new() -> Keyring {
        Keyring::default()
    }

    /// The keyring on the bus at `address`. `plain` is for a test's stand-in only.
    pub fn on_bus(address: impl Into<String>, plain: bool) -> Keyring {
        Keyring {
            bus: Some(address.into()),
            plain,
        }
    }

    /// Saves a computer's password for one way of connecting, in place of the one before. `label` is
    /// what keyring tools show.
    pub fn save(
        &self,
        id: &Id,
        protocol: Protocol,
        label: &str,
        password: &Password,
    ) -> Result<(), KeyringError> {
        let service = self.connect()?;
        let collection = service.get_default_collection().map_err(problem)?;
        if collection.is_locked().map_err(problem)? {
            unlocked(collection.unlock())?;
        }
        collection
            .create_item(
                label,
                attributes(id, Some(protocol)),
                password.expose().as_bytes(),
                true,
                "text/plain",
            )
            .map_err(problem)?;
        Ok(())
    }

    /// The saved password for one way of connecting, or for any, or `None` when there is none.
    pub fn read(
        &self,
        id: &Id,
        protocol: Option<Protocol>,
    ) -> Result<Option<Password>, KeyringError> {
        let service = self.connect()?;
        let Some(item) = items(&service, id, protocol)?.into_iter().next() else {
            return Ok(None);
        };
        let secret = Zeroizing::new(item.get_secret().map_err(problem)?);
        let text = std::str::from_utf8(&secret).map_err(|_| KeyringError::Failed)?;
        Ok(Some(Password::new(text)))
    }

    /// Removes a computer's password for one way of connecting, or all it has.
    pub fn forget(&self, id: &Id, protocol: Option<Protocol>) -> Result<(), KeyringError> {
        let service = self.connect()?;
        for item in items(&service, id, protocol)? {
            item.delete().map_err(problem)?;
        }
        Ok(())
    }

    fn connect(&self) -> Result<SecretService<'static>, KeyringError> {
        let builder = match &self.bus {
            Some(address) => zbus::connection::Builder::address(address.as_str()),
            None => zbus::connection::Builder::session(),
        };
        let connection =
            zruntime::block_on(builder.build()).map_err(|_| KeyringError::NoService)?;
        let encryption = match self.plain {
            true => EncryptionType::Plain,
            false => EncryptionType::Dh,
        };
        SecretService::connect_with_existing(encryption, connection).map_err(problem)
    }
}

/// VNC is another service with a password of its own, which can travel in a form that is easy to
/// guess from; the one for Remote Desktop must never go there.
fn attributes(id: &Id, protocol: Option<Protocol>) -> HashMap<&str, &str> {
    let mut all = HashMap::from([("application", APPLICATION), ("computer", id.as_str())]);
    if let Some(protocol) = protocol {
        let name = match protocol {
            Protocol::Rdp => "rdp",
            Protocol::Vnc => "vnc",
        };
        all.insert("protocol", name);
    }
    all
}

/// A computer's items, unlocked.
fn items<'a>(
    service: &'a SecretService<'a>,
    id: &Id,
    protocol: Option<Protocol>,
) -> Result<Vec<Item<'a>>, KeyringError> {
    let mut found = service
        .search_items(attributes(id, protocol))
        .map_err(problem)?;
    if found.unlocked.is_empty() && found.locked.is_empty() {
        // Some services show nothing of a locked keyring.
        let collection = match service.get_default_collection() {
            Ok(collection) => collection,
            Err(ServiceError::NoResult) => return Ok(Vec::new()),
            Err(e) => return Err(problem(e)),
        };
        if !collection.is_locked().map_err(problem)? {
            return Ok(Vec::new());
        }
        unlocked(collection.unlock())?;
        if collection.is_locked().map_err(problem)? {
            return Err(KeyringError::Locked);
        }
        found = service
            .search_items(attributes(id, protocol))
            .map_err(problem)?;
    }
    for item in &found.locked {
        unlocked(item.unlock())?;
        if item.is_locked().map_err(problem)? {
            return Err(KeyringError::Locked);
        }
    }
    found.unlocked.append(&mut found.locked);
    Ok(found.unlocked)
}

fn unlocked(outcome: Result<(), ServiceError>) -> Result<(), KeyringError> {
    outcome.map_err(|e| match problem(e) {
        KeyringError::Failed => KeyringError::Locked,
        other => other,
    })
}

fn problem(error: ServiceError) -> KeyringError {
    match error {
        ServiceError::Prompt => KeyringError::Dismissed,
        ServiceError::Locked => KeyringError::Locked,
        ServiceError::Unavailable => KeyringError::NoService,
        ServiceError::Zbus(zbus::Error::MethodError(name, ..))
            if name.ends_with(".ServiceUnknown") || name.ends_with(".NameHasNoOwner") =>
        {
            KeyringError::NoService
        }
        ServiceError::Zbus(zbus::Error::FDO(e)) => no_owner(&e),
        ServiceError::ZbusFdo(e) => no_owner(&e),
        _ => KeyringError::Failed,
    }
}

fn no_owner(error: &zbus::fdo::Error) -> KeyringError {
    match error {
        zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_) => {
            KeyringError::NoService
        }
        _ => KeyringError::Failed,
    }
}
