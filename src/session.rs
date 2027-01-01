//! One session's window: what it holds, and what its events and the person's presses do to it.

use std::time::{Duration, Instant};

use cosmic::ApplicationExt;
use cosmic::app::Task;
use cosmic::iced::keyboard::{Key, key::Named};
use cosmic::iced::{Size, Subscription, window};
use telescope_core::computers::{Settings, Shortcuts, Size as Wanted, Sound};
use telescope_core::{Computer, Protocol, Store, Trust};
use telescope_session::{Ask, Command, Copied, Desktop, End, Event, Input, Session};

use crate::app::{App, Message, To, blocking, focus_soon};
use crate::app_connect::start_session;
use crate::clip;
use crate::connect::Attempt;
use crate::home::FIRST_ENTRY;
use crate::remote::{self, Clipboard, Found, View};
use zeroize::Zeroize as _;

/// The size a session window opens at.
pub const OPENING: (f32, f32) = (1280.0, 800.0);
/// How long to wait before each new try after the connection was lost.
const RETRY_AFTER: [u64; 5] = [1, 2, 4, 8, 15];
/// Connected this long, a session starts counting its tries anew. One that drops sooner goes on
/// counting, so that a connection which opens and closes at once is not signed into for ever.
const STEADY: Duration = Duration::from_secs(60);
/// The strip at the top edge that brings the header back in full screen, and how far below it stays.
const REVEAL_AT: f32 = 4.0;
const STAYS_WITHIN: f32 = 72.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popup {
    View,
    Clipboard,
    Sound,
    Info,
    /// The four above, in a narrow window.
    More,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Live,
    /// The connection was lost; `tries` were made so far.
    Reconnecting {
        tries: usize,
    },
    Ended(End),
}

#[derive(Clone, Debug)]
pub enum Msg {
    View(remote::Event),
    Popup(Option<Popup>),
    Shortcuts(bool),
    Mode(remote::Mode),
    CtrlAltDel,
    FullScreen,
    Clipboard(bool),
    Sound(Sound),
    HintSeen,
    /// What the clipboard here holds, read while this window had the keyboard.
    ClipRead(Option<Copied>),
    Reconnect,
    RetryNow,
    SampleStats,
    /// Time to see whether something was copied here while this window kept the keyboard.
    LookAtClipboard,
    Close,
    /// Only so that the header is drawn again.
    Redraw,
    Drag,
    Minimize,
    Maximize,
}

/// The numbers the connection popover shows.
#[derive(Clone, Default)]
pub struct Sample {
    pub at: Option<Instant>,
    pub frames: u64,
    pub bytes: u64,
    pub frames_per_second: f64,
    pub bits_per_second: f64,
}

pub struct SessionWindow {
    /// The number of the try whose events are this window's.
    pub number: u64,
    pub computer: Computer,
    attempt: Attempt,
    pub session: Option<Session>,
    pub view: Option<View>,
    /// The view of the try to reconnect, shown from its first picture on. Until then the last one stays.
    fresh: Option<View>,
    /// The view has reached the window's surface, or is about to.
    attached: bool,
    pub status: Status,
    /// Tries used up by the connection there is, and when it was made.
    tries: usize,
    connected: Instant,
    pub popup: Option<Popup>,
    pub full_screen: bool,
    pub header_shown: bool,
    pub focused: bool,
    pub size: (f32, f32),
    /// The size outside of full screen.
    pub windowed: (f32, f32),
    /// The line that says how to get the shortcuts back.
    pub hint: bool,
    pub clipboard: bool,
    pub sound: Sound,
    /// What the two clipboards held last, so that nothing goes back where it came from.
    seen: Option<Copied>,
    /// The last look taken at the clipboard here.
    clip_change: u64,
    /// Copied there while this window did not have the keyboard.
    waiting: Option<Copied>,
    pub sample: Sample,
}

pub fn shortcuts(wanted: Shortcuts) -> remote::Shortcuts {
    match wanted {
        Shortcuts::StayHere => remote::Shortcuts::Here,
        Shortcuts::GoThere => remote::Shortcuts::There,
        Shortcuts::GoThereInFullScreen => remote::Shortcuts::ThereInFullScreen,
    }
}

