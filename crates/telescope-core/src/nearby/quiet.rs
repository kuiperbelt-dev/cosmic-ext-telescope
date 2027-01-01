//! Computers that accept Remote Desktop without announcing it, as Windows does: every address of a
//! small private network is asked once on the usual port.

use std::ffi::CStr;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use if_addrs::{IfAddr, Ifv4Addr};

use super::{QUIET, Shared, Sighting, found, searched};
use crate::address::Protocol;
use crate::probe::{self, Timeouts};

/// The smallest prefix that is searched: 254 computers, as in a home.
const SMALLEST_PREFIX: u8 = 24;
/// Addresses asked at the same time.
const AT_ONCE: usize = 32;
const TIMEOUTS: Timeouts = Timeouts {
    resolve: Duration::from_secs(2),
    connect: Duration::from_millis(800),
    answer: Duration::from_millis(1500),
    greeting: Duration::ZERO,
};

pub struct Search {
    stop: Arc<AtomicBool>,
}

/// No further address is asked.
impl Drop for Search {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Search {
    pub fn start(shared: Shared) -> Search {
        let stop = Arc::new(AtomicBool::new(false));
        let addresses: Arc<[Ipv4Addr]> = addresses().into();
        let next = Arc::new(AtomicUsize::new(0));
        let threads = AT_ONCE.min(addresses.len());
        if threads == 0 {
            searched(&shared);
        }
        let busy = Arc::new(AtomicUsize::new(threads));
        for _ in 0..threads {
            let (stop, addresses, next) = (stop.clone(), addresses.clone(), next.clone());
            let busy = busy.clone();
            let shared = shared.clone();
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed)
                    && let Some(&address) = addresses.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    let to = SocketAddr::new(address.into(), Protocol::Rdp.default_port());
                    if !probe::speaks_rdp(to, TIMEOUTS) {
                        continue;
                    }
                    let sighting = sighting(address);
                    if !stop.load(Ordering::Relaxed) {
                        found(&shared, (QUIET, address.to_string(), 0, 0), sighting);
                    }
                }
                if busy.fetch_sub(1, Ordering::AcqRel) == 1 && !stop.load(Ordering::Relaxed) {
                    searched(&shared);
                }
            });
        }
        Search { stop }
    }
}

/// Everyone else on the small private networks this computer is on.
fn addresses() -> Vec<Ipv4Addr> {
    let mut all: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.is_oper_up() && !i.is_p2p())
        .filter_map(|i| match i.addr {
            IfAddr::V4(v4) => Some(others(&v4)),
            IfAddr::V6(_) => None,
        })
        .flatten()
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

fn others(own: &Ifv4Addr) -> Vec<Ipv4Addr> {
    if !own.ip.is_private() || own.prefixlen < SMALLEST_PREFIX {
        return Vec::new();
    }
    let mask = own.netmask.to_bits();
    let (first, last) = (own.ip.to_bits() & mask, own.ip.to_bits() | !mask);
    (first + 1..last)
        .map(Ipv4Addr::from_bits)
        .filter(|a| *a != own.ip)
        .collect()
}

fn sighting(address: Ipv4Addr) -> Sighting {
    // A name is used only when it leads back to the same computer.
    let host = name_of(address).filter(|name| {
        probe::resolve(name, TIMEOUTS.resolve)
            .is_some_and(|all| all.iter().any(|a| a.ip() == IpAddr::V4(address)))
    });
    let host = host.unwrap_or_else(|| address.to_string());
    let name = match host.parse::<IpAddr>() {
        Ok(_) => host.clone(),
        Err(_) => host.split('.').next().unwrap_or(&host).to_owned(),
    };
    Sighting {
        service: QUIET,
        name,
        host,
        address: vec![address.into()],
        port: Protocol::Rdp.default_port(),
        model: None,
    }
}

/// The name the network has for an address.
fn name_of(address: Ipv4Addr) -> Option<String> {
    // SAFETY: all zeros is a valid `sockaddr_in`.
    let mut to: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    to.sin_family = libc::AF_INET as libc::sa_family_t;
    to.sin_addr.s_addr = u32::from_ne_bytes(address.octets());
    let mut name = [0u8; 1025];
    // SAFETY: both pointers are valid for the lengths given with them.
    let result = unsafe {
        libc::getnameinfo(
            (&raw const to).cast(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
            name.as_mut_ptr().cast(),
            name.len() as libc::socklen_t,
            std::ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    if result != 0 {
        return None;
    }
    let name = CStr::from_bytes_until_nul(&name).ok()?.to_str().ok()?;
    let name = name.trim_end_matches('.');
    (!name.is_empty()).then(|| name.to_owned())
}
