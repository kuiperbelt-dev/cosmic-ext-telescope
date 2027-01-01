//! A session with Macs, Linux and other computers that share their screen with VNC: our own client
//! of the RFB protocol.

mod auth;
mod clipboard;
mod connect;
mod decode;
mod input;
mod link;
mod session;
mod wire;

use std::net::{Shutdown, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use telescope_session::net::Cut;
use telescope_session::{Command, Desktop, End, Event, Input, Login, Screen, Session, Stats};

use crate::link::{Link, lock};

/// A new size is asked for once it stopped changing for this long.
const SETTLE: Duration = Duration::from_millis(250);
/// How long a new size waits for the server to say that it takes one.
const PATIENCE: Duration = Duration::from_secs(10);

/// The computer to connect to.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    /// The certificate's SHA-256 trusted before, as `AB:CD:…`. A computer that has one is not
    /// talked to without a certificate.
    pub fingerprint: Option<String>,
    /// The person said before that an unencrypted connection to this computer is all right.
    pub unencrypted_ok: bool,
    /// The same for a computer that encrypts and has no certificate to tell it by.
    pub unverified_ok: bool,
    /// This password has signed in before.
    pub password_worked: bool,
}

type Callback = Box<dyn FnMut(Event) + Send>;

/// What the server said it can do, as far as sending goes.
#[derive(Default)]
struct Offered {
    qemu_keys: bool,
    extended_mouse: bool,
    /// Its locks: bit 0 scroll, 1 num, 2 caps.
    leds: Option<u8>,
    /// Its first screen, when it takes a new size.
    screens: Option<Screens>,
    size: (u32, u32),
}

#[derive(Clone, Copy)]
struct Screens {
    id: u32,
    flags: u32,
}

/// What the session's threads share.
struct Shared {
    /// Gone once the end was told: nothing comes after it.
    events: Mutex<Option<Callback>>,
    canceled: AtomicBool,
    /// The socket while signing in, so that canceling can interrupt it.
    connecting: Mutex<Option<TcpStream>>,
    cut: Cut,
    /// Set once signed in. Input goes nowhere before.
    link: Mutex<Option<Arc<Link>>>,
    apple: AtomicBool,
    offered: Mutex<Offered>,
    clipboard: Mutex<clipboard::Clipboard>,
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

/// Starts connecting and returns at once. Everything else arrives through `events`, on other
/// threads, and ends with [`Event::Ended`]. A `login` with nothing in it is asked for once the
/// server said what it wants. VNC has no way to say how large the desktop should draw, and
/// `desktop` is asked for only as the window reports it.
pub fn start(target: Target, login: Login, desktop: Desktop, events: Callback) -> Session {
    let (commands, from_window) = mpsc::channel();
    let shared = Arc::new(Shared {
        events: Mutex::new(Some(events)),
        canceled: AtomicBool::new(false),
        connecting: Mutex::new(None),
        cut: Cut::default(),
        link: Mutex::new(None),
        apple: AtomicBool::new(false),
        offered: Mutex::default(),
        clipboard: Mutex::default(),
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
    let spawned = thread::Builder::new()
        .name("vnc-session".into())
        .spawn(move || {
            let shared = at_work;
            let run = AssertUnwindSafe(|| serve(&shared, &target, &login));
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
        .name("vnc-input".into())
        .spawn(move || dispatch(&at_hand, &from_window, desktop));
    if let Err(error) = spawned.and(dispatching) {
        shared.end(End::Failed(error.to_string()));
    }
    session
}

fn serve(shared: &Shared, target: &Target, login: &Login) -> End {
    let connected = match connect::connect(shared, target, login) {
        Ok(connected) => connected,
        Err(end) => return end,
    };
    shared.apple.store(connected.apple, Ordering::Relaxed);
    lock(&shared.offered).size = (connected.width, connected.height);
    {
        let mut stats = lock(&shared.stats);
        stats.unencrypted = !connected.encrypted;
        stats.unverified = connected.unverified;
    }
    *lock(&shared.link) = Some(Arc::clone(&connected.link));
    lock(&shared.connecting).take();
    if shared.canceled() {
        return End::Here;
    }
    shared.emit(Event::Connected);
    session::run(shared, connected)
}

/// Sends what the window asks for, straight from here: nothing waits behind the picture.
fn dispatch(shared: &Shared, commands: &Receiver<Command>, desktop: Desktop) {
    let mut held = input::State::default();
    // The size wanted, when to ask for it, and until when to keep trying.
    let now = Instant::now();
    let mut resize = Some((desktop, now + SETTLE, now + PATIENCE));
    let send = |data: &[u8]| {
        let link = lock(&shared.link).clone();
        if let Some(link) = link.filter(|_| !data.is_empty()) {
            // A broken connection is noticed by the reader.
            let _ = link.send(data);
        }
    };
    loop {
        let command = match resize {
            Some((_, at, _)) => commands.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match command {
            Ok(Command::Input(input)) => {
                if lock(&shared.link).is_none() {
                    continue;
                }
                held.apple = shared.apple.load(Ordering::Relaxed);
                let data = held.messages(input, &mut lock(&shared.offered));
                send(&data);
            }
            Ok(Command::Resize(desktop)) => {
                let now = Instant::now();
                resize = Some((desktop, now + SETTLE, now + PATIENCE));
            }
            Ok(Command::Copied(copied)) => {
                let data = lock(&shared.clipboard).copied(copied);
                send(&data.unwrap_or_default());
            }
            Ok(Command::Uncopied) => {
                let data = lock(&shared.clipboard).uncopied();
                send(&data.unwrap_or_default());
            }
            // VNC carries no sound.
            Ok(Command::Sound(_)) => {}
            Ok(Command::Disconnect) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some((desktop, at, until)) = resize
            && Instant::now() >= at
        {
            let offered = lock(&shared.offered);
            let size = (
                desktop.width.min(connect::LARGEST),
                desktop.height.min(connect::LARGEST),
            );
            match offered.screens {
                Some(screens) => {
                    let data = (size != offered.size && size.0 > 0 && size.1 > 0)
                        .then(|| set_desktop_size(size, screens));
                    drop(offered);
                    send(&data.unwrap_or_default());
                    resize = None;
                }
                None => {
                    let now = Instant::now();
                    // The patience starts with the session, not with the sign-in.
                    let until = if lock(&shared.link).is_none() {
                        now + PATIENCE
                    } else {
                        until
                    };
                    resize = (now < until).then_some((desktop, now + SETTLE, until));
                }
            }
        }
    }
    // The session there goes on, and would keep what was held down here.
    let data = held.messages(Input::ReleaseAll, &mut lock(&shared.offered));
    send(&data);
    shared.canceled.store(true, Ordering::SeqCst);
    if let Some(socket) = lock(&shared.connecting).take() {
        let _ = socket.shutdown(Shutdown::Both);
    }
    if let Some(link) = lock(&shared.link).clone() {
        link.close();
    }
    shared.end(End::Here);
}

/// One screen of the size wanted, keeping the id and flags of the one there.
fn set_desktop_size((width, height): (u32, u32), screen: Screens) -> Vec<u8> {
    let (width, height) = ((width as u16).to_be_bytes(), (height as u16).to_be_bytes());
    let mut message = vec![251, 0];
    message.extend(width);
    message.extend(height);
    message.extend([1, 0]);
    message.extend(screen.id.to_be_bytes());
    message.extend([0; 4]);
    message.extend(width);
    message.extend(height);
    message.extend(screen.flags.to_be_bytes());
    message
}