/// The size to ask for, for a picture with `room` in logical units on a screen of `scale`.
pub fn desktop(settings: &Settings, room: (u32, u32), scale: f32) -> Desktop {
    let scale = scale.clamp(1.0, 5.0);
    let pixels = |v: u32| (v as f32 * scale).round() as u32;
    let (width, height) = match settings.size {
        Wanted::MatchWindow => (pixels(room.0), pixels(room.1)),
        Wanted::Fixed { width, height } => (width, height),
    };
    Desktop {
        width,
        height,
        scale_percent: (scale * 100.0).round() as u32,
    }
}

/// What a new window of this computer asks for at sign-in, before there is a picture area to measure. The window
/// reports the measured one once it is drawn, and that is asked for then. A reconnect goes the same way: Windows
/// draws the desktop anew on a change of size.
pub fn first_desktop(computer: &Computer, screen: Option<Size>, scale: f32) -> Desktop {
    let (width, height) = opening(computer, screen);
    let room = (width as u32, (height - 48.0) as u32);
    desktop(&computer.settings, room, scale)
}

impl SessionWindow {
    /// VNC carries no sound; a Mac's fast mode does where it can be played.
    pub fn silent(&self) -> bool {
        self.protocol() == Protocol::Vnc
            && !(self.attempt.fast && self.attempt.mac_decoder == Some(true))
    }

    pub fn protocol(&self) -> Protocol {
        self.attempt.protocol
    }

    /// Whether this is a Mac in its fast mode.
    pub fn fast(&self) -> bool {
        self.attempt.fast
    }

    fn new(attempt: Attempt, session: Session, size: (f32, f32)) -> Self {
        let settings = attempt.computer.settings.clone();
        let view = View::new(&session);
        view.set_shortcuts(shortcuts(settings.shortcuts));
        // A fixed size can be larger than the window; shown at its own size it would be cut off.
        // A Mac draws at 1x or 2x only, so its picture is fitted to the window at other scales.
        if settings.size != Wanted::MatchWindow || attempt.fast {
            view.set_mode(remote::Mode::Fit);
        }
        SessionWindow {
            number: attempt.number,
            computer: attempt.computer.clone(),
            session: Some(session),
            view: Some(view),
            fresh: None,
            attached: false,
            status: Status::Live,
            tries: 0,
            connected: Instant::now(),
            popup: None,
            full_screen: false,
            header_shown: false,
            focused: false,
            size,
            windowed: size,
            hint: false,
            clipboard: settings.clipboard,
            sound: settings.sound,
            seen: None,
            clip_change: 0,
            waiting: None,
            sample: Sample::default(),
            attempt,
        }
    }

    pub fn command(&self, command: Command) {
        if let Some(session) = &self.session {
            // A session that ended says so with its own event.
            let _ = session.commands.send(command);
        }
    }

    /// The other computer is offered nothing from here any more.
    fn uncopy(&mut self) {
        self.seen = None;
        self.command(Command::Uncopied);
    }

    /// Whether the desktop's shortcuts go to the other computer now.
    pub fn captured(&self) -> bool {
        let Some(view) = self.view.as_ref().filter(|_| self.status == Status::Live) else {
            return false;
        };
        // A menu takes the keyboard from the picture for a moment; the switch does not move for that.
        if self.popup.is_some() {
            view.shortcuts().go_there(self.full_screen)
        } else {
            view.captured()
        }
    }

    /// The picture has the keyboard while nothing lies over it.
    fn sync_typing(&self) {
        if let Some(view) = &self.view {
            view.set_typing(self.focused && self.popup.is_none() && self.status == Status::Live);
        }
    }

    pub fn subscription(&self, window: window::Id) -> Option<Subscription<Message>> {
        let every = |seconds, msg: fn() -> Msg, window: window::Id| {
            cosmic::iced::time::every(Duration::from_secs(seconds))
                .with((window, msg))
                .map(|((window, msg), _)| Message::Session(window, msg()))
        };
        match &self.status {
            Status::Reconnecting { tries } => {
                let after = *RETRY_AFTER.get(*tries)?;
                // Only while waiting: a try under way has its session.
                self.session
                    .is_none()
                    .then(|| every(after, || Msg::RetryNow, window))
            }
            Status::Live => {
                let stats = matches!(self.popup, Some(Popup::Info | Popup::More))
                    .then(|| every(1, || Msg::SampleStats, window));
                let clipboard = (self.focused && self.clipboard)
                    .then(|| every(1, || Msg::LookAtClipboard, window));
                Some(Subscription::batch(stats.into_iter().chain(clipboard)))
            }
            Status::Ended(_) => None,
        }
    }

