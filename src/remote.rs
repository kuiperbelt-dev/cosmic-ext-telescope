//! The protocols and the widget that draws a session.

use telescope_core::Protocol;
use telescope_session::{Desktop, Event as SessionEvent, Login, Session};

pub use telescope_view::{Clipboard, Event, Found, Mode, Shortcuts, View};

/// The computer to connect to, and what is known about it.
pub struct Target {
    pub host: String,
    pub port: u16,
    /// The certificate trusted before for this way of connecting.
    pub fingerprint: Option<String>,
    /// RDP: sound is to stay on the other computer.
    pub play_there: bool,
    /// This password has signed in before.
    pub password_worked: bool,
    /// VNC: the person agreed before to a connection that is not encrypted.
    pub unencrypted_ok: bool,
    /// VNC: the same for a computer that encrypts but cannot be verified.
    pub unverified_ok: bool,
    /// VNC to a Mac: its High Performance mode.
    pub fast: bool,
}

/// Starts connecting and returns at once.
pub fn start(
    protocol: Protocol,
    target: Target,
    login: Login,
    desktop: Desktop,
    events: Box<dyn FnMut(SessionEvent) + Send>,
) -> Session {
    match protocol {
        Protocol::Rdp => {
            // VNC sends what a key means, so only Windows has to know the layout here.
            let (layout, variant) = crate::layout::in_use();
            let target = telescope_rdp::Target {
                host: target.host,
                port: target.port,
                fingerprint: target.fingerprint,
                play_there: target.play_there,
                password_worked: target.password_worked,
                keyboard_layout: telescope_rdp::windows_layout(&layout, &variant),
            };
            telescope_rdp::start(target, login, desktop, events)
        }
        Protocol::Vnc if target.fast => {
            let mac = telescope_mac::Target {
                host: target.host,
                port: target.port,
                sound: !target.play_there,
            };
            telescope_mac::start(mac, login, desktop, events)
        }
        Protocol::Vnc => {
            let target = telescope_vnc::Target {
                host: target.host,
                port: target.port,
                fingerprint: target.fingerprint,
                unencrypted_ok: target.unencrypted_ok,
                unverified_ok: target.unverified_ok,
                password_worked: target.password_worked,
            };
            telescope_vnc::start(target, login, desktop, events)
        }
    }
}
