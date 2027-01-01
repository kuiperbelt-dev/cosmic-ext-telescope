//! What a computer offers, from the first answer on the two usual ports. No name and nothing the
//! person typed is sent.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::address::{Address, Protocol};
use crate::computers::Kind;

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub resolve: Duration,
    pub connect: Duration,
    /// For the answer, once connected.
    pub answer: Duration,
    /// How long a port that was typed may take to speak first, as VNC does, before RDP is asked.
    pub greeting: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            resolve: Duration::from_secs(5),
            connect: Duration::from_millis(1500),
            answer: Duration::from_millis(2000),
            greeting: Duration::from_millis(700),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// The way to use.
    One {
        protocol: Protocol,
        port: u16,
        /// Apple's screen sharing.
        apple: bool,
    },
    /// Both answer: ask.
    Two {
        rdp: u16,
        vnc: u16,
        apple: bool,
    },
    /// The computer is there, but shares no screen.
    NoSharing,
    NoAnswer,
    NotFound,
}

impl Offer {
    /// A guess for the card. What is found nearby knows better about RDP, see [`crate::nearby`].
    pub fn kind(self) -> Kind {
        match self {
            Offer::One { apple: true, .. } | Offer::Two { apple: true, .. } => Kind::Mac,
            Offer::One {
                protocol: Protocol::Rdp,
                ..
            }
            | Offer::Two { .. } => Kind::Windows,
            _ => Kind::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Rdp,
    Vnc {
        apple: bool,
    },
    /// Connected or refused, without a screen to share.
    There,
    Nothing,
}

pub fn look(address: &Address, timeouts: Timeouts) -> Offer {
    let ports: Vec<(u16, Option<Protocol>, bool)> = match (address.port, address.protocol) {
        (Some(port), protocol) => vec![(port, protocol, true)],
        (None, Some(protocol)) => vec![(protocol.default_port(), Some(protocol), false)],
        (None, None) => [Protocol::Rdp, Protocol::Vnc]
            .map(|p| (p.default_port(), Some(p), false))
            .to_vec(),
    };
    let Some(hosts) = resolve(&address.host, timeouts.resolve) else {
        return Offer::NotFound;
    };

    let answers: Vec<(u16, Answer)> = thread::scope(|scope| {
        let tries: Vec<_> = ports
            .iter()
            .flat_map(|&port| hosts.iter().map(move |&host| (port, host)))
            .map(|((port, protocol, typed), mut host)| {
                host.set_port(port);
                scope.spawn(move || (port, ask(host, protocol, typed, timeouts)))
            })
            .collect();
        tries.into_iter().filter_map(|t| t.join().ok()).collect()
    });

    let rdp = answers.iter().find(|(_, a)| *a == Answer::Rdp);
    let vnc = answers.iter().find_map(|&(port, a)| match a {
        Answer::Vnc { apple } => Some((port, apple)),
        _ => None,
    });
    match (rdp, vnc) {
        (Some(&(rdp, _)), Some((vnc, apple))) => Offer::Two { rdp, vnc, apple },
        (Some(&(port, _)), None) => Offer::One {
            protocol: Protocol::Rdp,
            port,
            apple: false,
        },
        (None, Some((port, apple))) => Offer::One {
            protocol: Protocol::Vnc,
            port,
            apple,
        },
        (None, None) if answers.iter().any(|(_, a)| *a == Answer::There) => Offer::NoSharing,
        (None, None) => Offer::NoAnswer,
    }
}

/// The addresses of a name, with port 0.
pub(crate) fn resolve(host: &str, timeout: Duration) -> Option<Vec<SocketAddr>> {
    let (send, receive) = mpsc::channel();
    let host = host.to_owned();
    // The system's lookup has no time limit of its own.
    thread::spawn(move || {
        let found = telescope_session::net::addresses(&host, 0);
        let _ = send.send(found.map(|a| a.take(8).collect::<Vec<_>>()));
    });
    let found = receive.recv_timeout(timeout).ok()?.ok()?;
    Some(found).filter(|f| !f.is_empty())
}

/// An X.224 connection request that offers TLS and network level authentication, with no name in it.
const RDP_REQUEST: [u8; 19] = [
    3, 0, 0, 19, 14, 0xE0, 0, 0, 0, 0, 0, 1, 0, 8, 0, 0x0B, 0, 0, 0,
];

fn ask(to: SocketAddr, protocol: Option<Protocol>, typed: bool, timeouts: Timeouts) -> Answer {
    let mut stream = match TcpStream::connect_timeout(&to, timeouts.connect) {
        Ok(stream) => stream,
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => return Answer::There,
        Err(_) => return Answer::Nothing,
    };
    let mut answer = [0u8; 12];
    let mut got = 0;
    // A VNC server speaks first; an RDP server waits to be asked.
    if protocol != Some(Protocol::Rdp) {
        let wait = match (protocol, typed) {
            (None, true) => timeouts.greeting,
            _ => timeouts.answer,
        };
        got = read_within(&mut stream, &mut answer, wait);
    }
    if got == 0 && protocol != Some(Protocol::Vnc) {
        if stream.write_all(&RDP_REQUEST).is_err() {
            return Answer::There;
        }
        got = read_within(&mut stream, &mut answer[..6], timeouts.answer);
    }
    recognize(&answer[..got])
}

/// Whether RDP answers there. Nothing but the first request is sent.
pub(crate) fn speaks_rdp(to: SocketAddr, timeouts: Timeouts) -> bool {
    ask(to, Some(Protocol::Rdp), false, timeouts) == Answer::Rdp
}

fn recognize(answer: &[u8]) -> Answer {
    if answer.len() == 12 && answer.starts_with(b"RFB ") {
        // Apple's screen sharing calls itself version 3.889.
        Answer::Vnc {
            apple: &answer[4..11] == b"003.889",
        }
    } else if answer.len() >= 6 && answer.starts_with(&[3, 0]) && answer[5] & 0xF0 == 0xD0 {
        Answer::Rdp
    } else {
        Answer::There
    }
}

/// Fills as much of `into` as arrives in time.
fn read_within(stream: &mut TcpStream, into: &mut [u8], within: Duration) -> usize {
    let until = Instant::now() + within;
    let mut got = 0;
    while got < into.len() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match stream.read(&mut into[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    got
}
