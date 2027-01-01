//! The widget that shows a session and sends it the pointer and keys.
//!
//! The app keeps one [`View`] per session, draws [`View::view`], hands every [`Event`] to
//! [`View::update`], and calls [`View::picture_changed`] for the session's picture events.

mod clipboard;
mod draw;
mod geometry;
mod input;
mod keysym;
mod numbers;
mod planes;
mod wayland;
mod widget;

pub use clipboard::{Clipboard, Found, Pending};
pub use geometry::Mode;
pub use numbers::Numbers;

use cosmic::Element;
use cosmic::iced::{Task, window};
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telescope_session::{Command, Desktop, Input, Pointer, Screen, Session};

/// Where the desktop's shortcuts (Super, Alt+Tab and the like) go while the picture has the
/// keyboard. The app shows this in its header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shortcuts {
    Here,
    There,
    #[default]
    ThereInFullScreen,
}

impl Shortcuts {
    pub fn go_there(self, full_screen: bool) -> bool {
        match self {
            Shortcuts::Here => false,
            Shortcuts::There => true,
            Shortcuts::ThereInFullScreen => full_screen,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The picture got or lost the keyboard.
    Typing(bool),
    /// Ctrl+Alt+Esc: the shortcuts act here again.
    Released,
    /// Ctrl+Alt+Enter: the app enters or leaves full screen.
    FullScreen,
    /// The room for the picture changed: the size to ask the other computer for.
    Room(Desktop),
    /// There is no graphics card drawing; the picture is shown the slower way.
    Software,
    /// The window's surface is reached.
    Attached,
}

pub(crate) struct State {
    pub held: input::Held,
    pub typing: bool,
    pub full_screen: bool,
    pub shortcuts: Shortcuts,
    pub mode: Mode,
    pub pointer: Pointer,
    pub pointer_revision: u64,
    /// The pointer is over the picture and wears the other computer's shape.
    pub over: bool,
    pub room: Option<Desktop>,
    pub link: Option<wayland::Link>,
    /// The picture as a whole image, when there is no graphics card drawing.
    pub software: Option<Option<cosmic::widget::image::Handle>>,
}

pub(crate) struct Shared {
    pub screen: Screen,
    pub commands: Sender<Command>,
    pub state: Mutex<State>,
    pub drawn: Arc<Mutex<draw::Drawn>>,
    pub token: Arc<()>,
    pub draws: AtomicU32,
}

impl Shared {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn drawn(&self) -> MutexGuard<'_, draw::Drawn> {
        self.drawn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the other computer which locks are on here.
    pub fn send_locks(&self, state: &mut State) {
        let Some((caps, num)) = state.link.as_mut().and_then(wayland::Link::locks) else {
            return;
        };
        let scroll = wayland::scroll_lock();
        self.send([Input::Locks { caps, num, scroll }]);
    }

    pub fn send(&self, inputs: impl IntoIterator<Item = Input>) {
        for input in inputs {
            // A session that ended says so with its own event.
            let _ = self.commands.send(Command::Input(input));
        }
    }
}

#[derive(Clone)]
pub struct View(Arc<Shared>);

impl View {
    pub fn new(session: &Session) -> Self {
        View(Arc::new(Shared {
            screen: session.screen.clone(),
            commands: session.commands.clone(),
            state: Mutex::new(State {
                held: Default::default(),
                typing: false,
                full_screen: false,
                shortcuts: Shortcuts::default(),
                mode: Mode::default(),
                pointer: Pointer::Normal,
                pointer_revision: 0,
                over: false,
                room: None,
                link: None,
                software: None,
            }),
            drawn: Arc::default(),
            token: Arc::new(()),
            draws: AtomicU32::new(0),
        }))
    }

    /// Reaches the window's surface, for shortcuts and the pointer. Run it once the window is
    /// there, such as at the first [`Event::Room`]. [`View::detach`] belongs to its closing.
    pub fn attach(&self, id: window::Id) -> Task<Event> {
        let shared = self.0.clone();
        window::run(id, move |window| {
            let link = wayland::Link::new(window);
            shared.state().link = link;
            Event::Attached
        })
    }

    pub fn detach(&self) {
        self.0.state().link = None;
    }

    pub fn view(&self) -> Element<'_, Event> {
        widget::view(&self.0)
    }

    pub fn update(&self, event: &Event) {
        if *event == Event::Released {
            self.0.state().shortcuts = Shortcuts::Here;
        }
        if *event == Event::Attached {
            let mut state = self.0.state();
            if state.typing {
                self.0.send_locks(&mut state);
            }
        }
        if *event == Event::Software {
            self.0.state().software.get_or_insert(None);
            self.picture_changed();
        }
        self.apply_shortcuts();
    }

    /// The session's picture changed.
    pub fn picture_changed(&self) {
        let mut state = self.0.state();
        let Some(image) = &mut state.software else {
            return;
        };
        let mut screen = self.0.screen.lock();
        screen.changed.clear();
        if !screen.has_pixels() {
            return;
        }
        let mut pixels = Vec::with_capacity(screen.width as usize * screen.height as usize * 4);
        for y in 0..screen.height {
            for x in 0..screen.width {
                let [r, g, b] = screen.rgb(x, y);
                pixels.extend([r, g, b, 255]);
            }
        }
        *image = Some(cosmic::widget::image::Handle::from_rgba(
            screen.width,
            screen.height,
            pixels,
        ));
    }

    pub fn set_pointer(&self, pointer: Pointer) {
        let mut state = self.0.state();
        state.pointer = pointer;
        state.pointer_revision += 1;
        widget::show_pointer(&self.0, &mut state);
    }

    pub fn mode(&self) -> Mode {
        self.0.state().mode
    }

    pub fn set_mode(&self, mode: Mode) {
        self.0.state().mode = mode;
    }

    pub fn shortcuts(&self) -> Shortcuts {
        self.0.state().shortcuts
    }

    pub fn set_shortcuts(&self, shortcuts: Shortcuts) {
        self.0.state().shortcuts = shortcuts;
        self.apply_shortcuts();
    }

    pub fn set_full_screen(&self, full_screen: bool) {
        self.0.state().full_screen = full_screen;
        self.apply_shortcuts();
    }

    /// Whether the desktop's shortcuts go to the other computer right now.
    pub fn captured(&self) -> bool {
        let mut state = self.0.state();
        state.link.as_mut().is_some_and(|link| link.inhibiting())
    }

    /// Gives the keyboard to the picture, or takes it away, as when a dialog opens.
    pub fn set_typing(&self, typing: bool) {
        let mut state = self.0.state();
        state.typing = typing;
        if typing {
            self.0.send_locks(&mut state);
        } else {
            let release = state.held.release_all();
            self.0.send(release);
        }
        drop(state);
        self.apply_shortcuts();
    }

    /// What reached the graphics card since the last call.
    pub fn numbers(&self) -> Numbers {
        self.0.drawn().numbers.take()
    }

    /// Screen pixels per logical unit, as last drawn.
    pub fn scale(&self) -> f32 {
        self.0.drawn().scale
    }

    fn apply_shortcuts(&self) {
        let mut state = self.0.state();
        let on = state.typing && state.shortcuts.go_there(state.full_screen);
        if let Some(link) = &mut state.link {
            link.inhibit(on);
        }
    }
}
