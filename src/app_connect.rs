//! Connecting: from the click on a computer until its session window.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use cosmic::Application;
use cosmic::app::Task;
use cosmic::iced::futures::channel::mpsc;
use cosmic::iced::platform_specific::shell::commands::activation;
use cosmic::iced::window;
use cosmic::widget;
use telescope_core::computers::Sound;
use telescope_core::probe::Offer;
use telescope_core::secrets::{KeyringError, Password};
use telescope_core::{Address, Computer, Kind, Protocol};
use telescope_session::{Command, Desktop, Event, Session, net};

use crate::app::{
    App, CardState, Message, To, WAKE_WAIT, blocking, focus_soon, label, now, same_host,
};
use crate::connect::{self, Attempt, Next, Stage};
use crate::session;
use crate::world::World;
use crate::{dialogs, drawer, remote};

impl App {
    pub(crate) fn connect(&mut self, to: To) -> Task<Message> {
        let computer = match &to {
            To::Card(id) => self.computer(id).cloned(),
            To::Nearby(i) => self.nearby.get(*i).and_then(|n| {
                if let Some(saved) = self.computers.list().iter().find(|c| same_host(c, n)) {
                    return Some(saved.clone());
                }
                let address = Address::parse(&n.host).ok()?;
                let mut computer = Computer::new(n.name.clone(), &address).ok()?;
                computer.kind = n.kind;
                Some(computer)
            }),
            To::Typed => match Address::parse(&self.address) {
                Ok(address) => self
                    .computers
                    .list()
                    .iter()
                    .find(|c| c.address == address.host && c.port == address.port)
                    .cloned()
                    .or_else(|| Computer::new(address.host.clone(), &address).ok()),
                Err(_) => {
                    self.address_bad = true;
                    return Task::none();
                }
            },
        };
        let Some(computer) = computer else {
            return Task::none();
        };
        // Connecting to a computer that was just removed brings it back.
        if self
            .removed
            .as_ref()
            .is_some_and(|(_, id)| *id == computer.id)
        {
            let _ = self.update(Message::Undo);
        }
        self.card_menu = None;
        self.drawer = None;
        // One window per computer.
        if let Some((&window, _)) = self
            .sessions
            .iter()
            .find(|(_, s)| s.computer.id == computer.id)
        {
            return self.raise_from_list(window);
        }
        self.numbers += 1;
        let mut attempt = Attempt::new(self.numbers, computer);
        attempt.mac_decoder = self.world.backend.fast_mac();
        if self.states.get(&attempt.computer.id) == Some(&CardState::Asleep) {
            attempt.stage = Stage::Asleep { tried: false };
            self.attempt = Some(attempt);
            return focus_soon(dialogs::PRIMARY.clone());
        }
        let task = self.look_for(&attempt);
        self.attempt = Some(attempt);
        task
    }

    /// Brings a window to the front. Wayland takes that only with a token, which `asking`, the window that got the
    /// press, is given.
    pub(crate) fn raise(&self, window: window::Id, asking: window::Id) -> Task<Message> {
        activation::request_token(Some(crate::APP_ID.to_owned()), Some(asking)).then(move |token| {
            token.map_or_else(Task::none, |token| activation::activate(window, token))
        })
    }

    fn raise_from_list(&self, window: window::Id) -> Task<Message> {
        self.main()
            .map_or_else(Task::none, |main| self.raise(window, main))
    }

