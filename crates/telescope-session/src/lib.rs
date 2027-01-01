//! What a remote session is: the picture, what goes in and what comes out. No protocol, no window.
//!
//! A protocol crate starts a session on its own thread and hands back a [`Session`]. The window sends
//! [`Command`]s and reads [`Event`]s; the picture itself is in the shared [`Screen`].

pub mod keys;
pub mod net;
mod planes;

pub use planes::{Layout, Plane, Planes, Tile, rgb_of};

use std::fmt;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The size to ask the other computer for, in its pixels, and how large it should draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Desktop {
    pub width: u32,
    pub height: u32,
    /// 100 is normal size, 125 a quarter larger.
    pub scale_percent: u32,
}

/// Part of the picture, in its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// The picture of the other computer as it is now.
#[derive(Default)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Four bytes a pixel: red, green, blue, and one without meaning.
    pub rgbx: Vec<u8>,
    /// What changed since the window last took it. A new size is one rectangle of everything.
    pub changed: Vec<Rect>,
    /// A picture that comes as video planes, in tiles from the top; `rgbx` is empty then.
    pub tiles: Vec<Option<Tile>>,
}

/// The picture, written by the session and read by the window. Hold the lock only to copy.
#[derive(Clone, Default)]
pub struct Screen(Arc<Mutex<Picture>>);

impl Screen {
    pub fn lock(&self) -> MutexGuard<'_, Picture> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Past this many waiting rectangles they become one around all of them.
const MOST_RECTS: usize = 64;
/// The most tiles one picture is made of.
pub const MOST_TILES: usize = 16;

impl Rect {
    fn around(self, other: Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }
}

impl Screen {
    /// Copies what changed of a session's own picture, `data` of `width` by `height` at four bytes
    /// a pixel. A rectangle that does not fit is left out. Returns whether the window has to be
    /// told: there are changes now and there were none before.
    pub fn update(&self, width: u32, height: u32, data: &[u8], damage: &[Rect]) -> bool {
        let stride = width as usize * 4;
        if data.len() < stride * height as usize {
            return false;
        }
        let mut picture = self.lock();
        let waiting = !picture.changed.is_empty();
        if (picture.width, picture.height) != (width, height) {
            picture.width = width;
            picture.height = height;
            picture.rgbx = data[..stride * height as usize].to_vec();
            picture.changed = vec![Rect {
                x: 0,
                y: 0,
                width,
                height,
            }];
            return !waiting;
        }
        for &rect in damage {
            let fits =
                |at: u32, size: u32, all: u32| at.checked_add(size).is_some_and(|e| e <= all);
            if rect.width == 0
                || rect.height == 0
                || !fits(rect.x, rect.width, width)
                || !fits(rect.y, rect.height, height)
            {
                continue;
            }
            let row = rect.width as usize * 4;
            for y in rect.y..rect.y + rect.height {
                let at = y as usize * stride + rect.x as usize * 4;
                picture.rgbx[at..at + row].copy_from_slice(&data[at..at + row]);
            }
            picture.changed.push(rect);
        }
        picture.tighten();
        !waiting && !picture.changed.is_empty()
    }
}

impl Picture {
    fn tighten(&mut self) {
        if self.changed.len() > MOST_RECTS {
            let one = self.changed.iter().copied().reduce(Rect::around);
            self.changed = one.into_iter().collect();
        }
    }
}

/// The pointer as the other computer wants it drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pointer {
    Normal,
    Hidden,
    Image {
        width: u32,
        height: u32,
        hot_x: u32,
        hot_y: u32,
        rgba: Vec<u8>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// What the person does. Places are pixels of the [`Picture`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Move {
        x: u32,
        y: u32,
    },
    Button {
        button: Button,
        down: bool,
    },
    /// Notches; positive is up and right. Touchpads send parts of one.
    Wheel {
        x: f32,
        y: f32,
        /// From a touchpad, where a notch is 15 logical units of finger travel.
        smooth: bool,
    },
    /// A Linux key code (`KEY_A` is 30): the place on the keyboard, whatever the layout.
    /// `keysym` is the X keysym the key gives here, for a protocol that takes symbols rather than
    /// places; 0 when there is none.
    Key {
        code: u16,
        keysym: u32,
        down: bool,
    },
    /// Lets go of every key and button, when the window loses the keyboard.
    ReleaseAll,
    /// Which of the keyboard's locks are on here.
    Locks {
        caps: bool,
        num: bool,
        scroll: bool,
    },
}

