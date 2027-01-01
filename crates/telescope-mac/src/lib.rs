//! A session with a Mac in its High Performance screen sharing mode: HEVC pictures and sound over
//! encrypted RTP, control over an encrypted RFB connection.
//!
//! The protocol code is ported from pippin, <https://github.com/jonesy827/pippin>, commit f8e5454.
//!
//! Everything but the sign-in's first messages is encrypted. The Mac has no certificate; what
//! proves it is the one signed in to is that it can encrypt pictures with keys that only the
//! password's proof unwraps, so a session counts as connected from its first picture.

pub mod decoder;
mod input;
pub mod proto;
pub mod rtp;
mod session;
mod size;
mod sound;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use telescope_session::{Ask, Command, Desktop, End, Event, Input, Login, Session};

use crate::proto::messages;
use crate::session::clipboard;
use crate::session::{Callback, Config, Shared};
pub use size::display_for;

/// A new size is asked for once it stopped changing for this long.
const SETTLE: Duration = Duration::from_millis(500);

/// Between letting go of the last keys and closing the connection.
const LET_GO: Duration = Duration::from_millis(150);

/// The computer to connect to.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    /// Sound is asked for.
    pub sound: bool,
}

/// Whether the fast mode can run here; the reason when not.
pub fn available() -> Result<(), &'static str> {
    decoder::available()
}

/// Whether the Mac's sound can be played here; the reason when not. A session without it runs
/// silently, and the Mac goes on playing on its own speakers.
pub fn sound_available() -> Result<(), &'static str> {
    sound::aac::Decoder::new().map(drop)
}

/// Starts connecting and returns at once. Everything else arrives through `events`, on other
/// threads, and ends with [`Event::Ended`]. A `login` with nothing in it is asked for first.
pub fn start(target: Target, login: Login, desktop: Desktop, events: Callback) -> Session {
    let (commands, from_window) = mpsc::channel();
    let shared = Shared::new(events);
    let session = Session {
        commands,
        screen: shared.screen.clone(),
        stats: Arc::clone(&shared.stats),
        cut: shared.cut.clone(),
    };
    let display = display_for(desktop);
    let at_work = Arc::clone(&shared);
    let spawned = thread::Builder::new()
        .name("mac-session".into())
        .spawn(move || {
            let shared = at_work;
            let Some(login) = complete(&shared, login) else {
                shared.end(End::Here);
                return;
            };
            session::run(
                shared,
                Config {
                    host: target.host,
                    port: target.port,
                    user: login.user,
                    password: login.password,
                    display,
                    audio: target.sound,
                },
            );
        });
    let at_hand = Arc::clone(&shared);
    let dispatching = thread::Builder::new()
        .name("mac-input".into())
        .spawn(move || dispatch(&at_hand, &from_window, display));
    if let Err(error) = spawned.and(dispatching) {
        shared.end(End::Failed(error.to_string()));
    }
    session
}

/// Asks for the sign-in when none was given. `None` when the question was left unanswered.
fn complete(shared: &Shared, login: Login) -> Option<Login> {
    if !login.user.is_empty() && !login.password.is_empty() {
        return Some(login);
    }
    let (answer, heard) = mpsc::channel();
    shared.emit(Event::Ask(Ask::Login { name: true, answer }));
    heard.recv().ok()
}

/// Carries out what the window asks, straight from here: nothing waits behind the picture.
fn dispatch(shared: &Shared, commands: &Receiver<Command>, first: messages::DisplayRequest) {
    let mut asked = first;
    let mut held = input::State::default();
    // There for input once the Mac has proven itself with a picture.
    let control = || shared.control.get().filter(|_| shared.is_connected());
    let input = |held: &mut input::State, what| {
        if let Some(control) = control() {
            let size = {
                let screen = shared.screen.lock();
                (screen.width, screen.height)
            };
            match what {
                Input::Move { .. } => &shared.counts.moves,
                Input::Button { .. } | Input::Wheel { .. } => &shared.counts.clicks,
                _ => &shared.counts.keys,
            }
            .fetch_add(1, Ordering::Relaxed);
            for message in held.messages(what, &control.record_key, size) {
                control.send(&message);
            }
        }
    };
    let mut resize: Option<(messages::DisplayRequest, Instant)> = None;
    loop {
        let command = match resize {
            Some((_, at)) => commands.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match command {
            Ok(Command::Resize(desktop)) => {
                resize = Some((display_for(desktop), Instant::now() + SETTLE));
            }
            Ok(Command::Disconnect) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Command::Input(what)) => input(&mut held, what),
            Ok(Command::Copied(copied)) => {
                if let Some(control) = control()
                    && let Some(message) = clipboard::outbound(shared, &copied)
                {
                    control.send_long(&message);
                }
            }
            Ok(Command::Sound(on)) => shared.sound.store(on, Ordering::Relaxed),
            // What the Mac has copied stays; there is no taking it back.
            Ok(Command::Uncopied) | Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some((wanted, at)) = resize
            && Instant::now() >= at
        {
            match control() {
                Some(control) => {
                    if wanted != asked {
                        tracing::info!(
                            "asking for {}x{} points at {}x",
                            wanted.width,
                            wanted.height,
                            wanted.scale
                        );
                        control.send(&messages::set_display_configuration(&wanted));
                        asked = wanted;
                    }
                    resize = None;
                }
                // Until the session is there the size waits.
                None if !shared.stopped() => resize = Some((wanted, Instant::now() + SETTLE)),
                None => resize = None,
            }
        }
    }
    // The session there goes on, and would keep what was held down here. Closing drops what the
    // Mac has not read yet, so it gets a moment.
    if held.holds_any() {
        input(&mut held, Input::ReleaseAll);
        thread::sleep(LET_GO);
    }
    shared.stop();
    shared.end(End::Here);
}
