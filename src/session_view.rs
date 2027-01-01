//! How a session window is drawn: its header, the picture, the small menus and the words when it ends.

use cosmic::iced::{Alignment, Length, window};
use cosmic::widget::{self, button, icon, menu, popover, text};
use cosmic::{Element, theme};
use telescope_core::computers::Sound;
use telescope_core::{Kind, Protocol};
use telescope_session::End;

use crate::app::{App, Message};
use crate::home::{FIRST_ENTRY, menu_box, menu_divider, one_line};
use crate::remote::Mode;
use crate::session::{Msg, Popup, SessionWindow, Status};

/// Below these widths the header's words shorten, and its small buttons go behind one.
const SHORT_WORDS: f32 = 900.0;
const FOLDED: f32 = 640.0;
const NARROWEST: f32 = 520.0;

fn to(id: window::Id) -> impl Fn(Msg) -> Message + Copy {
    move |msg| Message::Session(id, msg)
}

/// An entry of a header menu; the menu's first one has the id that gets the keyboard.
fn entry<'a>(first: bool, label: String, checked: bool, message: Message) -> Element<'a, Message> {
    let mark: Element<'a, Message> = if checked {
        icon::from_name("object-select-symbolic").size(16).into()
    } else {
        widget::space::horizontal()
            .width(Length::Fixed(16.0))
            .into()
    };
    let button = menu::menu_button(vec![
        mark,
        widget::space::horizontal()
            .width(Length::Fixed(f32::from(theme::spacing().space_xxs)))
            .into(),
        text::body(label).width(Length::Fill).into(),
    ])
    .on_press(message);
    if first {
        button.id(FIRST_ENTRY.clone()).into()
    } else {
        button.into()
    }
}

fn section<'a>(title: String) -> Element<'a, Message> {
    let sp = theme::spacing();
    widget::container(text::caption(title))
        .padding([sp.space_xxs, sp.space_s])
        .into()
}

fn view_entries<'a>(id: window::Id, s: &SessionWindow) -> Vec<Element<'a, Message>> {
    let send = to(id);
    let mode = s.view.as_ref().map(|v| v.mode()).unwrap_or_default();
    let mut list = vec![section(fl!("size"))];
    for (m, label) in [
        (Mode::Match, fl!("size-window")),
        (Mode::Fit, fl!("size-fit")),
        (Mode::Actual, fl!("size-actual")),
    ] {
        let first = m == Mode::Match;
        list.push(entry(first, label, mode == m, send(Msg::Mode(m))));
    }
    list.push(menu_divider());
    if s.computer.kind != Kind::Mac {
        list.push(entry(
            false,
            fl!("ctrl-alt-del"),
            false,
            send(Msg::CtrlAltDel),
        ));
    }
    list.push(entry(
        false,
        fl!("full-screen"),
        false,
        send(Msg::FullScreen),
    ));
    list
}

fn clipboard_entries<'a>(id: window::Id, s: &SessionWindow) -> Vec<Element<'a, Message>> {
    vec![entry(
        s.popup == Some(Popup::Clipboard),
        fl!("share-clipboard"),
        s.clipboard,
        to(id)(Msg::Clipboard(!s.clipboard)),
    )]
}

fn sound_entries<'a>(id: window::Id, s: &SessionWindow) -> Vec<Element<'a, Message>> {
    let send = to(id);
    if s.silent() {
        let sp = theme::spacing();
        let why = if s.fast() {
            fl!("sound-unplayable")
        } else {
            fl!("sound-none")
        };
        let none = widget::container(text::body(why)).padding([sp.space_xxs, sp.space_s]);
        return vec![none.into()];
    }
    // Sound left on the other computer was settled at sign-in; there is nothing to switch.
    if s.sound == Sound::PlayThere {
        let stays = send(Msg::Sound(Sound::PlayThere));
        return vec![entry(
            s.popup == Some(Popup::Sound),
            fl!("sound-there"),
            true,
            stays,
        )];
    }
    [
        (Sound::PlayHere, fl!("sound-here")),
        (Sound::Off, fl!("sound-off")),
    ]
    .into_iter()
    .map(|(sound, label)| {
        let first = s.popup == Some(Popup::Sound) && sound == Sound::PlayHere;
        entry(first, label, s.sound == sound, send(Msg::Sound(sound)))
    })
    .collect()
}

