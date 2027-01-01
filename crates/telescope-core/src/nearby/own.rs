//! Listening for announcements without Avahi.

use std::thread;

use mdns_sd::{ServiceDaemon, ServiceEvent};

use super::{DEVICE, SERVICES, Shared, Sighting, found, gone};

pub struct Browser {
    daemon: ServiceDaemon,
}

/// Shutting down closes the channels, which ends the threads.
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

impl Browser {
    pub fn start(shared: Shared) -> Option<Browser> {
        let daemon = ServiceDaemon::new().ok()?;
        for service in SERVICES {
            let events = daemon.browse(&format!("{service}.local.")).ok()?;
            let shared = shared.clone();
            thread::spawn(move || {
                while let Ok(event) = events.recv() {
                    match event {
                        ServiceEvent::ServiceResolved(it) => {
                            let key = (service, it.fullname.clone(), 0, 0);
                            let name = it
                                .fullname
                                .strip_suffix(&it.ty_domain)
                                .map_or(it.fullname.as_str(), |n| n.trim_end_matches('.'));
                            let sighting = Sighting {
                                service,
                                name: name.to_owned(),
                                host: it.host.clone(),
                                address: it.addresses.iter().map(|a| a.to_ip_addr()).collect(),
                                port: it.port,
                                model: (service == DEVICE)
                                    .then(|| it.txt_properties.get_property_val_str("model"))
                                    .flatten()
                                    .map(str::to_owned),
                            };
                            found(&shared, key, sighting);
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            gone(&shared, &(service, fullname, 0, 0));
                        }
                        _ => {}
                    }
                }
            });
        }
        Some(Browser { daemon })
    }
}
