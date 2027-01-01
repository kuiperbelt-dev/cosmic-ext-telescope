//! Made-up computers and a made-up session, for pictures and for trying the window. Debug builds only. Nothing here
//! reaches a network, a keyring or anything of the person's.

use std::any::Any;
use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use telescope_core::nearby::{Found, Nearby};
use telescope_core::probe::Offer;
use telescope_core::secrets::{KeyringError, Password};
use telescope_core::wake::HardwareAddress;
use telescope_core::{Address, Computer, Id, Kind, Protocol, Store};
use telescope_session::{Ask, Command, Desktop, End, Event, Login, Picture, Rect, Screen, Session};

use crate::remote;
use crate::world::{Backend, World};

pub const FINGERPRINT: &str = "3F:9A:0C:71:D2:5E:88:14:6B:AA:41:09:C7:2D:F0:55:1E:93:7C:B8:64:0A:DE:27:8F:31:C5:92:4A:E6:13:7D";
pub const OTHER_FINGERPRINT: &str = "B1:44:7E:02:9C:D8:35:6F:21:0B:E4:93:5A:C7:18:2F:66:D1:0E:84:3B:F2:9A:57:C0:28:7D:11:AE:45:63:08";

#[derive(Default)]
struct Demo {
    passwords: Mutex<HashMap<Id, Password>>,
    woken: AtomicBool,
    lost: Arc<AtomicBool>,
    /// Removed when the demo ends.
    _folder: Option<tempdir::Temp>,
}