    fn sample_stats(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        let (frames, bytes) = session
            .stats
            .lock()
            .map(|s| (s.frames, s.bytes))
            .unwrap_or_default();
        let now = Instant::now();
        if let Some(at) = self.sample.at {
            let seconds = now.duration_since(at).as_secs_f64().max(0.001);
            self.sample.frames_per_second =
                frames.saturating_sub(self.sample.frames) as f64 / seconds;
            self.sample.bits_per_second =
                8.0 * bytes.saturating_sub(self.sample.bytes) as f64 / seconds;
        }
        (self.sample.at, self.sample.frames, self.sample.bytes) = (Some(now), frames, bytes);
    }

    /// Lets go of the window's surface, which is done before the window closes.
    pub fn detach(&self) {
        if let Some(view) = &self.view {
            view.detach();
        }
    }

    fn drop_session(&mut self) {
        self.detach();
        self.session = None;
    }

    pub fn end(&mut self, end: End) {
        self.drop_session();
        // Connecting again from here asks the keyring, or the person.
        self.attempt.password.zeroize();
        self.popup = None;
        self.status = Status::Ended(end);
        self.sync_typing();
    }
}

/// The size to open a computer's window at: the one it had, if that fits the screen.
pub fn opening(computer: &Computer, screen: Option<Size>) -> (f32, f32) {
    match (computer.window.map(|(w, h)| (w as f32, h as f32)), screen) {
        (Some((w, h)), Some(screen))
            if (400.0..=screen.width).contains(&w) && (320.0..=screen.height).contains(&h) =>
        {
            (w, h)
        }
        _ => OPENING,
    }
}

/// Remembers the size of a window that is about to close.
pub fn keep_size(app: &mut App, s: &SessionWindow) -> Task<Message> {
    let (id, size) = (
        s.computer.id.clone(),
        (s.windowed.0 as u32, s.windowed.1 as u32),
    );
    if app.computer(&id).is_none_or(|c| c.window == Some(size)) {
        return Task::none();
    }
    app.save(move |all| {
        all.edit(&id, |c| c.window = Some(size));
    })
}

/// Opens the window of a try that connected.
pub fn open(app: &mut App, attempt: Attempt, session: Session) -> Task<Message> {
    let full_screen = attempt.computer.settings.full_screen;
    let title = attempt.computer.name.clone();
    let size = opening(&attempt.computer, app.screen);
    let (id, opened) = window::open(window::Settings {
        size: Size::new(size.0, size.1),
        min_size: Some(Size::new(400.0, 320.0)),
        decorations: false,
        transparent: true,
        exit_on_close_request: false,
        platform_specific: window::settings::PlatformSpecific {
            application_id: crate::APP_ID.into(),
            ..Default::default()
        },
        ..Default::default()
    });
    app.sessions
        .insert(id, SessionWindow::new(attempt, session, size));
    let title = app.set_window_title(fl!("window-title", name = title), id);
    let mut tasks = vec![
        opened
            .map(|_| cosmic::Action::App(Message::Nothing))
            .chain(title),
    ];
    if full_screen {
        tasks.push(toggle_full_screen(app, id));
    }
    Task::batch(tasks)
}

fn toggle_full_screen(app: &mut App, id: window::Id) -> Task<Message> {
    let Some(s) = app.sessions.get_mut(&id) else {
        return Task::none();
    };
    s.full_screen = !s.full_screen;
    s.header_shown = false;
    s.popup = None;
    let full = s.full_screen;
    if let Some(view) = &s.view {
        view.set_full_screen(full);
        s.hint = s.status == Status::Live && view.shortcuts().go_there(full);
    }
    s.sync_typing();
    let mode = if full {
        window::Mode::Fullscreen
    } else {
        window::Mode::Windowed
    };
    Task::batch([window::set_mode(id, mode), redraw_soon(id)])
}

/// The desktop takes a moment to hand its shortcuts over, and says nothing to the window: draws the header again.
fn redraw_soon(id: window::Id) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        Message::Session(id, Msg::Redraw)
    })
}

