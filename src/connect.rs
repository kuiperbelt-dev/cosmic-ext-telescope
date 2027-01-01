//! One try to connect, from the click on a computer until its session window: what is asked, in which order, and
//! what may be trusted. No window and no network here.

use std::net::IpAddr;
use std::sync::mpsc::Sender;
use std::time::Instant;

use telescope_core::probe::Offer;
use telescope_core::secrets::{KeyringError, Password};
use telescope_core::store::StoreError;
use telescope_core::{Computer, Kind, Protocol, Store, Trust};
use telescope_session::{End, Login, Session};
use zeroize::Zeroizing;

/// Why the try stopped, for the window to put into words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    NotFound,
    NoAnswer,
    Refused,
    SharingOff,
    NotTrusted,
    /// A Mac's fast mode: it took the sign-in without showing that it knows the password.
    NotProven,
    Security,
    Lost,
    /// VNC offers no way in that is safe enough.
    VncSecurity,
    TooManyTries,
    NotSaved,
    Failed,
}

/// Why a sign-in was refused, for the dialog to put into words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Wrong,
    Locked,
    Expired,
    NotAllowed,
}

pub enum Stage {
    /// Finding out what the computer offers.
    Looking,
    /// Both ways answer.
    Which {
        rdp: u16,
        vnc: u16,
    },
    SignIn {
        /// Why the last sign-in was refused.
        refused: Option<Fault>,
        show: bool,
    },
    /// The computer would send everything readable, or cannot prove that it is the one meant.
    Unsafe {
        encrypted: bool,
        answer: Sender<bool>,
    },
    Connecting,
    Trust {
        fingerprint: String,
        /// The one trusted until now; `None` at a first connection.
        old: Option<String>,
        /// How to find the fingerprint on the other computer is shown.
        how: bool,
        answer: Sender<bool>,
    },
    Asleep {
        /// It was sent the wake signal and stayed silent.
        tried: bool,
    },
    Waking {
        since: Instant,
    },
    Failed(Problem),
}

/// What the window does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    ReadPassword,
    Start,
}

pub struct Attempt {
    /// Tells this try's answers from those of an earlier one.
    pub number: u64,
    pub computer: Computer,
    pub protocol: Protocol,
    pub port: u16,
    pub stage: Stage,
    pub user: String,
    /// Wiped from memory when it goes.
    pub password: Zeroizing<String>,
    /// The password has signed in: this is a session being taken up again.
    pub worked: bool,
    pub remember: bool,
    /// The keyring holds a password for this computer.
    pub saved_password: bool,
    pub keyring: Option<KeyringError>,
    pub session: Option<Session>,
    /// Signing in takes a user name besides the password.
    pub asks_name: bool,
    /// What [`crate::world::Backend::fast_mac`] said.
    pub mac_decoder: Option<bool>,
    /// The window that already has this Mac in its fast mode.
    pub open_window: Option<cosmic::iced::window::Id>,
    /// The session under way is in the Mac's fast mode.
    pub fast: bool,
    /// The fast mode failed; this try goes on the plain way.
    plain: bool,
    /// The session that waits for the sign-in.
    login_wanted: Option<Sender<Login>>,
}

impl Attempt {
    pub fn new(number: u64, computer: Computer) -> Attempt {
        Attempt {
            number,
            user: computer.user.clone(),
            protocol: Protocol::Rdp,
            port: Protocol::Rdp.default_port(),
            computer,
            stage: Stage::Looking,
            password: Zeroizing::default(),
            worked: false,
            remember: true,
            saved_password: false,
            keyring: None,
            session: None,
            asks_name: true,
            mac_decoder: None,
            open_window: None,
            fast: false,
            plain: false,
            login_wanted: None,
        }
    }

    pub fn offer(&mut self, offer: Offer) -> Next {
        match offer {
            Offer::One { protocol, port, .. } => return self.choose(protocol, port),
            Offer::Two { rdp, vnc, .. } => match self.computer.last_protocol {
                Some(Protocol::Rdp) => return self.choose(Protocol::Rdp, rdp),
                _ => self.stage = Stage::Which { rdp, vnc },
            },
            Offer::NoSharing => self.stage = Stage::Failed(Problem::SharingOff),
            // Waking needs the network card's address from an earlier visit.
            Offer::NoAnswer if self.computer.hardware.is_some() => {
                let tried = matches!(self.stage, Stage::Waking { .. });
                self.stage = Stage::Asleep { tried };
            }
            Offer::NoAnswer => self.stage = Stage::Failed(Problem::NoAnswer),
            Offer::NotFound => self.stage = Stage::Failed(Problem::NotFound),
        }
        Next::Nothing
    }

