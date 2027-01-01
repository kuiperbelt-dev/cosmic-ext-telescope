//! `--demo=NAME` opens one state of the window, for pictures. Debug builds only.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use cosmic::app::Task;
use telescope_core::secrets::KeyringError;
use telescope_core::{Kind, Protocol};
use telescope_session::{Command, End};

use crate::app::{App, CardState, Message, NewComputer};
use crate::connect::{Attempt, Fault, Problem, Stage};
use crate::demo::{FINGERPRINT, OTHER_FINGERPRINT};
use crate::drawer::Drawer;
use crate::session::{self, Msg, Popup, Status};

/// Sets up what the window shows at its start, or starts a session and changes it once it is up.
pub fn open(app: &mut App, state: &str) -> Task<Message> {
    let computers = app.computers.list().to_vec();
    let Some(first) = computers.first().cloned() else {
        return Task::none();
    };
    let attempt = |app: &mut App, i: usize, stage: Stage| {
        let mut a = Attempt::new(app.next_number(), computers[i].clone());
        a.user = "ines".into();
        a.stage = stage;
        app.attempt = Some(a);
    };
    let sign_in = |refused| Stage::SignIn {
        refused,
        show: false,
    };
    let asks = |old: Option<&str>| Stage::Trust {
        fingerprint: match old {
            Some(_) => OTHER_FINGERPRINT.into(),
            None => FINGERPRINT.into(),
        },
        old: old.map(str::to_owned),
        how: state.ends_with("-how"),
        answer: mpsc::channel().0,
    };
    match state {
        "cardmenu" => app.card_menu = Some(first.id),
        "selected" => app.selected = Some(1),
        "address" => app.address = "two.example".into(),
        "badaddress" => {
            app.address = "not an address".into();
            app.address_bad = true;
        }
        "settings" => {
            app.has_password = true;
            app.typed = (first.name.clone(), crate::drawer::address_of(&first));
            app.drawer = Some(Drawer::Computer(first.id));
        }
        "appsettings" => app.drawer = Some(Drawer::App),
        "shortcuts" => app.drawer = Some(Drawer::Shortcuts),
        "about" => app.drawer = Some(Drawer::About),
        "new" => app.new = Some(NewComputer::default()),
        "signin" => attempt(app, 0, sign_in(None)),
        "keyringlocked" | "keyringnone" | "keyringfailed" => {
            attempt(app, 0, sign_in(None));
            if let Some(a) = &mut app.attempt {
                a.keyring = Some(match state {
                    "keyringlocked" => KeyringError::Locked,
                    "keyringnone" => KeyringError::NoService,
                    _ => KeyringError::Failed,
                });
            }
        }
        "toastlocked" => {
            return cosmic::task::message(Message::Toast(fl!("toast-password-locked")));
        }
        "toastnotsaved" => {
            return cosmic::task::message(Message::Toast(fl!("toast-password-not-saved")));
        }
        _ if state.starts_with("problem-") => {
            let problem = match state {
                "problem-notfound" => Problem::NotFound,
                "problem-refused" => Problem::Refused,
                "problem-nottrusted" => Problem::NotTrusted,
                "problem-notproven" => Problem::NotProven,
                "problem-security" => Problem::Security,
                "problem-lost" => Problem::Lost,
                "problem-vnc" => Problem::VncSecurity,
                "problem-tries" => Problem::TooManyTries,
                "problem-notsaved" => Problem::NotSaved,
                _ => Problem::Failed,
            };
            attempt(app, 0, Stage::Failed(problem));
        }
        "wrong" => attempt(app, 0, sign_in(Some(Fault::Wrong))),
        "locked" => attempt(app, 0, sign_in(Some(Fault::Locked))),
        "expired" => attempt(app, 0, sign_in(Some(Fault::Expired))),
        "notallowed" => attempt(app, 0, sign_in(Some(Fault::NotAllowed))),
        "unencrypted" | "unverified" => attempt(
            app,
            1,
            Stage::Unsafe {
                encrypted: state == "unverified",
                answer: mpsc::channel().0,
            },
        ),
        "vncpassword" => {
            attempt(app, 1, sign_in(None));
            if let Some(a) = &mut app.attempt {
                (a.user, a.asks_name) = (String::new(), false);
            }
        }
        // A Mac's sign-in with the fast mode's decoder installed, and without it.
        "macsignin" | "macsignin-nodecoder" => {
            attempt(app, 1, sign_in(None));
            if let Some(a) = &mut app.attempt {
                (a.protocol, a.port) = (Protocol::Vnc, Protocol::Vnc.default_port());
                a.mac_decoder = (state == "macsignin").then_some(true);
            }
        }
        "connecting" => attempt(app, 0, Stage::Connecting),
        "trust" | "trust-how" => attempt(app, 0, asks(None)),
        "changed" | "changed-how" => attempt(app, 1, asks(Some(FINGERPRINT))),
        "noanswer" => attempt(app, 3, Stage::Failed(Problem::NoAnswer)),
        "sharingoff" => attempt(app, 1, Stage::Failed(Problem::SharingOff)),
        "asleep" => attempt(app, 2, Stage::Asleep { tried: false }),
        "still-asleep" => attempt(app, 2, Stage::Asleep { tried: true }),
        "waking" => attempt(
            app,
            2,
            Stage::Waking {
                since: Instant::now(),
            },
        ),
        "which" => attempt(
            app,
            0,
            Stage::Which {
                rdp: 3389,
                vnc: 5900,
            },
        ),
        _ if state.starts_with("end-")
            || matches!(
                state,
                "session"
                    | "captured"
                    | "viewmenu"
                    | "info"
                    | "full"
                    | "fullbar"
                    | "reconnect"
                    | "ended"
                    | "longsession"
                    | "macinfo"
                    | "macsound"
            ) =>
        {
            app.states.insert(first.id.clone(), CardState::Ready);
            attempt(app, 0, Stage::Connecting);
            let password = app.attempt.as_mut().map(|a| {
                a.password = String::from("made-up").into();
                a.remember = false;
                // A Mac in its fast mode, on a system that cannot play its sound.
                if state.starts_with("mac") {
                    (a.protocol, a.port) = (Protocol::Vnc, Protocol::Vnc.default_port());
                    a.computer.kind = Kind::Mac;
                    a.mac_decoder = Some(false);
                }
            });
            debug_assert!(password.is_some());
            let started = app.update_start();
            let state = state.to_owned();
            let later = cosmic::task::future(async move {
                tokio::time::sleep(Duration::from_millis(2200)).await;
                Message::DemoStep(state)
            });
            return Task::batch([started, later]);
        }
        _ => {}
    }
    Task::none()
}