    pub(crate) fn look_for(&self, attempt: &Attempt) -> Task<Message> {
        let (backend, address, number) = (
            self.world.backend.clone(),
            attempt.computer.target(),
            attempt.number,
        );
        let fast: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.fast() && !matches!(s.status, session::Status::Ended(_)))
            .map(|(&window, s)| (window, s.computer.target()))
            .collect();
        blocking(
            move || {
                let offer = backend.look(&address);
                (offer, same_mac(&address, &fast))
            },
            move |(offer, open)| Message::Offered(number, offer, open),
        )
    }

    /// Does what the try asks for next.
    pub(crate) fn next(&mut self, next: Next) -> Task<Message> {
        let Some(attempt) = &mut self.attempt else {
            return Task::none();
        };
        match next {
            // A Mac takes one fast session: the window that has it comes to the front.
            Next::ReadPassword if attempt.wants_fast() && attempt.open_window.is_some() => {
                let window = attempt.open_window;
                self.attempt = None;
                window.map_or_else(Task::none, |w| self.raise_from_list(w))
            }
            Next::ReadPassword => {
                let (backend, id, protocol, number) = (
                    self.world.backend.clone(),
                    attempt.computer.id.clone(),
                    attempt.protocol,
                    attempt.number,
                );
                blocking(
                    move || backend.password(&id, Some(protocol)),
                    move |read| Message::PasswordRead(number, read),
                )
            }
            Next::Start => self.start(),
            Next::Nothing => match &attempt.stage {
                Stage::SignIn { .. } => {
                    focus_soon(if attempt.asks_name && attempt.user.is_empty() {
                        dialogs::NAME.clone()
                    } else {
                        dialogs::PASSWORD.clone()
                    })
                }
                _ => focus_soon(dialogs::PRIMARY.clone()),
            },
        }
    }

    /// Starts the session of the try under way.
    pub(crate) fn start(&mut self) -> Task<Message> {
        let Some(attempt) = &mut self.attempt else {
            return Task::none();
        };
        // A new number: what an earlier session of this try still says is not for this one.
        self.numbers += 1;
        attempt.number = self.numbers;
        attempt.stage = Stage::Connecting;
        attempt.fast = attempt.wants_fast();
        let desktop = session::first_desktop(&attempt.computer, self.screen, self.scale);
        let (session, events) = start_session(&self.world, attempt, desktop);
        attempt.session = Some(session);
        events
    }

    #[cfg(debug_assertions)]
    pub(crate) fn update_start(&mut self) -> Task<Message> {
        self.start()
    }

    pub(crate) fn heard(&mut self, number: u64, event: Event) -> Task<Message> {
        if let Some(attempt) = connect::current(&mut self.attempt, number) {
            return match event {
                Event::Ask(telescope_session::Ask::Trust {
                    fingerprint,
                    answer,
                }) => {
                    attempt.ask_trust(fingerprint, answer);
                    match attempt.stage {
                        Stage::Trust { old: Some(_), .. } => focus_soon(dialogs::CANCEL.clone()),
                        Stage::Trust { .. } => focus_soon(dialogs::PRIMARY.clone()),
                        _ => Task::none(),
                    }
                }
                Event::Ask(telescope_session::Ask::Login { name, answer }) => {
                    attempt.ask_login(name, answer);
                    self.next(Next::Nothing)
                }
                Event::Ask(telescope_session::Ask::NotEncrypted { answer }) => {
                    attempt.ask_unencrypted(answer);
                    match attempt.stage {
                        Stage::Unsafe { .. } => focus_soon(dialogs::CANCEL.clone()),
                        _ => Task::none(),
                    }
                }
                Event::Ask(telescope_session::Ask::NotVerified { answer }) => {
                    attempt.ask_unverified(answer);
                    focus_soon(dialogs::CANCEL.clone())
                }
                // A name the person gave stays.
                Event::Named(name) => {
                    if attempt.computer.name == attempt.computer.address {
                        attempt.computer.name = name;
                    }
                    Task::none()
                }
                Event::Connected => self.connected(),
                Event::Ended(end) => {
                    cosmic_ext_log::info!("connect-ended", "Connecting ended: {}", label(&end));
                    if attempt.fall_back(&end) {
                        cosmic_ext_log::info!(
                            "mac-fast-failed",
                            "The fast mode failed; connecting the plain way"
                        );
                        return self.start();
                    }
                    attempt.ended(&end);
                    self.next(Next::Nothing)
                }
                _ => Task::none(),
            };
        }
        let window = self
            .sessions
            .iter()
            .find(|(_, s)| s.number == number)
            .map(|(&w, _)| w);
        match window {
            Some(window) => session::heard(self, window, event),
            None => Task::none(),
        }
    }

    /// The try became a session: it is written down, its password kept, and its window opened.
    pub(crate) fn connected(&mut self) -> Task<Message> {
        let Some(mut attempt) = self.attempt.take() else {
            return Task::none();
        };
        let Some(live) = attempt.session.take() else {
            return Task::none();
        };
        attempt.computer.last_protocol = Some(attempt.protocol);
        attempt.computer.last_seen = Some(now());
        attempt.computer.user = attempt.user.clone();
        attempt.note_fast();
        if attempt.computer.kind == Kind::Unknown && attempt.protocol == Protocol::Rdp {
            attempt.computer.kind = Kind::Windows;
        }
        self.states
            .insert(attempt.computer.id.clone(), CardState::Ready);
        self.address.clear();
        let computer = attempt.computer.clone();
        let saved = self.save(move |all| {
            all.add(computer.clone());
            all.edit(&computer.id, |c| {
                if c.name == c.address {
                    c.name = computer.name.clone();
                }
                c.user = computer.user.clone();
                c.kind = computer.kind;
                c.unencrypted_ok = computer.unencrypted_ok;
                c.unverified_ok = computer.unverified_ok;
                c.mac_fast = computer.mac_fast;
                c.last_protocol = computer.last_protocol;
                c.last_seen = computer.last_seen;
            });
        });
        let backend = self.world.backend.clone();
        let (id, name) = (attempt.computer.id.clone(), attempt.computer.name.clone());
        let (remember, had) = (attempt.remember, attempt.saved_password);
        let protocol = attempt.protocol;
        let password = Password::new(attempt.password.to_string());
        let password_kept = blocking(
            move || {
                // A computer that asks for none has none to keep.
                if remember && !password.expose().is_empty() {
                    let label = format!("Telescope: {name}");
                    backend.save_password(&id, protocol, &label, &password)
                } else if had {
                    backend.forget_password(&id, Some(protocol))
                } else {
                    Ok(())
                }
            },
            |done| match done {
                Ok(()) => Message::Nothing,
                Err(KeyringError::Locked | KeyringError::Dismissed) => {
                    Message::Toast(fl!("toast-password-locked"))
                }
                Err(_) => Message::Toast(fl!("toast-password-not-saved")),
            },
        );
        let (backend, host, number) = (
            self.world.backend.clone(),
            attempt.computer.address.clone(),
            attempt.number,
        );
        let learned = blocking(
            move || backend.hardware_address(&host),
            move |hardware| Message::Learned(number, hardware),
        );
        let opened = session::open(self, attempt, live);
        Task::batch([saved, password_kept, learned, opened])
    }

    /// What the dialogs of a try and its own lookups send.
    pub(crate) fn try_message(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Offered(number, offer, open) => {
                if let Some(id) =
                    connect::current(&mut self.attempt, number).map(|a| a.computer.id.clone())
                {
                    self.note(id, offer);
                }
                let Some(a) = connect::current(&mut self.attempt, number) else {
                    return Task::none();
                };
                if let Stage::Waking { since } = a.stage
                    && offer == Offer::NoAnswer
                    && since.elapsed() < WAKE_WAIT
                {
                    return Task::none();
                }
                if a.computer.kind == Kind::Unknown && offer.kind() != Kind::Unknown {
                    a.computer.kind = offer.kind();
                }
                a.open_window = open;
                let next = a.offer(offer);
                return self.next(next);
            }
            Message::PasswordRead(number, read) => {
                let Some(a) = connect::current(&mut self.attempt, number) else {
                    return Task::none();
                };
                let next = a.password_read(read);
                return self.next(next);
            }
            Message::Heard(number, heard) => {
                let event = heard.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(event) = event {
                    return self.heard(number, event);
                }
            }
            Message::User(user) => {
                if let Some(a) = &mut self.attempt {
                    a.user = user;
                }
            }
            Message::PasswordTyped(password) => {
                if let Some(a) = &mut self.attempt {
                    a.password = password.into();
                }
            }
            Message::ShowPassword => {
                if let Some(Stage::SignIn { show, .. }) =
                    self.attempt.as_mut().map(|a| &mut a.stage)
                {
                    *show = !*show;
                }
            }
            Message::HowToCheck => {
                if let Some(Stage::Trust { how, .. }) = self.attempt.as_mut().map(|a| &mut a.stage)
                {
                    *how = !*how;
                }
            }
            Message::CopyCheck => {
                let copied = self.toast(fl!("copied"));
                let command = telescope_session::Copied::Text(dialogs::WINDOWS_CHECK.into());
                return Task::batch([copied, crate::clip::write(command)]);
            }
            Message::Remember(remember) => {
                if let Some(a) = &mut self.attempt {
                    a.remember = remember;
                }
            }
            Message::SignIn
                if self.attempt.as_ref().is_some_and(|a| {
                    matches!(a.stage, Stage::SignIn { .. }) && a.can_sign_in()
                }) =>
            {
                // The session may be waiting for it, or a new one is started with it.
                if self.attempt.as_mut().is_some_and(Attempt::answer_login) {
                    return Task::none();
                }
                return self.start();
            }
            Message::UnsafeYes => {
                if let Some(a) = &mut self.attempt {
                    a.allow_unsafe();
                }
            }
            Message::TrustYes => {
                if let Some(a) = &mut self.attempt {
                    let _ = a.trust(&self.world.store);
                    let focus = focus_soon(dialogs::PRIMARY.clone());
                    return Task::batch([focus, self.load()]);
                }
            }
            Message::Which(protocol, port) => {
                if let Some(a) = &mut self.attempt {
                    let next = a.choose(protocol, port);
                    return self.next(next);
                }
            }
            Message::Cancel => {
                self.attempt = None;
                self.new = None;
            }
            Message::WakeAttempt => {
                if let Some(a) = &mut self.attempt
                    && let Some(hardware) = a.computer.hardware
                {
                    a.stage = Stage::Waking {
                        since: Instant::now(),
                    };
                    let backend = self.world.backend.clone();
                    return blocking(
                        move || backend.wake(hardware).is_ok(),
                        |ok| {
                            if ok {
                                Message::Nothing
                            } else {
                                Message::Toast(fl!("toast-wake-failed"))
                            }
                        },
                    );
                }
            }
            Message::Retry => {
                if let Some(a) = &mut self.attempt {
                    self.numbers += 1;
                    a.number = self.numbers;
                    a.stage = Stage::Looking;
                    let a = self.attempt.as_ref().expect("set above");
                    return self.look_for(a);
                }
            }
            Message::EditAddress => {
                let Some(computer) = self.attempt.take().map(|a| a.computer) else {
                    return Task::none();
                };
                if self.computer(&computer.id).is_some() {
                    return self.update(Message::ComputerSettings(computer.id));
                }
                // Typed in and not saved: back into the field it came from.
                self.address = drawer::address_of(&computer);
                return widget::text_input::focus(self.address_id.clone());
            }
            _ => {}
        }
        Task::none()
    }
}

