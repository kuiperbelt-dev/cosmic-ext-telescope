//! A session with Windows and other RDP computers, on IronRDP.

mod clipboard;
mod connect;
mod h264;
mod input;
mod keys;
mod layouts;
mod link;
mod picture;
mod session;
mod sound;

use std::net::{Shutdown, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use ironrdp_pdu::input::fast_path::FastPathInputEvent;

use telescope_session::net::Cut;
use telescope_session::{Command, Desktop, End, Event, Input, Login, Screen, Session, Stats};

use crate::link::{Link, Wake, lock};

pub use layouts::windows_layout;

/// The computer to connect to.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    /// The certificate's SHA-256 trusted before, as `AB:CD:…`.
    pub fingerprint: Option<String>,
    /// Sound is to stay on the other computer. Settled when signing in.
    pub play_there: bool,
    /// This password has signed in before, so a connection that drops while signing in is a lost
    /// one and says nothing against the password.
    pub password_worked: bool,
    /// The Windows keyboard identifier of the layout in use here, from [`windows_layout`].
    pub keyboard_layout: u32,
}

type Callback = Box<dyn FnMut(Event) + Send>;

/// What the session's threads share.
struct Shared {
    /// Gone once the end was told: nothing comes after it.
    events: Mutex<Option<Callback>>,
    canceled: AtomicBool,
    /// The socket while signing in, so that canceling can interrupt it.
    connecting: Mutex<Option<TcpStream>>,
    /// Set once signed in and the certificate trusted. Input goes nowhere before.
    link: Mutex<Option<Arc<Link>>>,
    sound: Arc<AtomicBool>,
    cut: Cut,
    screen: Screen,
    stats: Arc<Mutex<Stats>>,
}

impl Shared {
    fn emit(&self, event: Event) {
        if let Some(events) = lock(&self.events).as_mut() {
            events(event);
        }
    }

    fn end(&self, end: End) {
        let events = lock(&self.events).take();
        if let Some(mut events) = events {
            events(Event::Ended(end));
        }
    }

    fn canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
    }
}

/// Starts connecting and returns at once. Everything else arrives through `events`, on other threads,
/// and ends with [`Event::Ended`].
pub fn start(target: Target, login: Login, desktop: Desktop, events: Callback) -> Session {
    let (commands, from_window) = mpsc::channel();
    let (wake, woken) = mpsc::channel();
    let shared = Arc::new(Shared {
        events: Mutex::new(Some(events)),
        canceled: AtomicBool::new(false),
        connecting: Mutex::new(None),
        link: Mutex::new(None),
        sound: Arc::new(AtomicBool::new(true)),
        cut: Cut::default(),
        screen: Screen::default(),
        stats: Arc::default(),
    });
    let session = Session {
        commands,
        screen: shared.screen.clone(),
        stats: Arc::clone(&shared.stats),
        cut: shared.cut.clone(),
    };

    let at_work = Arc::clone(&shared);
    let to_self = wake.clone();
    let spawned = thread::Builder::new()
        .name("rdp-session".into())
        .spawn(move || {
            let shared = at_work;
            let run =
                AssertUnwindSafe(|| session::run(&shared, target, login, desktop, to_self, woken));
            let end = catch_unwind(run).unwrap_or_else(|_| End::Failed("the session broke".into()));
            // The copy kept for canceling would hold the connection open.
            lock(&shared.connecting).take();
            if let Some(link) = lock(&shared.link).take() {
                link.close();
            }
            shared.cut.release();
            let end = if shared.canceled() { End::Here } else { end };
            tracing::info!(?end, "session ended");
            shared.end(end);
        });
    let at_hand = Arc::clone(&shared);
    let dispatching = thread::Builder::new()
        .name("rdp-input".into())
        .spawn(move || dispatch(&at_hand, &from_window, &wake));
    if let Err(error) = spawned.and(dispatching) {
        shared.end(End::Failed(error.to_string()));
    }
    session
}

/// Sends input straight to the connection and hands everything else to the session thread.
fn dispatch(shared: &Shared, commands: &Receiver<Command>, wake: &Sender<Wake>) {
    let mut held = input::State::default();
    while let Ok(command) = commands.recv() {
        match command {
            Command::Input(input) => {
                let link = lock(&shared.link).clone();
                let Some(link) = link else { continue };
                send(&link, &held.events(input));
            }
            Command::Sound(on) => shared.sound.store(on, Ordering::Relaxed),
            Command::Disconnect => {
                // The session there goes on, and would keep what was held down here.
                let link = lock(&shared.link).clone();
                if let Some(link) = link {
                    send(&link, &held.events(Input::ReleaseAll));
                }
                if lock(&shared.link).is_none() {
                    shared.canceled.store(true, Ordering::SeqCst);
                    if let Some(socket) = lock(&shared.connecting).take() {
                        let _ = socket.shutdown(Shutdown::Both);
                    }
                    shared.end(End::Here);
                }
                let _ = wake.send(Wake::Command(Command::Disconnect));
            }
            other => drop(wake.send(Wake::Command(other))),
        }
    }
}

pub(crate) fn send(link: &Link, events: &[FastPathInputEvent]) {
    if events.is_empty() {
        return;
    }
    match ironrdp_session::encode_fastpath_input(events) {
        // A broken connection is noticed by the reader.
        Ok(frames) => frames.into_iter().for_each(|f| drop(link.send_input(f))),
        Err(error) => tracing::warn!(%error, "input"),
    }
}