    pub fn choose(&mut self, protocol: Protocol, port: u16) -> Next {
        self.protocol = protocol;
        self.port = port;
        self.stage = Stage::Connecting;
        Next::ReadPassword
    }

    pub fn password_read(&mut self, read: Result<Option<Password>, KeyringError>) -> Next {
        match read {
            Ok(Some(password)) => {
                self.saved_password = true;
                // What was typed for this try counts over what is stored.
                if self.password.is_empty() {
                    self.password = password.expose().to_owned().into();
                }
            }
            Ok(None) => {}
            Err(problem) => self.keyring = Some(problem),
        }
        // VNC says first what it wants, so nothing is asked for ahead.
        if self.protocol == Protocol::Vnc {
            self.asks_name = !self.user.is_empty();
            return Next::Start;
        }
        if self.can_sign_in() {
            return Next::Start;
        }
        self.stage = Stage::SignIn {
            refused: None,
            show: false,
        };
        Next::Nothing
    }

    /// A Mac that offers screen sharing on its usual port gets the fast mode by itself: its
    /// media ports go with that one.
    pub fn wants_fast(&self) -> bool {
        self.protocol == Protocol::Vnc
            && self.computer.kind == Kind::Mac
            && self.port == Protocol::Vnc.default_port()
            && self.mac_decoder.is_some()
            && !self.plain
    }

    /// Whether a fast mode that ended before its first picture is followed by the plain way. Not
    /// when the Mac or the person said no: trying again would count against the account.
    pub fn fall_back(&mut self, end: &End) -> bool {
        let again =
            self.fast && matches!(end, End::Security | End::Lost | End::There | End::Failed(_));
        if again {
            self.plain = true;
            self.session = None;
            self.login_wanted = None;
            self.stage = Stage::Connecting;
        }
        again
    }

    /// Whether an earlier yes to an unencrypted or unverified connection still counts. Not where
    /// the encrypted fast mode is expected: anybody on the network can make that one fail, and
    /// the plain way would then hand them the password.
    pub fn earlier_yes_counts(&self) -> bool {
        self.computer.mac_fast.map_or(!self.plain, |worked| !worked)
    }

    /// Notes with the computer whether its fast mode works, once connected.
    pub fn note_fast(&mut self) {
        let known = self.computer.mac_fast;
        self.computer.mac_fast = if self.fast {
            Some(true)
        } else if self.plain {
            known.or(Some(false))
        } else {
            // Its decoder is no longer installed, and the person went on without it.
            known.map(|_| false)
        };
    }

    /// Whatever is asked for is needed: a computer refuses an account without a password.
    pub fn can_sign_in(&self) -> bool {
        (!self.asks_name || !self.user.is_empty()) && !self.password.is_empty()
    }

    /// The session says what its sign-in takes.
    pub fn ask_login(&mut self, name: bool, answer: Sender<Login>) {
        self.asks_name = name;
        self.login_wanted = Some(answer);
        self.stage = Stage::SignIn {
            refused: None,
            show: false,
        };
    }

    /// Hands what was typed to a session that waits for it; false when none does.
    pub fn answer_login(&mut self) -> bool {
        let Some(answer) = self.login_wanted.take() else {
            return false;
        };
        self.stage = Stage::Connecting;
        answer.send(self.login()).is_ok()
    }

    /// The session asks whether it may go on unencrypted. No Mac encrypts screen sharing with other apps, so
    /// one on the same network is no reason to ask: the sign-in says it.
    pub fn ask_unencrypted(&mut self, answer: Sender<bool>) {
        self.stage = Stage::Unsafe {
            encrypted: false,
            answer,
        };
        // Not after the fast mode failed: the sign-in did not say that this one is readable.
        if self.open_mac() && self.earlier_yes_counts() {
            self.allow_unsafe();
        }
    }

