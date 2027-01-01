//! The application: the list of computers in the main window, the tries to connect, and one window per session.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use cosmic::app::{Core, Task};
use cosmic::iced::futures::channel::{mpsc, oneshot};
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::platform_specific::shell::commands::activation;
use cosmic::iced::{Subscription, event, mouse, window};
use cosmic::widget::about::About;
use cosmic::widget::menu::key_bind::{KeyBind, Modifier};
use cosmic::widget::{self, image, toaster};
use cosmic::{Application, ApplicationExt, Element};
use cosmic_ext_parts::menus::Menus;
use telescope_core::nearby::{Found, Nearby};
use telescope_core::probe::Offer;
use telescope_core::secrets::{KeyringError, Password};
use telescope_core::wake::HardwareAddress;
use telescope_core::{Address, Computer, Computers, Id, Protocol, Store};
use telescope_session::{End, Event};

use crate::connect::{Attempt, Stage};
use crate::drawer::{self, Drawer, Setting};
use crate::session::{self, SessionWindow};
use crate::world::World;
use crate::{dialogs, home, session_view};

/// How often the computers in view are asked whether they answer.
const LOOK_EVERY: Duration = Duration::from_secs(120);
/// How long a woken computer has to answer.
pub const WAKE_WAIT: Duration = Duration::from_secs(90);

/// What the card says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardState {
    Checking,
    Ready,
    Asleep,
    NoAnswer,
    SharingOff,
}

/// What the person asked to connect to.
#[derive(Clone, Debug)]
pub enum To {
    Card(Id),
    Nearby(usize),
    Typed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    New,
    Quit,
    Undo,
    Search,
    ComputerSettings,
    Delete,
    Refresh,
    ShowNearby,
    ShowPictures,
    Settings,
    Shortcuts,
    About,
}

impl cosmic::widget::menu::Action for MenuAction {
    type Message = Message;
    fn message(&self) -> Message {
        Message::Menu(*self)
    }
}

pub fn keybinds() -> HashMap<KeyBind, MenuAction> {
    let ctrl = |c: &str| KeyBind {
        modifiers: vec![Modifier::Ctrl],
        key: Key::Character(c.into()),
    };
    let alone = |key| KeyBind {
        modifiers: vec![],
        key: Key::Named(key),
    };
    HashMap::from([
        (ctrl("n"), MenuAction::New),
        (ctrl("q"), MenuAction::Quit),
        (ctrl("z"), MenuAction::Undo),
        (ctrl("f"), MenuAction::Search),
        (alone(Named::Delete), MenuAction::Delete),
        (alone(Named::F5), MenuAction::Refresh),
        (ctrl(","), MenuAction::Settings),
        (ctrl("?"), MenuAction::Shortcuts),
    ])
}

pub type Heard = Arc<Mutex<Option<Event>>>;

#[derive(Clone)]
pub enum Message {
    Surface(cosmic::surface::Action<Message>),
    Menu(MenuAction),
    Key {
        window: window::Id,
        key: Key,
        modifiers: Modifiers,
        captured: bool,
        repeat: bool,
    },
    CloseRequested(window::Id),
    Focused(window::Id),
    Screen(Option<cosmic::iced::Size>),
    Scale(window::Id, f32),
    Unfocused(window::Id),
    Pointer(window::Id, f32),
    Loaded(Result<Computers, ()>, Vec<(Id, image::Handle)>),
    Tick,
    Looked(Id, Offer),
    Nearby(Found),

    Address(String),
    ClearAddress,
    Connect(To),
    CardMenu(Option<Id>),
    Wake(Id),
    Remove(Id),
    Undo,
    Forgotten(u64),
    ComputerSettings(Id),
    Set(Id, Setting),
    ForgetPassword(Id),
    /// The keyring kept a password; `true` when its computer was to be removed with it.
    NotForgotten(Id, bool),
    PasswordKnown(Id, bool),
    ShowNearby(bool),
    KeepPictures(bool),
    /// The address in a computer's drawer is finished.
    TakeAddress(Id),
    CloseDrawer,
    NewName(String),
    NewAddress(String),
    NewCreate,
    OpenUrl(String),
    CloseToast(toaster::ToastId),
    Toast(String),