/// Copies the picture out of the session and saves it for the card. Blocks.
pub fn keep_picture(store: &Store, session: &SessionWindow) {
    let Some(screen) = session.session.as_ref().map(|s| s.screen.clone()) else {
        return;
    };
    let picture = {
        let held = screen.lock();
        held.snapshot()
    };
    if store.save_picture(&session.computer.id, &picture).is_err() {
        cosmic_ext_log::warning!("picture-not-saved", "A card's picture could not be saved");
    }
}

/// Saves the card's picture away from the window's thread and then shows it.
fn keep_picture_later(app: &App, s: &SessionWindow) -> Task<Message> {
    let Some(screen) = s.session.as_ref().map(|s| s.screen.clone()) else {
        return Task::none();
    };
    let (store, id) = (app.world.store.clone(), s.computer.id.clone());
    let saved = crate::app::blocking(
        move || {
            let picture = {
                let held = screen.lock();
                held.snapshot()
            };
            store.save_picture(&id, &picture).is_ok()
        },
        |_| Message::Nothing,
    );
    saved.chain(app.load())
}

pub fn close(app: &mut App, id: window::Id) -> Task<Message> {
    let Some(mut s) = app.sessions.remove(&id) else {
        return window::close(id);
    };
    if app.sessions.is_empty() && app.put_away {
        keep_picture(&app.world.store, &s);
        s.drop_session();
        return keep_size(app, &s).chain(app.quit());
    }
    let kept = keep_picture_later(app, &s);
    let size = keep_size(app, &s);
    s.drop_session();
    Task::batch([size, kept, window::close(id)])
}

pub fn heard(app: &mut App, id: window::Id, event: Event) -> Task<Message> {
    let Some(s) = app.sessions.get_mut(&id) else {
        return Task::none();
    };
    match event {
        // Signing in again: only the certificate trusted before passes, without a question.
        Event::Ask(Ask::Trust {
            fingerprint,
            answer,
        }) => {
            let protocol = s.attempt.protocol;
            let _ = answer.send(s.computer.check(protocol, &fingerprint) == Trust::Same);
        }
        Event::Ask(Ask::NotEncrypted { answer }) => {
            let _ = answer.send(s.computer.unencrypted_ok);
        }
        Event::Ask(Ask::NotVerified { answer }) => {
            let _ = answer.send(s.computer.unverified_ok);
        }
        // The sign-in went with the session's start; a computer that wants another one now is
        // a failed sign-in, which dropping the question says.
        Event::Ask(Ask::Login { .. }) => {}
        // It was named when it first connected.
        Event::Named(_) => {}
        Event::Connected => {
            s.status = Status::Live;
            s.connected = Instant::now();
            s.sync_typing();
            return redraw_soon(id);
        }
        Event::Picture => {
            if let Some(fresh) = s.fresh.take() {
                if let Some(old) = s.view.replace(fresh) {
                    old.detach();
                }
                s.attached = false;
                s.sync_typing();
            }
            if let Some(view) = &s.view {
                view.picture_changed();
            }
        }
        Event::Pointer(pointer) => {
            if let Some(view) = s.fresh.as_ref().or(s.view.as_ref()) {
                view.set_pointer(pointer);
            }
        }
        Event::Copied(copied) => {
            if s.clipboard {
                s.seen = Some(copied.clone());
                if s.focused {
                    return clip::write(copied);
                }
                s.waiting = Some(copied);
            }
        }
        Event::Ended(end) => {
            cosmic_ext_log::info!(
                "session-ended",
                "Session ended: {}",
                crate::app::label(&end)
            );
            let tries = match s.status {
                Status::Live if s.connected.elapsed() >= STEADY => 0,
                Status::Live => s.tries,
                Status::Reconnecting { tries } => tries,
                Status::Ended(_) => return Task::none(),
            };
            let passing = match s.status {
                Status::Live => end == End::Lost,
                _ => matches!(
                    end,
                    End::Lost | End::NoAnswer | End::Refused | End::NotFound
                ),
            };
            if passing && tries < RETRY_AFTER.len() {
                // The last picture stays behind the words while it tries.
                s.popup = None;
                s.status = Status::Reconnecting { tries };
                s.sync_typing();
                let kept = keep_picture_later(app, &app.sessions[&id]);
                if let Some(s) = app.sessions.get_mut(&id) {
                    s.session = None;
                }
                return kept;
            } else if matches!(s.status, Status::Reconnecting { .. })
                && matches!(end, End::NoAnswer | End::Refused | End::NotFound)
            {
                s.end(End::Lost);
            } else if end == End::Here {
                return close(app, id);
            } else {
                let kept = keep_picture_later(app, &app.sessions[&id]);
                if let Some(s) = app.sessions.get_mut(&id) {
                    s.end(end);
                }
                return kept;
            }
        }
    }
    Task::none()
}