/// The window in `fast` whose Mac is the one at `address`, under whatever name it was saved. The fast mode goes to a
/// name's first IPv4 address. Blocks.
fn same_mac(address: &Address, fast: &[(window::Id, Address)]) -> Option<window::Id> {
    let ip = |a: &Address| {
        let port = a.port.unwrap_or(Protocol::Vnc.default_port());
        net::addresses(&a.host, port)
            .ok()?
            .find(|found| found.is_ipv4())
            .map(|found| found.ip())
    };
    if fast.is_empty() {
        return None;
    }
    let wanted = ip(address)?;
    fast.iter()
        .find(|(_, a)| ip(a) == Some(wanted))
        .map(|&(window, _)| window)
}

/// An event on its way to the window, which takes it out.
type Heard = Arc<Mutex<Option<Event>>>;

/// Starts the session of a try and gives its events as messages.
pub fn start_session(
    world: &World,
    attempt: &Attempt,
    desktop: Desktop,
) -> (Session, Task<Message>) {
    let (tx, rx) = mpsc::unbounded();
    // Pointers and copied things can be large and come faster than the window takes them. Only the
    // last of each counts, so one that still waits is replaced.
    let mut waiting: [Heard; 2] = Default::default();
    let number = attempt.number;
    let sound = attempt.computer.settings.sound;
    let target = remote::Target {
        play_there: sound == Sound::PlayThere,
        password_worked: attempt.worked,
        host: attempt.computer.address.clone(),
        port: attempt.port,
        fingerprint: attempt
            .computer
            .fingerprint(attempt.protocol)
            .map(str::to_owned),
        unencrypted_ok: attempt.computer.unencrypted_ok && attempt.earlier_yes_counts(),
        unverified_ok: attempt.computer.unverified_ok && attempt.earlier_yes_counts(),
        fast: attempt.fast,
    };
    let session = world.backend.start(
        attempt.protocol,
        target,
        attempt.login(),
        desktop,
        Box::new(move |event| {
            let last = match &event {
                Event::Pointer(_) => Some(&mut waiting[0]),
                Event::Copied(_) => Some(&mut waiting[1]),
                _ => None,
            };
            if let Some(last) = &last
                && let Some(waits) = &mut *last.lock().unwrap_or_else(PoisonError::into_inner)
            {
                *waits = event;
                return;
            }
            let heard = Arc::new(Mutex::new(Some(event)));
            if let Some(last) = last {
                *last = Arc::clone(&heard);
            }
            let _ = tx.unbounded_send(heard);
        }),
    );
    // Sound is on until the session is told otherwise.
    if sound != Sound::PlayHere {
        let _ = session.commands.send(Command::Sound(false));
    }
    let events = cosmic::iced::Task::stream(rx)
        .map(move |heard| cosmic::Action::App(Message::Heard(number, heard)));
    (session, events)
}
