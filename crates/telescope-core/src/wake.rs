//! Waking a sleeping computer with a magic packet, and reading the address it needs.

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::process::Command;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// A network card's address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HardwareAddress([u8; 6]);

impl FromStr for HardwareAddress {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut parts = text.trim().split([':', '-']);
        let mut bytes = [0; 6];
        for byte in &mut bytes {
            let part = parts.next().filter(|p| p.len() == 2).ok_or(())?;
            *byte = u8::from_str_radix(part, 16).map_err(|_| ())?;
        }
        match parts.next() {
            None if bytes != [0; 6] => Ok(HardwareAddress(bytes)),
            _ => Err(()),
        }
    }
}

impl TryFrom<String> for HardwareAddress {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse().map_err(|()| "not a hardware address")
    }
}

impl From<HardwareAddress> for String {
    fn from(address: HardwareAddress) -> String {
        address.to_string()
    }
}

impl fmt::Display for HardwareAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

pub fn magic_packet(to: HardwareAddress) -> [u8; 102] {
    let mut packet = [0xFF; 102];
    for copy in packet[6..].chunks_exact_mut(6) {
        copy.copy_from_slice(&to.0);
    }
    packet
}

/// Sends the magic packet to everyone on each network this computer is on.
pub fn wake(address: HardwareAddress) -> io::Result<()> {
    let mut targets = vec![IpAddr::V4(Ipv4Addr::BROADCAST)];
    for interface in if_addrs::get_if_addrs()? {
        if let if_addrs::IfAddr::V4(v4) = interface.addr
            && let Some(broadcast) = v4.broadcast
        {
            targets.push(broadcast.into());
        }
    }
    let targets: Vec<_> = targets.into_iter().map(|t| SocketAddr::new(t, 9)).collect();
    send(address, &targets)
}

/// Sends the magic packet to these IPv4 addresses. Succeeds when it went to one of them.
pub fn send(address: HardwareAddress, targets: &[SocketAddr]) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    let packet = magic_packet(address);
    let mut outcome = Err(io::Error::other("nowhere to send"));
    for target in targets {
        match socket.send_to(&packet, target) {
            Ok(_) => outcome = Ok(()),
            Err(e) if outcome.is_err() => outcome = Err(e),
            Err(_) => {}
        }
    }
    outcome
}

/// The hardware address of a computer on the same network, from the system's table of neighbors. Call
/// it right after a connection. `None` for one behind a router or a VPN.
pub fn hardware_address(host: &str) -> Option<HardwareAddress> {
    let hosts = crate::probe::resolve(host, Duration::from_secs(5))?;
    hosts.iter().find_map(|host| {
        let output = Command::new("ip")
            .args(["neighbor", "show", "to"])
            .arg(host.ip().to_string())
            .output()
            .ok()?;
        neighbor(&String::from_utf8_lossy(&output.stdout))
    })
}

/// The address in `ip neighbor show`, as in `192.0.2.7 dev eth0 lladdr 02:00:00:00:00:07 REACHABLE`.
fn neighbor(table: &str) -> Option<HardwareAddress> {
    table.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        words.find(|&w| w == "lladdr")?;
        words.next()?.parse().ok()
    })
}