fn info_entries<'a>(s: &SessionWindow) -> Vec<Element<'a, Message>> {
    let sp = theme::spacing();
    let line = |name: String, value: String| -> Element<'a, Message> {
        widget::row::with_capacity(2)
            .padding([sp.space_xxxs, sp.space_s])
            .spacing(sp.space_s)
            .push(text::body(name).width(Length::Fill))
            .push(text::body(value))
            .into()
    };
    let (mut picture, mut stats) = (String::new(), Default::default());
    if let Some(session) = &s.session {
        let screen = session.screen.lock();
        picture = format!("{} × {}", screen.width, screen.height);
        if let Ok(now) = session.stats.lock() {
            stats = telescope_session::Stats::clone(&now);
        }
    }
    if !stats.codec.is_empty() {
        picture = format!("{picture}, {}", stats.codec);
    }
    let mbit = format!("{:.1}", s.sample.bits_per_second / 1e6);
    vec![
        section(fl!("connection")),
        line(fl!("picture"), picture),
        line(
            fl!("frames"),
            fl!(
                "per-second",
                n = (s.sample.frames_per_second.round() as i64)
            ),
        ),
        line(fl!("data"), fl!("mbit", n = mbit)),
        line(
            fl!("security"),
            if stats.unencrypted {
                fl!("security-none")
            } else if stats.unverified {
                fl!("security-unverified")
            } else if s.fast() {
                fl!("security-encrypted")
            } else {
                "TLS".into()
            },
        ),
    ]
}

/// A header button, sized like the window's own buttons beside it: a header is 32 high at every density.
fn header_icon<'a>(symbol: &'static str, tip: String) -> button::IconButton<'a, Message> {
    button::icon(icon::from_name(symbol))
        .padding(8)
        .class(theme::Button::HeaderBar)
        .tooltip(tip)
}

/// A header button with its small menu under it.
fn menu_button<'a>(
    id: window::Id,
    s: &SessionWindow,
    popup: Popup,
    symbol: &'static str,
    tip: String,
) -> Element<'a, Message> {
    let send = to(id);
    let press = header_icon(symbol, tip)
        .selected(s.popup == Some(popup))
        .on_press(send(Msg::Popup(Some(popup))));
    let mut pop = popover(press).position(popover::Position::Bottom);
    if s.popup == Some(popup) {
        let entries = match popup {
            Popup::View => view_entries(id, s),
            Popup::Clipboard => clipboard_entries(id, s),
            Popup::Sound => sound_entries(id, s),
            Popup::Info => info_entries(s),
            Popup::More => {
                let mut all = view_entries(id, s);
                all.push(menu_divider());
                all.extend(clipboard_entries(id, s));
                all.push(menu_divider());
                all.push(section(fl!("sound")));
                all.extend(sound_entries(id, s));
                all.push(menu_divider());
                all.extend(info_entries(s));
                all
            }
        };
        let column = widget::column::with_children(entries);
        pop = pop
            .popup(menu_box(column.into(), 260.0))
            .on_close(send(Msg::Popup(None)));
    }
    pop.into()
}

/// A name cut to what the header has room for, so it never pushes the shortcuts switch or a button out.
fn short(name: &str, most: usize) -> String {
    if name.chars().count() <= most {
        return name.to_owned();
    }
    let cut: String = name.chars().take(most - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Who gets Super, Alt+Tab and the like. Always in view, with the switch.
fn shortcuts_switch<'a>(id: window::Id, s: &'a SessionWindow) -> Element<'a, Message> {
    let sp = theme::spacing();
    let there = s.captured();
    let width = s.size.0;
    let label = if width < SHORT_WORDS {
        fl!("all-keys-short")
    } else {
        fl!("all-keys")
    };
    let live = s.status == Status::Live;
    let toggler = widget::toggler(there)
        .on_toggle_maybe(live.then_some(move |on| to(id)(Msg::Shortcuts(on))));
    let row = widget::row::with_capacity(2)
        .spacing(sp.space_xs)
        .align_y(Alignment::Center)
        .push(one_line(text::body(label)))
        .push(toggler);
    let tip = if s.computer.kind == Kind::Mac {
        fl!("all-keys-tip-mac")
    } else {
        fl!("all-keys-tip")
    };
    widget::tooltip(
        widget::container(row)
            .padding([0, sp.space_s])
            .height(Length::Fixed(32.0))
            .align_y(Alignment::Center)
            .max_width(360.0)
            .class(if there {
                theme::Container::Primary
            } else {
                theme::Container::Card
            }),
        text::body(tip),
        widget::tooltip::Position::Bottom,
    )
    .into()
}

/// The session is not encrypted, or with a computer that could not be verified.
fn unsafe_session(s: &SessionWindow) -> bool {
    let stats = s.session.as_ref().map(|s| s.stats.lock());
    matches!(stats, Some(Ok(stats)) if stats.unencrypted || stats.unverified)
}