/// What was copied.
#[derive(Clone, PartialEq, Eq)]
pub enum Copied {
    Text(String),
    /// A PNG file.
    Picture(Vec<u8>),
}

impl fmt::Debug for Copied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Copied::Text(t) => write!(f, "Text({} bytes)", t.len()),
            Copied::Picture(p) => write!(f, "Picture({} bytes)", p.len()),
        }
    }
}

pub enum Command {
    Input(Input),
    Resize(Desktop),
    /// Something was copied here; offer it there.
    Copied(Copied),
    /// Nothing is offered there any more, and what was kept for it is dropped.
    Uncopied,
    /// Sound plays here, or not at all.
    Sound(bool),
    Disconnect,
}

/// Who signs in. The password never appears in debug output.
#[derive(Clone)]
pub struct Login {
    pub user: String,
    pub domain: Option<String>,
    pub password: String,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Login")
    }
}

/// A question that stops the connection until it is answered. Dropping the sender means no.
pub enum Ask {
    /// The certificate's SHA-256, as `AB:CD:…`. Nothing was sent yet that the person typed.
    Trust {
        fingerprint: String,
        answer: Sender<bool>,
    },
    /// The computer wants a password, and `name` says whether a user name too, and none was
    /// given at the start.
    Login { name: bool, answer: Sender<Login> },
    /// Keys typed and the picture would travel readable. Nothing the person typed was sent yet.
    NotEncrypted { answer: Sender<bool> },
    /// The connection is encrypted, but the computer has no certificate, so another one could be
    /// posing as it. Nothing the person typed was sent yet.
    NotVerified { answer: Sender<bool> },
}

/// Why a session ended, for the window to put into words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Asked for with [`Command::Disconnect`].
    Here,
    /// Signed out, or taken over by somebody else there.
    There,
    NotFound,
    NoAnswer,
    /// The computer answers, but nothing listens on that port.
    Refused,
    NotTrusted,
    WrongLogin,
    /// The account is locked out.
    AccountLocked,
    /// The computer takes no sign-in from here for a while.
    TooManyTries,
    /// The password has run out, or has to be changed before the next sign-in.
    PasswordExpired,
    /// The account exists and may not sign in like this, now or from here.
    NotAllowed,
    /// It wants a way of signing in that is not safe enough, or that we do not have.
    Security,
    Lost,
    /// Anything else, with details for the log only.
    Failed(String),
}

pub enum Event {
    Ask(Ask),
    /// The computer's own name, from the certificate that was accepted.
    Named(String),
    Connected,
    /// The picture changed. Not sent again until the window has taken the changes.
    Picture,
    Pointer(Pointer),
    /// Something was copied there.
    Copied(Copied),
    Ended(End),
}

/// Numbers for the connection popover, since the session began.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub frames: u64,
    pub bytes: u64,
    /// The way the picture arrives, such as "H.264".
    pub codec: String,
    /// Keys and picture travel readable.
    pub unencrypted: bool,
    /// Encrypted, but the computer showed no certificate.
    pub unverified: bool,
}

/// A running session, as the window holds it. Dropping it disconnects.
pub struct Session {
    pub commands: Sender<Command>,
    pub screen: Screen,
    pub stats: Arc<Mutex<Stats>>,
    pub cut: net::Cut,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Disconnect);
        self.cut.later();
    }
}