    /// A Mac on the network here, whose connection is not encrypted.
    pub fn open_mac(&self) -> bool {
        self.computer.kind == Kind::Mac && is_near(&self.computer.address)
    }

    /// The session asks whether to go on, encrypted, with a computer it cannot verify.
    pub fn ask_unverified(&mut self, answer: Sender<bool>) {
        self.stage = Stage::Unsafe {
            encrypted: true,
            answer,
        };
    }

    /// The person said yes. It is kept with the computer once connected.
    pub fn allow_unsafe(&mut self) {
        if let Stage::Unsafe { encrypted, answer } =
            std::mem::replace(&mut self.stage, Stage::Connecting)
        {
            if encrypted {
                self.computer.unverified_ok = true;
            } else {
                self.computer.unencrypted_ok = true;
            }
            let _ = answer.send(true);
        }
    }

    pub fn login(&self) -> Login {
        // `DOMAIN\name`, as Windows writes it.
        let split = self.user.split_once('\\');
        let (domain, user) = match split.filter(|_| self.protocol == Protocol::Rdp) {
            Some((domain, user)) => (Some(domain.to_owned()), user.to_owned()),
            None => (self.computer.domain.clone(), self.user.clone()),
        };
        Login {
            user,
            domain,
            password: self.password.to_string(),
        }
    }

    /// The session asks whether to trust a certificate. Only the trusted one passes without a question.
    pub fn ask_trust(&mut self, fingerprint: String, answer: Sender<bool>) {
        let old = match self.computer.check(self.protocol, &fingerprint) {
            Trust::Same => {
                let _ = answer.send(true);
                return;
            }
            Trust::First => None,
            Trust::Changed { old, .. } => Some(old),
        };
        self.stage = Stage::Trust {
            fingerprint,
            old,
            how: false,
            answer,
        };
    }

    /// The person said yes to the certificate shown. It is written down first; the session goes on only when
    /// what the question showed as trusted still is.
    pub fn trust(&mut self, store: &Store) -> Result<(), StoreError> {
        let Stage::Trust {
            fingerprint,
            old,
            answer,
            ..
        } = std::mem::replace(&mut self.stage, Stage::Connecting)
        else {
            return Ok(());
        };
        let mut trusted = false;
        let written = store.update(|computers| {
            computers.add(self.computer.clone());
            trusted = computers.trust(
                &self.computer.id,
                self.protocol,
                &fingerprint,
                old.as_deref(),
            );
        });
        let kept = written.as_ref().ok().and_then(|c| c.get(&self.computer.id));
        match kept {
            Some(computer) if trusted => {
                self.computer = computer.clone();
                let _ = answer.send(true);
            }
            _ => {
                let _ = answer.send(false);
                self.session = None;
                self.number = 0;
                self.stage = Stage::Failed(Problem::NotSaved);
            }
        }
        written.map(drop)
    }

    pub fn ended(&mut self, end: &End) {
        self.session = None;
        self.login_wanted = None;
        let sign_in = |fault| Stage::SignIn {
            refused: Some(fault),
            show: false,
        };
        self.stage = match end {
            End::WrongLogin => sign_in(Fault::Wrong),
            End::AccountLocked => sign_in(Fault::Locked),
            End::PasswordExpired => sign_in(Fault::Expired),
            End::NotAllowed => sign_in(Fault::NotAllowed),
            End::NotFound => Stage::Failed(Problem::NotFound),
            End::NoAnswer => Stage::Failed(Problem::NoAnswer),
            End::Refused => Stage::Failed(Problem::Refused),
            End::NotTrusted if self.fast && !self.plain => Stage::Failed(Problem::NotProven),
            End::NotTrusted => Stage::Failed(Problem::NotTrusted),
            End::Security if self.protocol == Protocol::Vnc => Stage::Failed(Problem::VncSecurity),
            End::Security => Stage::Failed(Problem::Security),
            End::TooManyTries => Stage::Failed(Problem::TooManyTries),
            End::Lost | End::There => Stage::Failed(Problem::Lost),
            End::Here | End::Failed(_) => Stage::Failed(Problem::Failed),
        };
        if *end == End::WrongLogin {
            self.password.clear();
        }
    }
}

