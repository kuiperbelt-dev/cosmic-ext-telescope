//! Computers on this network that share a screen.
//!
//! Most announce it (mDNS): Avahi is asked when it runs, otherwise the app listens itself. Windows
//! announces nothing, so [`quiet`] asks for it.

mod avahi;
mod own;
mod quiet;

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

use crate::computers::Kind;

const RDP: &str = "_rdp._tcp";
const VNC: &str = "_rfb._tcp";
/// What Macs announce besides, to tell them apart.
const COMPANION: &str = "_companion-link._tcp";
const DEVICE: &str = "_device-info._tcp";
/// RDP that answered without an announcement.
const QUIET: &str = "quiet";
const SERVICES: [&str; 4] = [RDP, VNC, COMPANION, DEVICE];

/// The most announcements kept, whatever the network sends.
const MOST: usize = 2000;

/// One computer, however many ways it announces itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nearby {
    pub name: String,
    /// The name to connect to, such as `office.local`.
    pub host: String,
    /// IPv4 first.
    pub addresses: Vec<IpAddr>,
    pub rdp: Option<u16>,
    pub vnc: Option<u16>,
    pub kind: Kind,
}

/// One announcement, as resolved.
#[derive(Clone, Debug)]
struct Sighting {
    service: &'static str,
    name: String,
    host: String,
    address: Vec<IpAddr>,
    port: u16,
    /// The `model` of `_device-info`.
    model: Option<String>,
}

/// What an announcement is known by when it goes away.
type Key = (&'static str, String, i32, i32);

/// What is known now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub computers: Vec<Nearby>,
    /// Addresses are still being asked. Announcements can come at any time after it.
    pub searching: bool,
}

type OnChange = Box<dyn FnMut(Found) + Send>;

struct Collector {
    sightings: HashMap<Key, Sighting>,
    /// This computer's own addresses.
    own: Vec<IpAddr>,
    last: Found,
    on_change: OnChange,
}

type Shared = Arc<Mutex<Collector>>;

fn service(name: &str) -> Option<&'static str> {
    let name = name.trim_end_matches('.').trim_end_matches(".local");
    SERVICES.into_iter().find(|s| *s == name)
}

/// What the network sends is shown to the person: no control characters, no endless names.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(80).collect()
}

fn found(shared: &Shared, key: Key, mut sighting: Sighting) {
    let mut collector = shared.lock().unwrap_or_else(PoisonError::into_inner);
    if collector.sightings.len() >= MOST && !collector.sightings.contains_key(&key) {
        return;
    }
    sighting.name = clean(&sighting.name);
    sighting.host = clean(sighting.host.trim_end_matches('.'));
    collector.sightings.insert(key, sighting);
    collector.changed();
}

fn gone(shared: &Shared, key: &Key) {
    let mut collector = shared.lock().unwrap_or_else(PoisonError::into_inner);
    if collector.sightings.remove(key).is_some() {
        collector.changed();
    }
}

/// Every address was asked.
fn searched(shared: &Shared) {
    let mut collector = shared.lock().unwrap_or_else(PoisonError::into_inner);
    collector.last.searching = false;
    let last = collector.last.clone();
    (collector.on_change)(last);
}

impl Collector {
    fn changed(&mut self) {
        let list = Found {
            computers: merge(self.sightings.values(), &self.own),
            searching: self.last.searching,
        };
        if list != self.last {
            self.last.clone_from(&list);
            (self.on_change)(list);
        }
    }
}

fn is_mac(sighting: &Sighting) -> bool {
    sighting.service == COMPANION
        || sighting.service == DEVICE
            && sighting.model.as_deref().is_some_and(|m| {
                // Samba announces itself as `MacSamba`.
                (m.starts_with("Mac") && m != "MacSamba") || m.starts_with("iMac")
            })
}

/// One entry for each host that shares a screen, sorted by name.
fn merge<'a>(sightings: impl Iterator<Item = &'a Sighting>, own: &[IpAddr]) -> Vec<Nearby> {
    let (quiet, announced): (Vec<_>, Vec<_>) = sightings.partition(|s| s.service == QUIET);
    let mut hosts: BTreeMap<String, Vec<&Sighting>> = BTreeMap::new();
    for sighting in &announced {
        hosts
            .entry(sighting.host.to_lowercase())
            .or_default()
            .push(sighting);
    }
    for sighting in quiet {
        // The announcement of the same screen has the better name.
        let known = |s: &&Sighting| {
            matches!(s.service, RDP | VNC) && s.address.iter().any(|a| sighting.address.contains(a))
        };
        if announced.iter().any(known) {
            continue;
        }
        hosts
            .entry(sighting.host.to_lowercase())
            .or_default()
            .push(sighting);
    }
    let mut list: Vec<Nearby> = hosts
        .into_values()
        .filter_map(|mut seen| {
            // The same entry whatever order the announcements came in.
            seen.sort_by(|a, b| (a.service, &a.name, a.port).cmp(&(b.service, &b.name, b.port)));
            let rdp = seen.iter().find(|s| matches!(s.service, RDP | QUIET));
            let vnc = seen.iter().find(|s| s.service == VNC);
            let first = rdp.or(vnc)?;
            let mut addresses: Vec<IpAddr> = seen
                .iter()
                .flat_map(|s| s.address.iter().copied())
                .collect();
            addresses.sort_by_key(|a| (a.is_ipv6(), *a));
            addresses.dedup();
            let ours = |a: &IpAddr| a.is_loopback() || own.contains(a);
            if !addresses.is_empty() && addresses.iter().all(ours) {
                return None;
            }
            Some(Nearby {
                name: first.name.clone(),
                host: first.host.clone(),
                addresses,
                rdp: rdp.map(|s| s.port),
                vnc: vnc.map(|s| s.port),
                kind: if seen.iter().any(|s| is_mac(s)) {
                    Kind::Mac
                } else if first.service == QUIET {
                    Kind::Windows
                } else {
                    Kind::Linux
                },
            })
        })
        .collect();
    list.sort_by_key(|n| (n.name.to_lowercase(), n.host.clone()));
    list
}

/// Looks for computers until it is dropped.
pub struct Browser {
    backend: Option<Backend>,
    _search: quiet::Search,
}

/// Held for what dropping it does.
#[expect(dead_code)]
enum Backend {
    Avahi(avahi::Browser),
    Own(own::Browser),
}

impl Browser {
    /// `on_change` gets everything each time something changes, on another thread. The search runs from
    /// the start.
    pub fn start(on_change: impl FnMut(Found) + Send + 'static) -> Browser {
        let own = if_addrs::get_if_addrs()
            .map(|all| all.iter().map(|i| i.ip()).collect())
            .unwrap_or_default();
        let shared = Arc::new(Mutex::new(Collector {
            sightings: HashMap::new(),
            own,
            last: Found {
                computers: Vec::new(),
                searching: true,
            },
            on_change: Box::new(on_change),
        }));
        let search = quiet::Search::start(shared.clone());
        let backend = avahi::Browser::start(shared.clone())
            .map(Backend::Avahi)
            .or_else(|| own::Browser::start(shared).map(Backend::Own));
        Browser {
            backend,
            _search: search,
        }
    }

    pub fn uses_avahi(&self) -> bool {
        matches!(self.backend, Some(Backend::Avahi(_)))
    }
}
