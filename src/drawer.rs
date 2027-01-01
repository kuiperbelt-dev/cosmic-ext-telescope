//! The drawer: one computer's settings, the app's settings, the keyboard shortcuts and About.

use cosmic::iced::Length;
use cosmic::widget::about::About;
use cosmic::widget::{self, button, text};
use cosmic::{Element, theme};
use cosmic_ext_parts::drawer;
use cosmic_ext_parts::feedback::feedback_link;
use telescope_core::computers::{Computer, Settings, Shortcuts, Size, Sound};
use telescope_core::{Address, Id, Way};

use crate::app::{App, Message};

/// The width at which the list is still useful beside the drawer.
const NEEDS: f32 = 480.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drawer {
    Computer(Id),
    App,
    Shortcuts,
    About,
}

#[derive(Clone, Debug)]
pub enum Setting {
    Name(String),
    Address(String),
    Way(Way),
    FullScreen(bool),
    Size(Size),
    Shortcuts(Shortcuts),
    Sound(Sound),
    Clipboard(bool),
}

impl Setting {
    pub fn apply(&self, computer: &mut Computer) {
        let settings: &mut Settings = &mut computer.settings;
        match self {
            Setting::Name(name) if name.trim().is_empty() => {}
            Setting::Name(name) => computer.name.clone_from(name),
            // Half an address is left alone until it reads as one.
            Setting::Address(typed) => {
                if let Ok(address) = Address::parse(typed) {
                    computer.address = address.host;
                    computer.port = address.port;
                }
            }
            Setting::Way(way) => computer.way = *way,
            Setting::FullScreen(on) => settings.full_screen = *on,
            Setting::Size(size) => settings.size = *size,
            Setting::Shortcuts(shortcuts) => settings.shortcuts = *shortcuts,
            Setting::Sound(sound) => settings.sound = *sound,
            Setting::Clipboard(on) => settings.clipboard = *on,
        }
    }
}

const SIZES: [Size; 4] = [
    Size::MatchWindow,
    Size::Fixed {
        width: 1280,
        height: 720,
    },
    Size::Fixed {
        width: 1920,
        height: 1080,
    },
    Size::Fixed {
        width: 2560,
        height: 1440,
    },
];
const WAYS: [Way; 3] = [Way::Automatic, Way::Rdp, Way::Vnc];
const SHORTCUTS: [Shortcuts; 3] = [
    Shortcuts::StayHere,
    Shortcuts::GoThere,
    Shortcuts::GoThereInFullScreen,
];
const SOUNDS: [Sound; 3] = [Sound::PlayHere, Sound::PlayThere, Sound::Off];

/// A computer's address as it can be typed again.
pub fn address_of(computer: &Computer) -> String {
    Address {
        host: computer.address.clone(),
        port: computer.port,
        protocol: None,
    }
    .to_string()
}

/// A choice of several, as a row's control.
fn choice<'a, T: Copy + PartialEq + Send + Sync + 'static>(
    all: &'static [T],
    names: Vec<String>,
    now: T,
    id: &Id,
    to: fn(T) -> Setting,
) -> Element<'a, Message> {
    let id = id.clone();
    widget::dropdown(names, all.iter().position(|v| *v == now), move |i| {
        Message::Set(id.clone(), to(all[i]))
    })
    .into()
}

fn computer<'a>(app: &'a App, computer: &'a Computer) -> Element<'a, Message> {
    let id = &computer.id;
    let sp = theme::spacing();
    let settings = &computer.settings;
    let typed = |label: String, value: String, to: fn(String) -> Setting| {
        let id = id.clone();
        let taken = Message::TakeAddress(id.clone());
        let input = widget::text_input("", value)
            .on_unfocus(taken.clone())
            .on_submit(move |_| taken.clone())
            .on_input(move |v| Message::Set(id.clone(), to(v)));
        widget::column::with_capacity(2)
            .spacing(sp.space_xxxs)
            .push(text::body(label))
            .push(input)
    };
    let toggle = |label: String, on: bool, to: fn(bool) -> Setting| {
        let id = id.clone();
        widget::settings::item(
            label,
            widget::toggler(on).on_toggle(move |on| Message::Set(id.clone(), to(on))),
        )
    };
    let size_names = SIZES
        .iter()
        .map(|s| match s {
            Size::MatchWindow => fl!("size-window"),
            Size::Fixed { width, height } => format!("{width} × {height}"),
        })
        .collect();
    let password: Element<'a, Message> = if app.has_password {
        button::standard(fl!("forget"))
            .on_press(Message::ForgetPassword(id.clone()))
            .into()
    } else {
        text::body(fl!("not-saved")).into()
    };
    let computer_box = widget::settings::section()
        .add(widget::container(typed(
            fl!("name"),
            app.typed.0.clone(),
            Setting::Name,
        )))
        .add(widget::container(typed(
            fl!("address"),
            app.typed.1.clone(),
            Setting::Address,
        )))
        .add(widget::settings::item(
            fl!("connect-with"),
            choice(
                &WAYS,
                vec![fl!("automatic"), "RDP".into(), "VNC".into()],
                computer.way,
                id,
                Setting::Way,
            ),
        ))
        .add(widget::settings::item(fl!("password"), password));
    let session_box = widget::settings::section()
        .add(toggle(
            fl!("open-full-screen"),
            settings.full_screen,
            Setting::FullScreen,
        ))
        .add(widget::settings::item(
            fl!("size"),
            choice(&SIZES, size_names, settings.size, id, Setting::Size),
        ))
        .add(widget::settings::item(
            fl!("all-keys"),
            choice(
                &SHORTCUTS,
                vec![
                    fl!("all-keys-off"),
                    fl!("all-keys-on"),
                    fl!("all-keys-full"),
                ],
                settings.shortcuts,
                id,
                Setting::Shortcuts,
            ),
        ))
        .add(widget::settings::item(
            fl!("sound"),
            choice(
                &SOUNDS,
                vec![fl!("sound-here"), fl!("sound-there"), fl!("sound-off")],
                settings.sound,
                id,
                Setting::Sound,
            ),
        ))
        .add(toggle(
            fl!("share-clipboard"),
            settings.clipboard,
            Setting::Clipboard,
        ));
    widget::settings::view_column(vec![computer_box.into(), session_box.into()]).into()
}