/// Starts the session again with the same sign-in, without asking.
fn reconnect(app: &mut App, id: window::Id) -> Task<Message> {
    let number = app.next_number();
    let world = app.world.clone();
    let (screen, scale) = (app.screen, app.scale);
    let Some(s) = app.sessions.get_mut(&id) else {
        return Task::none();
    };
    let tries = match s.status {
        Status::Reconnecting { tries } => tries + 1,
        _ => 0,
    };
    s.status = Status::Reconnecting { tries };
    s.tries = tries;
    s.number = number;
    s.attempt.number = number;
    s.attempt.worked = true;
    s.attempt.computer = s.computer.clone();
    s.attempt.computer.settings.sound = s.sound;
    // The window's size as closing it would keep it.
    s.attempt.computer.window = Some((s.windowed.0 as u32, s.windowed.1 as u32));
    let first = first_desktop(&s.attempt.computer, screen, scale);
    let (session, events) = start_session(&world, &s.attempt, first);
    let view = View::new(&session);
    if let Some(old) = &s.view {
        view.set_shortcuts(old.shortcuts());
        view.set_mode(old.mode());
    }
    view.set_full_screen(s.full_screen);
    s.fresh = Some(view);
    s.session = Some(session);
    // The new connection has been offered nothing.
    s.seen = None;
    s.clip_change = 0;
    events
}

pub fn focused(app: &mut App, id: window::Id, has: bool) -> Task<Message> {
    let Some(s) = app.sessions.get_mut(&id) else {
        return Task::none();
    };
    s.focused = has;
    s.sync_typing();
    if !has {
        s.command(Command::Input(Input::ReleaseAll));
        return Task::none();
    }
    if !s.clipboard || s.status != Status::Live {
        return redraw_soon(id);
    }
    let clip = match s.waiting.take() {
        Some(waiting) => clip::write(waiting),
        None => read_clipboard(&app.clipboard, s, id),
    };
    Task::batch([clip, redraw_soon(id)])
}

/// Looks at the clipboard here, and fetches what is new on it.
fn read_clipboard(clipboard: &Clipboard, s: &mut SessionWindow, id: window::Id) -> Task<Message> {
    match clipboard.newer(&mut s.clip_change) {
        None => Task::none(),
        Some(Found::Nothing) => {
            s.uncopy();
            Task::none()
        }
        Some(Found::Something(pending)) => blocking(
            move || pending.read(),
            move |read| Message::Session(id, Msg::ClipRead(read)),
        ),
    }
}

/// In full screen the header comes back when the pointer is at the top edge.
pub fn pointer_at(app: &mut App, id: window::Id, y: f32) {
    if let Some(s) = app.sessions.get_mut(&id)
        && s.full_screen
    {
        if y <= REVEAL_AT {
            s.header_shown = true;
        } else if y > STAYS_WITHIN && s.popup.is_none() {
            s.header_shown = false;
        }
    }
}

/// Escape closes a menu. The other keys the window keeps are the view's.
pub fn key(app: &mut App, id: window::Id, key: Key) {
    if key == Key::Named(Named::Escape)
        && let Some(s) = app.sessions.get_mut(&id)
    {
        s.popup = None;
        s.sync_typing();
    }
}