fn header<'a>(id: window::Id, s: &'a SessionWindow) -> Element<'a, Message> {
    let send = to(id);
    let width = s.size.0;
    // Without a connection there is nothing to say about its safety; the name keeps its place.
    let safety: Element<'a, Message> = if s.status != Status::Live {
        widget::space::horizontal()
            .width(Length::Fixed(16.0))
            .into()
    } else {
        let symbol = if unsafe_session(s) {
            "dialog-warning-symbolic"
        } else {
            "system-lock-screen-symbolic"
        };
        icon::from_name(symbol).size(16).into()
    };
    let mut bar = widget::header_bar()
        .focused(s.focused)
        .on_drag(send(Msg::Drag))
        .on_close(send(Msg::Close))
        .on_double_click(send(Msg::Maximize))
        .start(
            widget::row::with_capacity(2)
                .spacing(theme::spacing().space_xxs)
                .align_y(Alignment::Center)
                .push(safety)
                .push_maybe((width >= FOLDED).then(|| {
                    let most = match width {
                        w if w >= 1000.0 => 24,
                        w if w >= SHORT_WORDS => 14,
                        _ => 10,
                    };
                    one_line(text::heading(short(&s.computer.name, most)))
                })),
        )
        .center(shortcuts_switch(id, s));
    if !s.full_screen {
        bar = bar
            .on_maximize(send(Msg::Maximize))
            .on_minimize(send(Msg::Minimize));
    }
    if s.status == Status::Live {
        if width < FOLDED {
            bar = bar.end(menu_button(
                id,
                s,
                Popup::More,
                "view-more-symbolic",
                fl!("more"),
            ));
        } else {
            bar = bar
                .end(menu_button(
                    id,
                    s,
                    Popup::View,
                    "video-display-symbolic",
                    fl!("menu-view"),
                ))
                .end(menu_button(
                    id,
                    s,
                    Popup::Clipboard,
                    "edit-paste-symbolic",
                    fl!("clipboard"),
                ))
                .end(menu_button(
                    id,
                    s,
                    Popup::Sound,
                    "audio-volume-high-symbolic",
                    fl!("sound"),
                ))
                .end(menu_button(
                    id,
                    s,
                    Popup::Info,
                    "help-about-symbolic",
                    fl!("connection"),
                ));
        }
    }
    let (symbol, tip) = if s.full_screen {
        ("view-restore-symbolic", fl!("leave-full-screen"))
    } else {
        ("view-fullscreen-symbolic", fl!("full-screen"))
    };
    bar = bar.end(header_icon(symbol, tip).on_press(send(Msg::FullScreen)));
    bar.into()
}

/// The words for every way a session ends.
pub fn end_words(end: &End, protocol: Protocol, name: &str) -> (String, String) {
    let name = name.to_owned();
    match end {
        End::Here => (fl!("end-here", name = name), String::new()),
        End::There => (fl!("end-there", name = name), fl!("end-there-body")),
        End::NotFound => (fl!("not-found-title", name = name), fl!("not-found-body")),
        End::NoAnswer => (fl!("no-answer-title", name = name), fl!("no-answer-body")),
        End::Refused => (fl!("refused-title", name = name), fl!("refused-body")),
        End::NotTrusted => (fl!("changed-title", name = name), fl!("changed-body")),
        End::WrongLogin => (fl!("end-login", name = name), fl!("wrong-password")),
        End::AccountLocked => (fl!("end-login", name = name), fl!("account-locked")),
        End::TooManyTries => (fl!("tries-title", name = name), fl!("tries-body")),
        End::PasswordExpired => (fl!("end-login", name = name), fl!("password-expired")),
        End::NotAllowed => (fl!("end-login", name = name), fl!("sign-in-not-allowed")),
        End::Security if protocol == Protocol::Vnc => (
            fl!("vnc-security-title", name = name),
            fl!("vnc-was-encrypted-body"),
        ),
        End::Security => (fl!("security-title", name = name), fl!("security-body")),
        End::Lost => (fl!("lost-title", name = name), fl!("lost-body")),
        End::Failed(_) => (fl!("failed-title", name = name), fl!("failed-body")),
    }
}

/// A box of words over the picture.
fn card<'a>(content: Element<'a, Message>) -> Element<'a, Message> {
    let sp = theme::spacing();
    let boxed = widget::container(content)
        .padding(sp.space_m)
        .max_width(420.0)
        .class(theme::Container::Dialog(true));
    widget::container(boxed)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .padding(sp.space_s)
        .into()
}

