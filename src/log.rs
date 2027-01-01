//! The RDP crate's events, passed on to the system log as a level and a fixed text. Their fields are dropped: an
//! error's own words can hold a host name.

use std::fmt::Debug;

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// Passes events on from now on.
pub fn relay() {
    // Fails only if something else already takes the events.
    let _ = tracing::subscriber::set_global_default(Relay);
}

struct Relay;

/// The message of an event, which is a literal in the code, and why the server ended a session, which is one of the
/// protocol's fixed reasons.
#[derive(Default)]
struct Said(String, String);

impl Visit for Said {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        } else if field.name() == "why" {
            self.1 = format!("{value:?}");
        }
    }
}

fn vnc(said: &str, warning: bool) {
    match said {
        "connection" => cosmic_ext_log::info!("vnc-connection", "The connection stopped"),
        "the server refused" => {
            cosmic_ext_log::info!("vnc-refused", "The other computer refused the connection")
        }
        "text too long for the clipboard there was not sent" => {
            cosmic_ext_log::warning!("vnc-text-long", "A copied text was too long to send")
        }
        "text with letters the computer cannot take was not sent" => cosmic_ext_log::warning!(
            "vnc-text-letters",
            "A copied text with letters the other computer cannot take was not sent"
        ),
        _ if warning => cosmic_ext_log::warning!("vnc-other", "A fault in the connection"),
        _ => {}
    }
}

/// The fast Mac mode's own lines: sizes, counts and times, and the reason a connection failed.
fn mac(said: &str, warning: bool) {
    if warning {
        cosmic_ext_log::warning!("mac", "{said}");
    } else {
        cosmic_ext_log::info!("mac", "{said}");
    }
}

impl Subscriber for Relay {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // Other libraries put addresses and names into their messages.
        let ours = ["telescope_rdp", "telescope_vnc", "telescope_mac"];
        ours.iter().any(|c| metadata.target().starts_with(c)) && *metadata.level() <= Level::INFO
    }

    fn event(&self, event: &Event<'_>) {
        let mut said = Said::default();
        event.record(&mut said);
        let warning = *event.metadata().level() <= Level::WARN;
        if event.metadata().target().starts_with("telescope_vnc") {
            return vnc(&said.0, warning);
        }
        if event.metadata().target().starts_with("telescope_mac") {
            return mac(&said.0, warning);
        }
        match said.0.as_str() {
            // The window says how a session ended.
            "session ended" => {}
            "connection" => cosmic_ext_log::info!("rdp-connection", "The connection stopped"),
            "the server ends the session" => {
                cosmic_ext_log::info!(
                    "rdp-server-ends",
                    "The other computer ends the session: {}",
                    said.1
                )
            }
            "input" => cosmic_ext_log::warning!("rdp-input", "Input could not be sent"),
            "clipboard" => cosmic_ext_log::warning!("rdp-clipboard", "The clipboard did not work"),
            "no sound output" | "sound output" => {
                cosmic_ext_log::warning!("rdp-sound", "Sound could not be played")
            }
            _ if warning => cosmic_ext_log::warning!("rdp-other", "A fault in the connection"),
            _ => {}
        }
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}