    /// What the computer of a try offers, and the window that already shows it in the Mac's fast mode.
    Offered(u64, Offer, Option<window::Id>),
    PasswordRead(u64, Result<Option<Password>, KeyringError>),
    Heard(u64, Heard),
    Learned(u64, Option<HardwareAddress>),
    User(String),
    PasswordTyped(String),
    ShowPassword,
    Remember(bool),
    SignIn,
    /// Shows or hides how to find the fingerprint on the other computer.
    HowToCheck,
    /// Copies the command for it.
    CopyCheck,
    TrustYes,
    UnsafeYes,
    Which(Protocol, u16),
    Cancel,
    WakeAttempt,
    Retry,
    EditAddress,
    Focus(widget::Id),

    Session(window::Id, session::Msg),
    #[cfg(debug_assertions)]
    DemoStep(String),
    Nothing,
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Names, addresses and passwords travel in these: nothing of them is printed.
        f.write_str("Message")
    }
}

/// The dialog for a computer typed in by hand.
#[derive(Default)]
pub struct NewComputer {
    pub name: String,
    pub address: String,
    pub bad_address: bool,
}

pub struct App {
    core: Core,
    pub world: World,
    writer: std::sync::mpsc::Sender<Change>,
    pub computers: Computers,
    /// The settings file is from a newer version or cannot be read: nothing is changed.
    pub store_failed: bool,
    pub pictures: HashMap<Id, image::Handle>,
    pub states: HashMap<Id, CardState>,
    pub nearby: Vec<Nearby>,
    /// The network is being searched for more of them.
    pub searching: bool,
    pub browser: Option<Box<dyn std::any::Any + Send>>,
    pub looked: Instant,

    pub menus: Menus<Message>,
    pub keybinds: HashMap<KeyBind, MenuAction>,
    pub main_w: f32,
    /// The size of the screen the main window is on.
    pub screen: Option<cosmic::iced::Size>,
    /// The scale of that screen.
    pub scale: f32,
    pub drawer: Option<Drawer>,
    pub about: About,
    pub address: String,
    pub address_bad: bool,
    pub address_id: widget::Id,
    pub selected: Option<usize>,
    pub card_menu: Option<Id>,
    pub new: Option<NewComputer>,
    /// Whether the keyring holds a password for the computer whose settings are open.
    pub has_password: bool,
    /// Its name and address as typed there: the file takes them once they make sense.
    pub typed: (String, String),

    pub attempt: Option<Attempt>,
    pub numbers: u64,
    /// The one watch over the clipboard here, for all session windows.
    pub clipboard: crate::remote::Clipboard,
    pub sessions: BTreeMap<window::Id, SessionWindow>,
    pub focused: Option<window::Id>,
    /// The list was closed while a computer was connected.
    pub put_away: bool,
    pub toasts: toaster::Toasts<Message>,
    /// Taken off the list, while Undo is offered. The file still has it.
    pub removed: Option<(u64, Id)>,
}

type Change = (Box<dyn Fn(&mut Computers) + Send>, oneshot::Sender<bool>);

/// The one thread that changes the settings file, in the order asked.
fn writer(store: Store) -> std::sync::mpsc::Sender<Change> {
    let (changes, asked) = std::sync::mpsc::channel::<Change>();
    std::thread::spawn(move || {
        for (change, done) in asked {
            let _ = done.send(store.update(|c| change(c)).is_ok());
        }
    });
    changes
}