fn app_settings(app: &App) -> Element<'_, Message> {
    let section = widget::settings::section()
        .add(widget::settings::item(
            fl!("menu-nearby"),
            widget::toggler(app.computers.show_nearby).on_toggle(Message::ShowNearby),
        ))
        .add(widget::settings::item(
            fl!("menu-pictures"),
            widget::toggler(app.computers.keeps_pictures()).on_toggle(Message::KeepPictures),
        ));
    widget::settings::view_column(vec![section.into()]).into()
}

fn shortcuts<'a>() -> Element<'a, Message> {
    let group = |title: String, rows: Vec<(String, &'static str)>| {
        rows.into_iter()
            .fold(
                widget::settings::section().title(title),
                |s, (label, key)| {
                    s.add(widget::settings::item_row(vec![
                        text::body(label).width(Length::Fill).into(),
                        text::body(key).into(),
                    ]))
                },
            )
            .into()
    };
    let list = group(
        fl!("keys-list"),
        vec![
            (fl!("menu-new"), "Ctrl+N"),
            (fl!("menu-address"), "Ctrl+F, Ctrl+L"),
            (fl!("menu-undo"), "Ctrl+Z"),
            (fl!("menu-remove"), "Delete"),
            (fl!("menu-refresh"), "F5"),
            (fl!("keys-arrows"), "← → ↑ ↓"),
            (fl!("connect"), "Enter"),
            (fl!("menu-settings"), "Ctrl+,"),
            (fl!("menu-shortcuts"), "Ctrl+?"),
            (fl!("menu-quit"), "Ctrl+Q"),
        ],
    );
    let session = group(
        fl!("keys-session"),
        vec![
            (fl!("take-back"), "Ctrl+Alt+Esc"),
            (fl!("full-screen"), "Ctrl+Alt+Enter"),
        ],
    );
    widget::settings::view_column(vec![list, session]).into()
}

pub fn about() -> About {
    let version = env!("CARGO_PKG_VERSION");
    About::default()
        .name(fl!("app-title"))
        .icon(widget::icon::from_name(crate::APP_ID))
        .author(fl!("about-authors"))
        .version(version)
        .comments(fl!("about-comments"))
        .license("AGPL-3.0-only")
        .license_url("https://spdx.org/licenses/AGPL-3.0-only.html")
        .links([
            (
                fl!("source-code"),
                "https://github.com/kuiperbelt-dev/cosmic-ext-telescope".to_string(),
            ),
            (fl!("send-feedback"), feedback_link("telescope", version)),
            (
                fl!("about-pippin"),
                "https://github.com/jonesy827/pippin".to_string(),
            ),
        ])
}

impl App {
    /// The open drawer, when its computer is still on the list.
    fn drawer_shown(&self) -> Option<&Drawer> {
        self.drawer.as_ref().filter(|d| match d {
            Drawer::Computer(id) => self.computer(id).is_some(),
            _ => true,
        })
    }

    /// The width the list has beside the drawer.
    pub fn drawer_room(&self) -> f32 {
        drawer::content_room(self.main_w, NEEDS, self.drawer_shown().is_some())
    }
}

pub fn around<'a>(app: &'a App, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let open = app.drawer_shown().map(|which| {
        let with = |c| drawer::drawer(c, fl!("close"), Message::CloseDrawer);
        match which {
            Drawer::Computer(id) => match app.computer(id) {
                Some(c) => with(computer(app, c)).title(c.name.clone()),
                None => with(widget::space::horizontal().into()),
            },
            Drawer::App => with(app_settings(app)).title(fl!("settings-title")),
            Drawer::Shortcuts => with(shortcuts()).title(fl!("shortcuts-title")),
            Drawer::About => with(widget::about(&app.about, |url| {
                Message::OpenUrl(url.to_string())
            })),
        }
    });
    drawer::with(content, open, drawer::place(app.main_w, NEEDS))
}
