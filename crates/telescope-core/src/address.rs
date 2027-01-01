//! An address as a person types it.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

/// A protocol a computer can be reached with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    Rdp,
    Vnc,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Rdp => 3389,
            Protocol::Vnc => 5900,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// A name, or an IP address without brackets.
    pub host: String,
    pub port: Option<u16>,
    /// Given with `rdp://` or `vnc://`.
    pub protocol: Option<Protocol>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressError {
    Empty,
    /// Something other than `rdp://` or `vnc://`.
    Scheme,
    /// The port is not a number from 1 to 65535.
    Port,
    /// Not a name or an IP address.
    Host,
}

impl Address {
    pub fn parse(typed: &str) -> Result<Address, AddressError> {
        let mut rest = typed.trim();
        let mut protocol = None;
        if let Some((scheme, after)) = rest.split_once("://") {
            protocol = Some(match scheme.to_ascii_lowercase().as_str() {
                "rdp" => Protocol::Rdp,
                "vnc" => Protocol::Vnc,
                _ => return Err(AddressError::Scheme),
            });
            rest = after.strip_suffix('/').unwrap_or(after);
        }
        if rest.is_empty() {
            return Err(AddressError::Empty);
        }
        let (host, port) = if let Some(bracketed) = rest.strip_prefix('[') {
            let (host, after) = bracketed.split_once(']').ok_or(AddressError::Host)?;
            if !is_ipv6(host) {
                return Err(AddressError::Host);
            }
            let port = match after {
                "" => None,
                _ => Some(after.strip_prefix(':').ok_or(AddressError::Host)?),
            };
            (host, port)
        } else if rest.matches(':').count() > 1 {
            // An IPv6 address without brackets has no port.
            if !is_ipv6(rest) {
                return Err(AddressError::Host);
            }
            (rest, None)
        } else {
            let (host, port) = match rest.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (rest, None),
            };
            if !is_name_or_ipv4(host) {
                return Err(AddressError::Host);
            }
            (host, port)
        };
        let port = match port {
            None => None,
            Some(text) => Some(port_number(text).ok_or(AddressError::Port)?),
        };
        Ok(Address {
            host: host.to_owned(),
            port,
            protocol,
        })
    }
}

fn port_number(text: &str) -> Option<u16> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&port| port != 0)
}

/// With or without a zone, as in `fe80::1%eth0`.
fn is_ipv6(host: &str) -> bool {
    let (address, zone) = match host.split_once('%') {
        Some((address, zone)) => (address, Some(zone)),
        None => (host, None),
    };
    address.parse::<Ipv6Addr>().is_ok()
        && zone.is_none_or(|z| !z.is_empty() && z.chars().all(is_name_char))
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.')
}

fn is_name_or_ipv4(host: &str) -> bool {
    if host.is_empty() || host.starts_with(['-', '.']) || !host.chars().all(is_name_char) {
        return false;
    }
    // Digits and dots alone are meant as an IPv4 address.
    let numeric = host.chars().all(|c| c.is_ascii_digit() || c == '.');
    !numeric || host.parse::<Ipv4Addr>().is_ok()
}

/// As it can be typed again.
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.protocol {
            Some(Protocol::Rdp) => f.write_str("rdp://")?,
            Some(Protocol::Vnc) => f.write_str("vnc://")?,
            None => {}
        }
        match self.port {
            Some(port) if self.host.contains(':') => write!(f, "[{}]:{port}", self.host),
            Some(port) => write!(f, "{}:{port}", self.host),
            None => f.write_str(&self.host),
        }
    }
}