pub fn step(app: &mut App, state: &str) -> Task<Message> {
    let Some(window) = app.sessions.keys().next().copied() else {
        return Task::none();
    };
    let msg = match state {
        "captured" | "longsession" => Msg::Shortcuts(true),
        "viewmenu" => Msg::Popup(Some(if app.sessions[&window].size.0 < 640.0 {
            Popup::More
        } else {
            Popup::View
        })),
        "info" | "macinfo" => Msg::Popup(Some(Popup::Info)),
        "macsound" => Msg::Popup(Some(Popup::Sound)),
        "full" => Msg::FullScreen,
        "fullbar" => {
            let full = session::update(app, window, Msg::FullScreen);
            if let Some(s) = app.sessions.get_mut(&window) {
                s.header_shown = true;
            }
            return full;
        }
        "reconnect" => {
            if let Some(s) = app.sessions.get_mut(&window) {
                // No further tries, so that the picture stays.
                s.status = Status::Reconnecting { tries: 99 };
                // What the stopped session still says is not for this window.
                s.number = 0;
                s.command(Command::Disconnect);
                s.session = None;
            }
            return Task::none();
        }
        "ended" => return session::heard(app, window, telescope_session::Event::Ended(End::There)),
        _ => {
            let end = match state {
                "end-there" => End::There,
                "end-notfound" => End::NotFound,
                "end-noanswer" => End::NoAnswer,
                "end-refused" => End::Refused,
                "end-nottrusted" => End::NotTrusted,
                "end-login" => End::WrongLogin,
                "end-security" => End::Security,
                "end-lost" => End::Lost,
                "end-failed" => End::Failed("made up".into()),
                _ => return Task::none(),
            };
            if let Some(s) = app.sessions.get_mut(&window) {
                s.end(end);
            }
            return Task::none();
        }
    };
    session::update(app, window, msg)
}