fn over<'a>(id: window::Id, s: &'a SessionWindow) -> Option<Element<'a, Message>> {
    let sp = theme::spacing();
    let send = to(id);
    let buttons = |list: Vec<Element<'a, Message>>| {
        widget::row::with_capacity(3)
            .spacing(sp.space_xs)
            .push(widget::space::horizontal())
            .extend(list)
    };
    match &s.status {
        Status::Live => None,
        Status::Reconnecting { .. } => {
            let row = widget::row::with_capacity(2)
                .spacing(sp.space_s)
                .align_y(Alignment::Center)
                .push(widget::indeterminate_circular().size(32.0))
                .push(text::title4(fl!("reconnecting")));
            let column = widget::column::with_capacity(2)
                .spacing(sp.space_m)
                .push(row)
                .push(buttons(vec![
                    button::standard(fl!("close"))
                        .on_press(send(Msg::Close))
                        .into(),
                ]));
            Some(card(column.into()))
        }
        Status::Ended(end) => {
            let (title, body) = end_words(end, s.protocol(), &s.computer.name);
            let mut list: Vec<Element<'a, Message>> = vec![
                button::standard(fl!("close"))
                    .on_press(send(Msg::Close))
                    .into(),
            ];
            // It starts over from the list, which asks for what is missing. After a changed certificate it is not
            // the button to press without a thought.
            let again = if *end == End::NotTrusted {
                button::standard(fl!("connect-again"))
            } else {
                button::suggested(fl!("connect-again"))
            };
            list.push(again.on_press(send(Msg::Reconnect)).into());
            let column = widget::column::with_capacity(3)
                .spacing(sp.space_s)
                .push(text::title4(title))
                .push_maybe((!body.is_empty()).then(|| text::body(body)))
                .push(buttons(list));
            Some(card(column.into()))
        }
    }
}

fn hint<'a>(id: window::Id, width: f32) -> Element<'a, Message> {
    let sp = theme::spacing();
    let words = text::body(fl!("release-hint"));
    let close = button::standard(fl!("got-it")).on_press(to(id)(Msg::HintSeen));
    let content: Element<'a, Message> = if width < NARROWEST {
        widget::column::with_capacity(2)
            .spacing(sp.space_xxs)
            .align_x(Alignment::End)
            .push(words)
            .push(close)
            .into()
    } else {
        widget::row::with_capacity(2)
            .spacing(sp.space_s)
            .align_y(Alignment::Center)
            .push(words)
            .push(close)
            .into()
    };
    let boxed = widget::container(content)
        .padding([sp.space_xxs, sp.space_s])
        .class(theme::Container::Dropdown);
    widget::container(boxed)
        .center_x(Length::Fill)
        .padding(sp.space_xs)
        .into()
}

pub fn view<'a>(_app: &'a App, id: window::Id, s: &'a SessionWindow) -> Element<'a, Message> {
    let send = to(id);
    let picture: Element<'a, Message> = match &s.view {
        Some(view) => view.view().map(move |e| send(Msg::View(e))),
        None => widget::space::horizontal().into(),
    };
    let ground = widget::container(picture)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(theme::Container::Background);
    let mut layers = cosmic::iced::widget::stack![ground]
        .width(Length::Fill)
        .height(Length::Fill);
    if s.hint && s.captured() && !(s.full_screen && s.header_shown) {
        layers = layers.push(hint(id, s.size.0));
    }
    if let Some(words) = over(id, s) {
        // The picture behind takes no presses.
        layers = layers.push(cosmic::iced::widget::opaque(words));
    }
    let mut column = widget::column::with_capacity(2);
    if s.full_screen {
        if s.header_shown {
            // Its own ground: the picture under it can have any color.
            layers = layers.push(
                widget::container(header(id, s))
                    .width(Length::Fill)
                    .class(theme::Container::Background),
            );
        }
    } else {
        column = column.push(header(id, s));
    }
    let column = column.push(layers);
    let framed = widget::container(column)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(theme::Container::Background);
    // The outline that goes with shortcuts that go there.
    if s.captured() && !s.full_screen {
        let outline = widget::container(widget::space::horizontal())
            .width(Length::Fill)
            .height(Length::Fill)
            .class(theme::Container::custom(|theme| {
                let cosmic = theme.cosmic();
                widget::container::Style {
                    border: cosmic::iced::Border {
                        color: cosmic.accent_color().into(),
                        width: 2.0,
                        radius: cosmic.radius_s().into(),
                    },
                    ..Default::default()
                }
            }));
        return cosmic::iced::widget::stack![framed, outline].into();
    }
    framed.into()
}