/// Runs blocking work off the window's thread.
pub fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(T) -> Message + Send + 'static,
) -> Task<Message> {
    cosmic::task::future(async move {
        match tokio::task::spawn_blocking(work).await {
            Ok(done) => then(done),
            Err(_) => Message::Nothing,
        }
    })
}

/// Focuses `id` once the dialog or page that has it is drawn.
pub fn focus_soon(id: widget::Id) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        Message::Focus(id)
    })
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl App {
    pub fn next_number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    pub fn main(&self) -> Option<window::Id> {
        self.core.main_window_id()
    }

    /// Saves the address typed in the drawer of `id`, if it reads as one and is another.
    fn take_address(&mut self, id: Id) -> Task<Message> {
        let setting = Setting::Address(self.typed.1.clone());
        let Some(computer) = self.computers.get(&id) else {
            return Task::none();
        };
        let mut changed = computer.clone();
        setting.apply(&mut changed);
        if (&changed.address, changed.port) == (&computer.address, computer.port) {
            return Task::none();
        }
        let saved = self.save(move |all| {
            all.edit(&id, |c| setting.apply(c));
        });
        Task::batch([saved, self.look()])
    }

    pub fn computer(&self, id: &Id) -> Option<&Computer> {
        self.computers.get(id)
    }

    /// The saved computers as the list shows them.
    pub fn shown(&self) -> Vec<&Computer> {
        let gone = self.removed.as_ref().map(|(_, id)| id);
        self.computers
            .list()
            .iter()
            .filter(|c| Some(&c.id) != gone)
            .collect()
    }

    /// Reads the settings file and the cards' pictures.
    pub fn load(&self) -> Task<Message> {
        let store = self.world.store.clone();
        blocking(
            move || {
                let computers = store.load().map_err(|_| ());
                let pictures: Vec<_> = computers
                    .iter()
                    .filter(|c| c.keeps_pictures())
                    .flat_map(|c| c.list())
                    .filter_map(|c| {
                        let bytes = std::fs::read(store.picture(&c.id)?).ok()?;
                        Some((c.id.clone(), image::Handle::from_bytes(bytes)))
                    })
                    .collect();
                (computers, pictures)
            },
            |(computers, pictures)| Message::Loaded(computers, pictures),
        )
    }

    /// Changes the settings file, then shows it as written. One thread writes, so that a change never lands
    /// before an earlier one, as with a name being typed.
    pub fn save(&mut self, change: impl Fn(&mut Computers) + Send + 'static) -> Task<Message> {
        change(&mut self.computers);
        let (done, written) = oneshot::channel();
        let _ = self.writer.send((Box::new(change), done));
        let written = cosmic::task::future(async move {
            if written.await == Ok(true) {
                Message::Nothing
            } else {
                Message::Toast(fl!("toast-not-saved"))
            }
        });
        written.chain(self.load())
    }

    /// Asks every saved computer whether it answers.
    pub fn look(&mut self) -> Task<Message> {
        self.looked = Instant::now();
        Task::batch(self.computers.list().iter().map(|c| {
            let (backend, address, id) = (self.world.backend.clone(), c.target(), c.id.clone());
            blocking(
                move || backend.look(&address),
                move |offer| Message::Looked(id, offer),
            )
        }))
    }

    /// What the card says after an answer.
    pub fn note(&mut self, id: Id, offer: Offer) {
        // A computer we are connected to is there, whatever a look beside the session says.
        if self.sessions.values().any(|s| s.computer.id == id) {
            return;
        }
        let asleep = self.computer(&id).is_some_and(|c| c.hardware.is_some());
        let state = match offer {
            Offer::One { .. } | Offer::Two { .. } => CardState::Ready,
            Offer::NoSharing => CardState::SharingOff,
            Offer::NoAnswer if asleep => CardState::Asleep,
            Offer::NoAnswer | Offer::NotFound => CardState::NoAnswer,
        };
        self.states.insert(id, state);
    }

    fn look_if_old(&mut self, age: Duration) -> Task<Message> {
        if self.looked.elapsed() >= age {
            self.look()
        } else {
            Task::none()
        }
    }

    /// Looks for computers nearby while the list shows them.
    pub fn browse(&mut self) -> Task<Message> {
        self.browser = None;
        self.nearby.clear();
        self.searching = false;
        if !self.computers.show_nearby {
            return Task::none();
        }
        let (tx, rx) = mpsc::unbounded();
        self.browser = self.world.backend.browse(Box::new(move |found| {
            let _ = tx.unbounded_send(found);
        }));
        self.searching = self.browser.is_some();
        cosmic::iced::Task::stream(rx).map(|found| cosmic::Action::App(Message::Nearby(found)))
    }

    /// The computers nearby that are not already saved.
    pub fn nearby_new(&self) -> impl Iterator<Item = (usize, &Nearby)> {
        self.nearby
            .iter()
            .enumerate()
            .filter(|(_, n)| !self.computers.list().iter().any(|c| same_host(c, n)))
    }

    pub fn toast(&mut self, text: String) -> Task<Message> {
        self.toasts
            .push(toaster::Toast::new(text))
            .map(cosmic::Action::App)
    }
}