/// Whether an address is one of a home or office network.
fn is_near(host: &str) -> bool {
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback()
        }
        Err(_) => {
            let name = host.trim_end_matches('.').to_ascii_lowercase();
            !name.contains(['.', ':', '%'])
                || [".local", ".lan", ".home.arpa", ".internal"]
                    .iter()
                    .any(|end| name.ends_with(end))
        }
    }
}

/// The try under way, if `number` is still it. An answer for an earlier try must not act on the next computer.
pub fn current(attempt: &mut Option<Attempt>, number: u64) -> Option<&mut Attempt> {
    attempt.as_mut().filter(|a| a.number == number)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use telescope_core::Address;

    use super::*;

    fn computer(name: &str) -> Computer {
        Computer::new(name, &Address::parse("office.example").unwrap()).unwrap()
    }

    fn answer_to(attempt: &mut Attempt, fingerprint: &str) -> mpsc::Receiver<bool> {
        let (answer, heard) = mpsc::channel();
        attempt.ask_trust(fingerprint.into(), answer);
        heard
    }

    #[test]
    fn a_certificate_passes_only_when_it_is_the_trusted_one_or_the_person_said_yes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config"), dir.path().join("cache"));
        let mut a = Attempt::new(1, computer("Office"));

        let heard = answer_to(&mut a, "AA");
        assert!(
            heard.try_recv().is_err(),
            "a first certificate is asked about"
        );
        a.trust(&store).unwrap();
        assert_eq!(heard.try_recv(), Ok(true));

        assert_eq!(answer_to(&mut a, "AA").try_recv(), Ok(true));
        let heard = answer_to(&mut a, "BB");
        assert!(heard.try_recv().is_err(), "a changed one is asked about");
        assert!(matches!(&a.stage, Stage::Trust { old: Some(old), .. } if old == "AA"));

        // Another window trusted something else while the question was up.
        store
            .update(|c| {
                c.trust(&a.computer.id, Protocol::Rdp, "CC", Some("AA"));
            })
            .unwrap();
        a.trust(&store).unwrap();
        assert_eq!(heard.try_recv(), Ok(false));
        let saved = store.load().unwrap();
        assert!(matches!(
            saved.list()[0].check(Protocol::Rdp, "CC"),
            Trust::Same
        ));
    }

    #[test]
    fn a_fast_mode_that_fails_does_not_send_the_password_the_plain_way_unasked() {
        let mut mac = computer("Studio");
        mac.address = "studio.local".into();
        mac.kind = Kind::Mac;
        mac.unencrypted_ok = true;
        // Agreed to before the decoder was there, and after the fast mode has worked.
        for before in [None, Some(true)] {
            mac.mac_fast = before;
            let mut a = Attempt::new(1, mac.clone());
            a.fast = true;
            assert!(a.fall_back(&End::Security));
            assert!(!a.earlier_yes_counts());
            let (answer, heard) = mpsc::channel();
            a.ask_unencrypted(answer);
            assert!(heard.try_recv().is_err(), "it is asked about");
        }
    }

    #[test]
    fn a_late_answer_for_a_canceled_try_does_not_reach_the_next_computer() {
        let mut attempt = Some(Attempt::new(2, computer("Second")));
        assert!(current(&mut attempt, 1).is_none());
        assert!(current(&mut attempt, 2).is_some());
    }

    #[test]
    fn a_wrong_password_keeps_the_name_and_asks_again() {
        let mut a = Attempt::new(1, computer("Office"));
        a.user = "ines".into();
        a.password_read(Ok(Some(Password::new("old"))));
        a.ended(&End::WrongLogin);
        assert_eq!((a.user.as_str(), a.password.as_str()), ("ines", ""));
        assert!(matches!(
            a.stage,
            Stage::SignIn {
                refused: Some(Fault::Wrong),
                ..
            }
        ));
    }

    #[test]
    fn an_empty_password_is_never_sent_and_a_typed_one_is_kept() {
        let mut a = Attempt::new(1, computer("Office"));
        a.user = "ines".into();
        assert!(!a.can_sign_in());
        assert_eq!(a.password_read(Ok(Some(Password::new("")))), Next::Nothing);
        a.password = String::from("typed").into();
        assert_eq!(
            a.password_read(Ok(Some(Password::new("stored")))),
            Next::Start
        );
        assert_eq!(a.password.as_str(), "typed");
    }
}