/// A folder of this run's own, removed when the app ends.
mod tempdir {
    pub struct Temp(pub std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

impl Backend for Demo {
    fn look(&self, address: &Address) -> Offer {
        thread::sleep(Duration::from_millis(300));
        let rdp = Offer::One {
            protocol: Protocol::Rdp,
            port: 3389,
            apple: false,
        };
        match address.host.as_str() {
            "workshop.local" if !self.woken.load(Ordering::Relaxed) => Offer::NoAnswer,
            "192.0.2.60" => Offer::NoAnswer,
            "off.example" => Offer::NoSharing,
            "nowhere.example" => Offer::NotFound,
            "two.example" => Offer::Two {
                rdp: 3389,
                vnc: 5900,
                apple: false,
            },
            _ => rdp,
        }
    }

    fn password(
        &self,
        id: &Id,
        _protocol: Option<Protocol>,
    ) -> Result<Option<Password>, KeyringError> {
        let passwords = self
            .passwords
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(passwords.get(id).cloned())
    }

    fn save_password(
        &self,
        id: &Id,
        _protocol: Protocol,
        _label: &str,
        password: &Password,
    ) -> Result<(), KeyringError> {
        let mut passwords = self
            .passwords
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        passwords.insert(id.clone(), password.clone());
        Ok(())
    }

    fn forget_password(&self, id: &Id, _protocol: Option<Protocol>) -> Result<(), KeyringError> {
        let mut passwords = self
            .passwords
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        passwords.remove(id);
        Ok(())
    }

    fn wake(&self, _address: HardwareAddress) -> io::Result<()> {
        self.woken.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn hardware_address(&self, _host: &str) -> Option<HardwareAddress> {
        None
    }

    fn browse(&self, mut found: Box<dyn FnMut(Found) + Send>) -> Option<Box<dyn Any + Send>> {
        let near = |name: &str, host: &str, last: u8, kind| Nearby {
            name: name.into(),
            host: host.into(),
            addresses: vec![IpAddr::from([192, 0, 2, last])],
            rdp: Some(3389),
            vnc: None,
            kind,
        };
        let computers = vec![
            near("den-laptop", "den-laptop.local", 31, Kind::Windows),
            near("Loft Mac mini", "loft-mac.local", 44, Kind::Mac),
            near("media-box", "media-box.local", 52, Kind::Linux),
        ];
        // As long as a search of a home network takes.
        thread::spawn(move || {
            found(Found {
                computers: computers.clone(),
                searching: true,
            });
            thread::sleep(Duration::from_secs(6));
            found(Found {
                computers,
                searching: false,
            });
        });
        Some(Box::new(()))
    }

    fn start(
        &self,
        _protocol: Protocol,
        target: remote::Target,
        login: Login,
        desktop: Desktop,
        mut events: Box<dyn FnMut(Event) + Send>,
    ) -> Session {
        let (commands, heard) = mpsc::channel();
        let screen = Screen::default();
        let session = Session {
            commands,
            screen: screen.clone(),
            stats: Default::default(),
            cut: Default::default(),
        };
        let stats = session.stats.clone();
        let lost = self.lost.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(600));
            let (answer, answered) = mpsc::channel();
            let fingerprint = match target.host.as_str() {
                "studio-mac.local" => OTHER_FINGERPRINT,
                _ => FINGERPRINT,
            };
            // A Mac's fast mode has no certificate to ask about.
            if !target.fast {
                events(Event::Ask(Ask::Trust {
                    fingerprint: fingerprint.into(),
                    answer,
                }));
                if answered.recv() != Ok(true) {
                    return events(Event::Ended(End::NotTrusted));
                }
            }
            thread::sleep(Duration::from_millis(300));
            let refused = match login.password.as_str() {
                "wrong" => Some(End::WrongLogin),
                "locked" => Some(End::AccountLocked),
                "expired" => Some(End::PasswordExpired),
                "notallowed" => Some(End::NotAllowed),
                _ => None,
            };
            if let Some(refused) = refused {
                return events(Event::Ended(refused));
            }
            events(Event::Connected);
            *screen.lock() = picture(desktop.width.max(640), desktop.height.max(400), 0);
            if let Ok(mut stats) = stats.lock() {
                stats.codec = if target.fast { "HEVC" } else { "H.264" }.into();
            }
            events(Event::Picture);
            // The password "lose" drops the connection once.
            let drops = login.password == "lose" && !lost.swap(true, Ordering::Relaxed);
            let mut ticks = 0;
            loop {
                ticks += 1;
                if drops && ticks == 15 {
                    return events(Event::Ended(End::Lost));
                }
                match heard.recv_timeout(Duration::from_millis(200)) {
                    Ok(Command::Disconnect) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Ok(Command::Resize(room)) => {
                        *screen.lock() = picture(room.width.max(200), room.height.max(200), 0);
                        events(Event::Picture);
                    }
                    Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if let Ok(mut stats) = stats.lock() {
                    stats.frames += 6;
                    stats.bytes += 200_000;
                }
            }
            events(Event::Ended(End::Here));
        });
        session
    }
}

/// A made-up desktop: a plain ground, two windows with lines of text, and a bar.
pub fn picture(width: u32, height: u32, look: u8) -> Picture {
    let mut rgbx = vec![0; width as usize * height as usize * 4];
    let mut fill = |x: u32, y: u32, w: u32, h: u32, color: [u8; 3]| {
        // In thousandths of the picture.
        let (x, w) = (x * width / 1000, w * width / 1000);
        let (y, h) = (y * height / 1000, h * height / 1000);
        for row in y..(y + h).min(height) {
            let start = (row * width + x) as usize * 4;
            let end = (row * width + (x + w).min(width)) as usize * 4;
            for pixel in rgbx[start..end].chunks_exact_mut(4) {
                pixel[..3].copy_from_slice(&color);
            }
        }
    };
    let ground = [[37, 79, 134], [164, 98, 112], [40, 40, 44]][usize::from(look % 3)];
    fill(0, 0, 1000, 1000, ground);
    let (paper, ink) = match look % 3 {
        2 => ([22, 22, 24], [110, 160, 110]),
        _ => ([250, 250, 250], [201, 206, 214]),
    };
    for (x, y, w, h) in [(110, 110, 510, 620), (510, 290, 390, 510)] {
        fill(x, y, w, h, paper);
        fill(x, y, w, 45, [232, 235, 240]);
        for line in 0..10 {
            fill(
                x + 30,
                y + 90 + line * 40,
                w - 90 - (line % 3) * 50,
                12,
                ink,
            );
        }
    }
    fill(0, 930, 1000, 70, [233, 236, 241]);
    for (i, color) in [[42, 94, 164], [219, 153, 45], [61, 143, 87]]
        .iter()
        .enumerate()
    {
        fill(440 + 45 * i as u32, 945, 25, 40, *color);
    }
    Picture {
        width,
        height,
        rgbx,
        changed: vec![Rect {
            x: 0,
            y: 0,
            width,
            height,
        }],
        tiles: Vec::new(),
    }
}

fn saved(name: &str, address: &str, kind: Kind, user: &str) -> io::Result<Computer> {
    let address = Address::parse(address).map_err(|_| io::Error::other("address"))?;
    let mut computer = Computer::new(name, &address)?;
    computer.kind = kind;
    computer.user = user.into();
    Ok(computer)
}

pub fn world(state: &str) -> io::Result<World> {
    let mut name = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| io::Read::read_exact(&mut f, &mut name))?;
    let folder: PathBuf =
        std::env::temp_dir().join(format!("telescope-demo-{:x}", u64::from_ne_bytes(name)));
    let store = Store::new(folder.join("config"), folder.join("cache"));
    let demo = Demo {
        _folder: Some(tempdir::Temp(folder)),
        ..Demo::default()
    };
    if state != "empty" {
        let mut computers = vec![
            saved("Office PC", "office-pc.local", Kind::Windows, "ines")?,
            saved("Studio Mac", "studio-mac.local", Kind::Mac, "ines")?,
            saved("Workshop", "workshop.local", Kind::Linux, "ines")?,
            saved("Print server", "192.0.2.60", Kind::Unknown, "")?,
        ];
        computers[2].hardware = "02:00:00:00:00:07".parse().ok();
        if state.starts_with("long") {
            computers[0].name =
                "Accounting department front desk computer (second floor) Büro 会計".into();
        }
        let ids: Vec<Id> = computers.iter().map(|c| c.id.clone()).collect();
        store
            .update(|all| {
                for computer in computers {
                    all.add(computer);
                }
                all.trust(&ids[0], Protocol::Rdp, FINGERPRINT, None);
                all.trust(&ids[1], Protocol::Rdp, FINGERPRINT, None);
            })
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        for (i, id) in ids.iter().take(3).enumerate() {
            store
                .save_picture(id, &picture(768, 432, i as u8))
                .map_err(|e| io::Error::other(format!("{e:?}")))?;
        }
    }
    Ok(World {
        store,
        backend: Arc::new(demo),
        demo: Some(state.to_owned()),
    })
}