pub fn same_host(c: &Computer, n: &Nearby) -> bool {
    let saved = c.address.as_str();
    // `office-pc` as typed is `office-pc.lan` or `office-pc.local` as found.
    let short = n.host.split('.').next().unwrap_or_default();
    saved.eq_ignore_ascii_case(&n.host)
        || n.host.parse::<std::net::IpAddr>().is_err() && saved.eq_ignore_ascii_case(short)
        || n.addresses.iter().any(|a| a.to_string() == c.address)
}

/// An end as a log line has it: no names or addresses.
pub fn label(end: &End) -> String {
    match end {
        End::Failed(_) => "failed".into(),
        other => format!("{other:?}"),
    }
}

impl Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = World;
    type Message = Message;
    const APP_ID: &'static str = crate::APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, world: World) -> (Self, Task<Message>) {
        core.set_header_title(fl!("app-title"));
        core.nav_bar_set_toggled(false);
        core.set_keyboard_nav(true);
        let (menus, menu_actions) = Menus::new("telescope-menu");
        let store = world.store.clone();
        let mut app = App {
            core,
            writer: writer(store.clone()),
            world,
            computers: Computers::default(),
            store_failed: false,
            pictures: HashMap::new(),
            states: HashMap::new(),
            nearby: Vec::new(),
            searching: false,
            browser: None,
            looked: Instant::now(),
            menus,
            keybinds: keybinds(),
            main_w: 1080.0,
            screen: None,
            scale: 1.0,
            drawer: None,
            about: drawer::about(),
            address: String::new(),
            address_bad: false,
            address_id: widget::Id::new("address"),
            selected: None,
            card_menu: None,
            new: None,
            has_password: false,
            typed: Default::default(),
            attempt: None,
            numbers: 0,
            sessions: BTreeMap::new(),
            clipboard: Default::default(),
            focused: None,
            put_away: false,
            toasts: toaster::Toasts::new(Message::CloseToast),
            removed: None,
        };
        // The first read is small, and the first frame then has the cards.
        match store.load() {
            Ok(computers) => app.computers = computers,
            Err(_) => app.store_failed = true,
        }
        let mut tasks = vec![menu_actions, app.load(), app.look(), app.browse()];
        if app.computers.set_aside.is_some() {
            tasks.push(app.toast(fl!("toast-set-aside")));
        }
        #[cfg(debug_assertions)]
        if let Some(state) = app.world.demo.clone() {
            tasks.push(crate::demo_states::open(&mut app, &state));
        }
        if let Some(main) = app.main() {
            tasks.push(app.set_window_title(fl!("app-title"), main));
            tasks.push(app.clipboard.attach(main));
        }
        (app, Task::batch(tasks))
    }

    fn on_window_resize(&mut self, id: window::Id, width: f32, height: f32) {
        if Some(id) == self.core.main_window_id() {
            self.main_w = width;
        } else if let Some(session) = self.sessions.get_mut(&id) {
            session.size = (width, height);
            if !session.full_screen {
                session.windowed = session.size;
            }
        }
    }

    fn on_app_exit(&mut self) -> Option<Message> {
        self.main().map(Message::CloseRequested)
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        self.menus.closed(id);
        None
    }

    /// Started again: the list comes to the front, with the token that the start was given.
    fn dbus_activation(&mut self, msg: cosmic::dbus_activation::Message) -> Task<Message> {
        match (self.main(), msg.activation_token) {
            (Some(main), Some(token)) => activation::activate(main, token),
            _ => Task::none(),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![event::listen_with(|event, status, window| match event {
            event::Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                repeat,
                ..
            }) => Some(Message::Key {
                window,
                key,
                modifiers,
                captured: status == event::Status::Captured,
                repeat,
            }),
            event::Event::Window(window::Event::CloseRequested) => {
                Some(Message::CloseRequested(window))
            }
            event::Event::Window(window::Event::Focused) => Some(Message::Focused(window)),
            event::Event::Window(window::Event::Rescaled(scale)) => {
                Some(Message::Scale(window, scale))
            }
            event::Event::Window(window::Event::Unfocused) => Some(Message::Unfocused(window)),
            _ => None,
        })];
        if self.sessions.values().any(|s| s.full_screen) {
            subs.push(event::listen_with(|event, _, window| match event {
                event::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    Some(Message::Pointer(window, position.y))
                }
                _ => None,
            }));
        }
        let waking = matches!(
            self.attempt.as_ref().map(|a| &a.stage),
            Some(Stage::Waking { .. })
        );
        if waking {
            subs.push(cosmic::iced::time::every(Duration::from_secs(3)).map(|_| Message::Tick));
        } else if self.focused.is_some() && self.focused == self.main() {
            subs.push(cosmic::iced::time::every(LOOK_EVERY).map(|_| Message::Tick));
        }
        subs.extend(self.sessions.iter().filter_map(|(&w, s)| s.subscription(w)));
        Subscription::batch(subs)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Surface(action) => self.menus.send(action),
            Message::Menu(action) => return self.menu(action),
            Message::Key {
                window,
                key,
                modifiers,
                captured,
                repeat,
            } => return self.key(window, key, modifiers, captured, repeat),
            Message::CloseRequested(window) => {
                return if Some(window) == self.main() {
                    self.close_main()
                } else {
                    session::close(self, window)
                };
            }
            Message::Scale(window, scale) => {
                if Some(window) == self.main() && scale > 0.0 {
                    self.scale = scale;
                }
            }
            Message::Screen(size) => self.screen = size.or(self.screen),
            Message::Focused(window) => {
                self.focused = Some(window);
                if Some(window) == self.main() {
                    self.put_away = false;
                    let screen = window::monitor_size(window)
                        .map(|size| cosmic::Action::App(Message::Screen(size)));
                    let scale = window::scale_factor(window)
                        .map(move |scale| cosmic::Action::App(Message::Scale(window, scale)));
                    return Task::batch([screen, scale, self.look_if_old(Duration::from_secs(60))]);
                }
                return session::focused(self, window, true);
            }
            Message::Unfocused(window) => {
                if self.focused == Some(window) {
                    self.focused = None;
                }
                return session::focused(self, window, false);
            }
            Message::Pointer(window, y) => session::pointer_at(self, window, y),
            Message::Loaded(computers, pictures) => match computers {
                Ok(computers) => {
                    let new = computers.list().len() > self.computers.list().len();
                    self.computers = computers;
                    self.store_failed = false;
                    self.pictures = pictures.into_iter().collect();
                    if new {
                        return self.look();
                    }
                }
                Err(()) => self.store_failed = true,
            },
            Message::Tick => {
                if let Some(a) = &self.attempt
                    && matches!(a.stage, Stage::Waking { .. })
                {
                    return self.look_for(a);
                }
                return self.look();
            }
            Message::Looked(id, offer) => self.note(id, offer),
            Message::Nearby(found) => {
                self.nearby = found.computers;
                self.searching = found.searching;
            }
            Message::Address(typed) => {
                match &self.attempt {
                    Some(a) if !matches!(a.stage, Stage::Failed(_)) => return Task::none(),
                    _ => self.attempt = None,
                }
                self.address = typed;
                self.address_bad = false;
            }
            Message::ClearAddress => {
                let _ = self.update(Message::Address(String::new()));
                return widget::text_input::focus(self.address_id.clone());
            }
            Message::Connect(to) => return self.connect(to),
            Message::CardMenu(menu) => {
                self.card_menu = if self.card_menu == menu { None } else { menu };
                if self.card_menu.is_some() {
                    return focus_soon(home::FIRST_ENTRY.clone());
                }
            }
            Message::Wake(id) => {
                self.card_menu = None;
                if let Some(hardware) = self.computer(&id).and_then(|c| c.hardware) {
                    let backend = self.world.backend.clone();
                    return blocking(
                        move || backend.wake(hardware).is_ok(),
                        |ok| {
                            Message::Toast(if ok {
                                fl!("toast-wake-sent")
                            } else {
                                fl!("toast-wake-failed")
                            })
                        },
                    );
                }
            }
            Message::Remove(id) => return self.remove(&id),
            // The toast that offered it goes too.
            Message::Undo => {
                if self.removed.take().is_some() {
                    self.toasts = toaster::Toasts::new(Message::CloseToast);
                }
            }
            Message::Forgotten(number) => {
                if self.removed.as_ref().is_some_and(|(n, _)| *n == number) {
                    return self.forget_removed();
                }
            }
            Message::ComputerSettings(id) => {
                self.card_menu = None;
                self.has_password = false;
                if let Some(c) = self.computers.get(&id) {
                    self.typed = (c.name.clone(), drawer::address_of(c));
                }
                self.drawer = Some(Drawer::Computer(id.clone()));
                let backend = self.world.backend.clone();
                let asked = id.clone();
                return blocking(
                    move || matches!(backend.password(&asked, None), Ok(Some(_))),
                    move |has| Message::PasswordKnown(id, has),
                );
            }
            Message::PasswordKnown(id, has) => {
                if self.drawer == Some(Drawer::Computer(id)) {
                    self.has_password = has;
                }
            }
            Message::Set(id, setting) => {
                match &setting {
                    Setting::Name(name) => self.typed.0.clone_from(name),
                    // Taken once it is finished, so that no half-typed one is contacted.
                    Setting::Address(address) => {
                        self.typed.1.clone_from(address);
                        return Task::none();
                    }
                    _ => {}
                }
                let asked_again = matches!(setting, Setting::Way(_));
                let saved = self.save(move |all| {
                    all.edit(&id, |c| setting.apply(c));
                });
                let look = if asked_again {
                    self.look()
                } else {
                    Task::none()
                };
                return Task::batch([saved, look]);
            }
            Message::ForgetPassword(id) => {
                self.has_password = false;
                let backend = self.world.backend.clone();
                return blocking(
                    move || match backend.forget_password(&id, None) {
                        Ok(()) => Message::Nothing,
                        Err(_) => Message::NotForgotten(id, false),
                    },
                    |done| done,
                );
            }
            Message::NotForgotten(id, removing) => {
                if self.drawer == Some(Drawer::Computer(id.clone())) {
                    self.has_password = true;
                }
                let name = self.computer(&id).map(|c| c.name.clone());
                let again = if removing {
                    Message::Remove(id)
                } else {
                    Message::ForgetPassword(id)
                };
                return self
                    .toasts
                    .push(
                        toaster::Toast::new(fl!(
                            "toast-not-forgotten",
                            name = name.unwrap_or_default()
                        ))
                        .action(fl!("try-again"), move |_| again.clone())
                        .duration(Duration::from_secs(30)),
                    )
                    .map(cosmic::Action::App);
            }
            Message::ShowNearby(on) => {
                let saved = self.save(move |all| all.show_nearby = on);
                return Task::batch([saved, self.browse()]);
            }
            Message::KeepPictures(on) => {
                if !on {
                    self.pictures.clear();
                }
                let store = self.world.store.clone();
                let kept = blocking(
                    move || store.keep_pictures(on).is_ok(),
                    |_| Message::Nothing,
                );
                return kept.chain(self.load());
            }
            Message::TakeAddress(id) => return self.take_address(id),
            Message::CloseDrawer => {
                if let Some(Drawer::Computer(id)) = self.drawer.take() {
                    return self.take_address(id);
                }
            }
            Message::NewName(name) => {
                if let Some(new) = &mut self.new {
                    new.name = name;
                }
            }
            Message::NewAddress(address) => {
                if let Some(new) = &mut self.new {
                    new.address = address;
                    new.bad_address = false;
                }
            }
            Message::NewCreate => {
                let Some(new) = &mut self.new else {
                    return Task::none();
                };
                let computer = Address::parse(&new.address).ok().and_then(|address| {
                    let name = match new.name.trim() {
                        "" => address.host.clone(),
                        name => name.to_owned(),
                    };
                    Computer::new(name, &address).ok()
                });
                let Some(computer) = computer else {
                    new.bad_address = true;
                    return Task::none();
                };
                self.new = None;
                return self.save(move |all| all.add(computer.clone()));
            }
            Message::OpenUrl(url) => {
                if self.world.demo.is_none() {
                    // Reaped by a thread of its own, so that it never waits on the window's.
                    std::thread::spawn(move || {
                        let _ = std::process::Command::new("xdg-open").arg(url).status();
                    });
                }
            }
            Message::CloseToast(id) => self.toasts.remove(id),
            Message::Toast(text) => return self.toast(text),
            Message::Learned(number, hardware) => {
                let id = self
                    .sessions
                    .values()
                    .find(|s| s.number == number)
                    .map(|s| s.computer.id.clone());
                if let (Some(id), Some(hardware)) = (id, hardware) {
                    return self.save(move |all| {
                        all.edit(&id, |c| c.hardware = Some(hardware));
                    });
                }
            }
            message @ (Message::Offered(..)
            | Message::PasswordRead(..)
            | Message::Heard(..)
            | Message::User(_)
            | Message::PasswordTyped(_)
            | Message::ShowPassword
            | Message::Remember(_)
            | Message::SignIn
            | Message::TrustYes
            | Message::HowToCheck
            | Message::CopyCheck
            | Message::UnsafeYes
            | Message::Which(..)
            | Message::Cancel
            | Message::WakeAttempt
            | Message::Retry
            | Message::EditAddress) => return self.try_message(message),
            Message::Focus(id) => return widget::button::focus(id),
            Message::Session(window, msg) => return session::update(self, window, msg),
            #[cfg(debug_assertions)]
            Message::DemoStep(state) => return crate::demo_states::step(self, &state),
            Message::Nothing => {}
        }
        Task::none()
    }

    fn header_start(&self) -> Vec<Element<'_, Message>> {
        home::header_start(self)
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        dialogs::dialog(self)
    }

    fn view(&self) -> Element<'_, Message> {
        let content = widget::toaster(&self.toasts, home::view(self));
        drawer::around(self, content)
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        match self.sessions.get(&id) {
            Some(session) => session_view::view(self, id, session),
            None => widget::space::horizontal().into(),
        }
    }
}