pub fn update(app: &mut App, id: window::Id, msg: Msg) -> Task<Message> {
    if matches!(msg, Msg::Close) {
        return close(app, id);
    }
    if matches!(msg, Msg::FullScreen | Msg::View(remote::Event::FullScreen)) {
        return toggle_full_screen(app, id);
    }
    // After the end the password is gone: the try starts over from the list.
    if matches!(msg, Msg::Reconnect)
        && let Some(s) = app.sessions.get(&id)
        && matches!(s.status, Status::Ended(_))
    {
        let computer = s.computer.id.clone();
        // Closing the only session must not end the app.
        app.put_away = false;
        // The list comes to the front with this window's token, so that goes before this window closes.
        let main = app
            .main()
            .map_or_else(Task::none, |main| app.raise(main, id));
        let closed = close(app, id);
        return Task::batch([main.chain(closed), app.connect(To::Card(computer))]);
    }
    if matches!(msg, Msg::Reconnect) {
        if let Some(s) = app.sessions.get_mut(&id) {
            s.status = Status::Live;
        }
        return reconnect(app, id);
    }
    if matches!(msg, Msg::RetryNow) {
        return reconnect(app, id);
    }
    let Some(s) = app.sessions.get_mut(&id) else {
        return Task::none();
    };
    match msg {
        Msg::View(event) => {
            let Some(view) = &s.view else {
                return Task::none();
            };
            view.update(&event);
            match event {
                // The first word of the view's size, or of its slower drawing, means the window is there.
                remote::Event::Room(_) | remote::Event::Software => {
                    let attach = if std::mem::replace(&mut s.attached, true) {
                        Task::none()
                    } else {
                        let view = view
                            .attach(id)
                            .map(move |e| cosmic::Action::App(Message::Session(id, Msg::View(e))));
                        app.clipboard.attach(id).chain(view)
                    };
                    if let remote::Event::Room(room) = event
                        && s.computer.settings.size == Wanted::MatchWindow
                    {
                        s.command(Command::Resize(room));
                    }
                    return attach;
                }
                // The window may have had the keyboard before there was a look at the clipboard.
                remote::Event::Attached if s.focused && s.clipboard && s.status == Status::Live => {
                    let read = read_clipboard(&app.clipboard, s, id);
                    return Task::batch([read, redraw_soon(id)]);
                }
                _ => return redraw_soon(id),
            }
        }
        Msg::Popup(popup) => {
            s.popup = if s.popup == popup { None } else { popup };
            s.sync_typing();
            if s.popup.is_some() {
                s.sample = Sample::default();
                s.sample_stats();
                return focus_soon(FIRST_ENTRY.clone());
            }
        }
        Msg::Shortcuts(there) => {
            if let Some(view) = &s.view {
                view.set_shortcuts(if there {
                    remote::Shortcuts::There
                } else {
                    remote::Shortcuts::Here
                });
            }
            s.hint = there;
            // Pressing the switch took the keyboard from the picture.
            s.sync_typing();
            return redraw_soon(id);
        }
        Msg::Mode(mode) => {
            if let Some(view) = &s.view {
                view.set_mode(mode);
            }
            s.popup = None;
            s.sync_typing();
        }
        Msg::CtrlAltDel => {
            // Ctrl, Alt, Delete, as key codes and keysyms.
            for down in [true, false] {
                for (code, keysym) in [(29, 0xFFE3), (56, 0xFFE9), (111, 0xFFFF)] {
                    s.command(Command::Input(Input::Key { code, keysym, down }));
                }
            }
            s.popup = None;
            s.sync_typing();
        }
        Msg::Clipboard(on) => {
            s.clipboard = on;
            s.waiting = None;
            if !on {
                s.uncopy();
                s.clip_change = 0;
            }
        }
        Msg::Sound(sound) => {
            // Playing there is asked for at sign-in; here the sound can only stop and start.
            s.sound = sound;
            s.command(Command::Sound(sound == Sound::PlayHere));
            s.popup = None;
            s.sync_typing();
        }
        Msg::HintSeen => {
            s.hint = false;
            s.sync_typing();
        }
        Msg::Redraw => {}
        Msg::ClipRead(read) => match read {
            Some(copied) => {
                if s.clipboard && s.focused && s.seen.as_ref() != Some(&copied) {
                    s.seen = Some(copied.clone());
                    s.command(Command::Copied(copied));
                }
            }
            None => s.uncopy(),
        },
        Msg::SampleStats => s.sample_stats(),
        Msg::LookAtClipboard if s.focused && s.clipboard && s.status == Status::Live => {
            return read_clipboard(&app.clipboard, s, id);
        }
        Msg::LookAtClipboard => {}
        Msg::Drag => return window::drag(id),
        Msg::Minimize => return window::minimize(id, true),
        Msg::Maximize => return window::toggle_maximize(id),
        Msg::Close | Msg::FullScreen | Msg::Reconnect | Msg::RetryNow => {}
    }
    Task::none()
}
