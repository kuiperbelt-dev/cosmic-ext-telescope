//! The saved computers, as they are written to the settings file.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::address::{Address, Protocol};
use crate::wake::HardwareAddress;

/// The version of the file this code writes.
pub const VERSION: u32 = 1;

/// Names one saved computer, its password and its picture. Random, so that it is never used twice.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Id(String);

impl Id {
    pub fn new() -> std::io::Result<Id> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(Id(bytes.iter().map(|b| format!("{b:02x}")).collect()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Ids are used as file names.
    pub(crate) fn is_valid(&self) -> bool {
        self.0.len() == 32 && self.0.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Unknown,
    Windows,
    Mac,
    Linux,
}

/// How to connect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Way {
    #[default]
    Automatic,
    Rdp,
    Vnc,
}

impl Way {
    pub fn protocol(self) -> Option<Protocol> {
        match self {
            Way::Automatic => None,
            Way::Rdp => Some(Protocol::Rdp),
            Way::Vnc => Some(Protocol::Vnc),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Size {
    #[default]
    MatchWindow,
    Fixed {
        width: u32,
        height: u32,
    },
}

/// Where Super, Alt+Tab and the like go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shortcuts {
    StayHere,
    GoThere,
    #[default]
    GoThereInFullScreen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sound {
    #[default]
    PlayHere,
    PlayThere,
    Off,
}

/// What one computer's settings screen holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub full_screen: bool,
    pub size: Size,
    pub shortcuts: Shortcuts,
    pub sound: Sound,
    pub clipboard: bool,
    pub folder: Option<PathBuf>,
    pub save_data: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            full_screen: false,
            size: Size::default(),
            shortcuts: Shortcuts::default(),
            sound: Sound::default(),
            clipboard: true,
            folder: None,
            save_data: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub id: Id,
    pub name: String,
    /// A name or IP address, without port or brackets.
    pub address: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub way: Way,
    /// What the last good connection used.
    #[serde(default)]
    pub last_protocol: Option<Protocol>,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub hardware: Option<HardwareAddress>,
    /// Seconds since 1970.
    #[serde(default)]
    pub last_seen: Option<u64>,
    /// Width and height its window had when it was last closed.
    #[serde(default)]
    pub window: Option<(u32, u32)>,
    /// The trusted certificate. Changed only by [`Computers::trust`].
    #[serde(default)]
    fingerprint: Option<String>,
    /// The one for VNC, which is another service with a certificate of its own.
    #[serde(default)]
    vnc_fingerprint: Option<String>,
    /// The person said that a connection to this computer may be unencrypted. Dropped when the
    /// address changes.
    #[serde(default)]
    pub unencrypted_ok: bool,
    /// The same for a computer that encrypts, but has no certificate to tell it by.
    #[serde(default)]
    pub unverified_ok: bool,
    /// A Mac's fast mode, which is encrypted: true once it has worked, false once the person
    /// went on without it. Dropped when the address changes.
    #[serde(default)]
    pub mac_fast: Option<bool>,
}

impl Computer {
    pub fn new(name: impl Into<String>, address: &Address) -> std::io::Result<Computer> {
        Ok(Computer {
            id: Id::new()?,
            name: name.into(),
            address: address.host.clone(),
            port: address.port,
            kind: Kind::default(),
            way: match address.protocol {
                Some(Protocol::Rdp) => Way::Rdp,
                Some(Protocol::Vnc) => Way::Vnc,
                None => Way::Automatic,
            },
            last_protocol: None,
            user: String::new(),
            domain: None,
            settings: Settings::default(),
            hardware: None,
            last_seen: None,
            window: None,
            fingerprint: None,
            vnc_fingerprint: None,
            unencrypted_ok: false,
            unverified_ok: false,
            mac_fast: None,
        })
    }

    /// Where to connect, and with what if the person chose.
    pub fn target(&self) -> Address {
        Address {
            host: self.address.clone(),
            port: self.port,
            protocol: self.way.protocol(),
        }
    }

    /// The certificate trusted for one way of connecting.
    pub fn fingerprint(&self, protocol: Protocol) -> Option<&str> {
        match protocol {
            Protocol::Rdp => self.fingerprint.as_deref(),
            Protocol::Vnc => self.vnc_fingerprint.as_deref(),
        }
    }

    /// How a certificate compares with the trusted one.
    pub fn check(&self, protocol: Protocol, fingerprint: &str) -> Trust {
        match self.fingerprint(protocol) {
            None => Trust::First,
            Some(old) if old == fingerprint => Trust::Same,
            Some(old) => Trust::Changed {
                old: old.to_owned(),
                new: fingerprint.to_owned(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Nothing is trusted yet: ask.
    First,
    Same,
    /// Ask, with Cancel as the default.
    Changed {
        old: String,
        new: String,
    },
}

/// Everything in the settings file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computers {
    pub(crate) version: u32,
    #[serde(default = "yes")]
    pub show_nearby: bool,
    /// Changed only by [`crate::Store::keep_pictures`], which removes them.
    #[serde(default = "yes")]
    pub(crate) keep_pictures: bool,
    #[serde(default)]
    pub(crate) list: Vec<Computer>,
    /// Where a file that could not be read was moved to, for the window to say so.
    #[serde(skip)]
    pub set_aside: Option<PathBuf>,
}

fn yes() -> bool {
    true
}

impl Default for Computers {
    fn default() -> Self {
        Computers {
            version: VERSION,
            show_nearby: true,
            keep_pictures: true,
            list: Vec::new(),
            set_aside: None,
        }
    }
}

impl Computers {
    pub fn list(&self) -> &[Computer] {
        &self.list
    }

    pub fn keeps_pictures(&self) -> bool {
        self.keep_pictures
    }

    pub fn get(&self, id: &Id) -> Option<&Computer> {
        self.list.iter().find(|c| c.id == *id)
    }

    /// Adds a computer. One with the same id stays as it is.
    pub fn add(&mut self, computer: Computer) {
        if self.get(&computer.id).is_none() {
            self.list.push(computer);
        }
    }

    /// Changes a computer. Its id and trusted certificates stay, whatever `change` does.
    pub fn edit(&mut self, id: &Id, change: impl FnOnce(&mut Computer)) -> bool {
        let Some(computer) = self.list.iter_mut().find(|c| c.id == *id) else {
            return false;
        };
        let fingerprint = computer.fingerprint.clone();
        let vnc_fingerprint = computer.vnc_fingerprint.clone();
        let at = (computer.address.clone(), computer.port);
        change(computer);
        computer.fingerprint = fingerprint;
        computer.vnc_fingerprint = vnc_fingerprint;
        if at != (computer.address.clone(), computer.port) {
            computer.unencrypted_ok = false;
            computer.unverified_ok = false;
            computer.mac_fast = None;
        }
        computer.id = id.clone();
        true
    }

    /// Trusts a certificate after the person said yes. `replacing` is the one the question showed as
    /// trusted until now, or `None` for a first connection. When something else is trusted by now,
    /// nothing changes and the answer is false.
    pub fn trust(
        &mut self,
        id: &Id,
        protocol: Protocol,
        fingerprint: &str,
        replacing: Option<&str>,
    ) -> bool {
        let Some(computer) = self.list.iter_mut().find(|c| c.id == *id) else {
            return false;
        };
        let now = computer.fingerprint(protocol);
        if now != replacing && now != Some(fingerprint) {
            return false;
        }
        let kept = match protocol {
            Protocol::Rdp => &mut computer.fingerprint,
            Protocol::Vnc => &mut computer.vnc_fingerprint,
        };
        *kept = Some(fingerprint.to_owned());
        true
    }
}
