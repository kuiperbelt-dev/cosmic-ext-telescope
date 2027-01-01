//! The dialogs over the main window: one for each thing a try to connect asks or says, and the new computer.

use std::sync::LazyLock;

use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, button, text};
use cosmic::{Element, theme};
use telescope_core::secrets::KeyringError;
use telescope_core::{Kind, Protocol};

use crate::app::{App, Message};
use crate::connect::{Attempt, Fault, Problem, Stage};
use crate::home::kind_word;
use cosmic_ext_parts::named::alone;

pub static PRIMARY: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("dialog-primary"));
pub static CANCEL: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("dialog-cancel"));
pub static NAME: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("sign-in-name"));
pub static PASSWORD: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("sign-in-password"));
pub static ADDRESS: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("new-address"));

fn cancel<'a>() -> Element<'a, Message> {
    // An id in a row whose other buttons come and go needs a place of its own.
    alone(
        button::standard(fl!("cancel"))
            .id(CANCEL.clone())
            .on_press(Message::Cancel),
    )
}

fn primary<'a>(label: String, message: Option<Message>) -> Element<'a, Message> {
    alone(
        button::suggested(label)
            .id(PRIMARY.clone())
            .on_press_maybe(message),
    )
}

fn field<'a>(label: String, input: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    widget::column::with_capacity(2)
        .spacing(theme::spacing().space_xxxs)
        .push(text::body(label))
        .push(input)
        .into()
}

fn sign_in(a: &Attempt, refused: Option<Fault>, show: bool) -> widget::Dialog<'_, Message> {
    let sp = theme::spacing();
    let name = field(
        fl!("name"),
        widget::text_input("", a.user.as_str())
            .id(NAME.clone())
            .on_input(Message::User)
            .on_submit(|_| Message::SignIn),
    );
    let password = field(
        fl!("password"),
        widget::secure_input("", a.password.as_str(), Some(Message::ShowPassword), !show)
            .id(PASSWORD.clone())
            .on_input(Message::PasswordTyped)
            .on_submit(|_| Message::SignIn),
    );
    let keyring = a.keyring.map(|problem| match problem {
        KeyringError::Locked | KeyringError::Dismissed => fl!("keyring-locked"),
        KeyringError::NoService => fl!("keyring-none"),
        KeyringError::Failed => fl!("keyring-failed"),
    });
    // The line keeps its place, so that nothing moves when it is filled.
    let error = match refused {
        Some(fault) => text::body(match fault {
            Fault::Wrong if !a.asks_name => fl!("wrong-password-only"),
            Fault::Wrong => fl!("wrong-password"),
            Fault::Locked => fl!("account-locked"),
            Fault::Expired => fl!("password-expired"),
            Fault::NotAllowed => fl!("sign-in-not-allowed"),
        })
        .class(theme::Text::Color(
            theme::active().cosmic().destructive_text_color().into(),
        )),
        None => text::body(String::new()),
    };
    let can_keep = a.keyring != Some(KeyringError::NoService);
    let remember = widget::checkbox(a.remember && can_keep)
        .label(fl!("remember"))
        .on_toggle_maybe(can_keep.then_some(Message::Remember));
    let body = widget::column::with_capacity(6)
        .spacing(sp.space_xs)
        .push_maybe(a.asks_name.then_some(name))
        .push(password)
        .push(error)
        .push(remember)
        .push_maybe(keyring.map(text::caption))
        .push_maybe((a.open_mac() && !a.wants_fast()).then(|| text::caption(fl!("mac-open"))))
        .push_maybe(
            (a.computer.kind == Kind::Mac && a.mac_decoder.is_none())
                .then(|| text::caption(fl!("mac-faster"))),
        );
    let kind = match a.computer.kind {
        Kind::Unknown => a.computer.address.clone(),
        kind => format!("{} · {}", kind_word(kind), a.computer.address),
    };
    let connect = primary(fl!("connect"), a.can_sign_in().then_some(Message::SignIn));
    let connect = if a.password.is_empty() {
        let why = if a.asks_name {
            fl!("password-needed")
        } else {
            fl!("password-asked")
        };
        widget::tooltip(connect, text::body(why), widget::tooltip::Position::Top).into()
    } else {
        connect
    };
    widget::dialog()
        .title(fl!("sign-in-title", name = a.computer.name.clone()))
        .body(kind)
        .control(body)
        .secondary_action(cancel())
        .primary_action(connect)
}

/// Below this width of the window a fingerprint takes four lines instead of two.
const NARROW: f32 = 560.0;

/// A certificate's fingerprint, sixteen bytes to a line, or eight where that does not fit.
fn fingerprint<'a>(label: String, value: &str, narrow: bool) -> Element<'a, Message> {
    let bytes: Vec<&str> = value.split(':').collect();
    let lines = bytes.chunks(if narrow { 8 } else { 16 }).fold(
        widget::column::with_capacity(5).push(text::caption(label)),
        |lines, chunk| lines.push(text::monotext(chunk.join(":")).size(12)),
    );
    widget::container(lines)
        .padding(theme::spacing().space_xs)
        .width(Length::Fill)
        .class(theme::Container::Card)
        .into()
}

/// Prints the SHA-256 fingerprints of the certificates that Windows' Remote Desktop has. Short, because it may have to
/// be typed there by hand.
pub const WINDOWS_CHECK: &str =
    "dir 'Cert:\\LocalMachine\\Remote Desktop' | % { $_.GetCertHashString('SHA256') }";

/// The fingerprints of the question, and below them how to find the right one on the other computer, where that is known.
fn with_check<'a>(a: &Attempt, shown: Element<'a, Message>, how: bool) -> Element<'a, Message> {
    let sp = theme::spacing();
    let windows = matches!(a.computer.kind, Kind::Windows | Kind::Unknown);
    if a.protocol != Protocol::Rdp || !windows {
        return shown;
    }
    let steps = how.then(|| {
        let command = widget::container(text::monotext(WINDOWS_CHECK).size(12))
            .padding(sp.space_xs)
            .width(Length::Fill)
            .class(theme::Container::Card);
        widget::column::with_capacity(4)
            .spacing(sp.space_xs)
            .push(text::body(fl!("check-windows")))
            .push(command)
            .push(text::body(fl!("check-same")))
            .push(button::standard(fl!("copy-command")).on_press(Message::CopyCheck))
    });
    widget::column::with_capacity(3)
        .spacing(sp.space_xs)
        .push(shown)
        .push(button::link(fl!("how-to-check")).on_press(Message::HowToCheck))
        .push_maybe(steps)
        .into()
}

fn waiting<'a>(title: String, line: Option<String>) -> widget::Dialog<'a, Message> {
    let words = widget::column::with_capacity(2)
        .width(Length::Fill)
        .push(text::title4(title))
        .push_maybe(line.map(text::body));
    let row = widget::row::with_capacity(2)
        .spacing(theme::spacing().space_s)
        .align_y(Alignment::Center)
        .push(widget::indeterminate_circular().size(32.0))
        .push(words);
    widget::dialog().control(row).secondary_action(cancel())
}

fn attempt_dialog(a: &Attempt, narrow: bool) -> widget::Dialog<'_, Message> {
    let sp = theme::spacing();
    let name = a.computer.name.clone();
    match &a.stage {
        Stage::Looking | Stage::Connecting => waiting(fl!("connecting-title", name = name), None),
        Stage::Waking { .. } => waiting(fl!("waking-title", name = name), Some(fl!("waking-body"))),
        Stage::Which { rdp, vnc } => {
            let way = |title: String, line: String, message| {
                let words = widget::column::with_capacity(2)
                    .width(Length::Fill)
                    .push(text::body(title))
                    .push(text::caption(line));
                button::custom(words)
                    .width(Length::Fill)
                    .padding([sp.space_xxs, sp.space_s])
                    .class(theme::Button::Standard)
                    .on_press(message)
            };
            let ways = widget::column::with_capacity(2)
                .spacing(sp.space_xxs)
                .push(way(
                    fl!("way-rdp"),
                    fl!("way-rdp-line"),
                    Message::Which(Protocol::Rdp, *rdp),
                ))
                .push(way(
                    fl!("way-vnc"),
                    fl!("way-vnc-line"),
                    Message::Which(Protocol::Vnc, *vnc),
                ));
            widget::dialog()
                .title(fl!("which-title", name = name))
                .control(ways)
                .secondary_action(cancel())
        }
        Stage::SignIn { refused, show } => sign_in(a, *refused, *show),
        Stage::Trust {
            fingerprint: now,
            old: None,
            how,
            ..
        } => widget::dialog()
            .title(fl!("trust-title", name = name))
            .body(fl!("trust-body"))
            .control(with_check(
                a,
                fingerprint(fl!("fingerprint"), now, narrow),
                *how,
            ))
            .secondary_action(cancel())
            .primary_action(primary(fl!("trust"), Some(Message::TrustYes))),
        Stage::Trust {
            fingerprint: now,
            old: Some(old),
            how,
            ..
        } => widget::dialog()
            .title(fl!("changed-title", name = name))
            .icon(widget::icon::from_name("dialog-warning-symbolic").size(24))
            .body(fl!("changed-body"))
            .control(with_check(
                a,
                widget::column::with_capacity(2)
                    .spacing(sp.space_xxs)
                    .push(fingerprint(fl!("fingerprint-before"), old, narrow))
                    .push(fingerprint(fl!("fingerprint-now"), now, narrow))
                    .into(),
                *how,
            ))
            // Cancel is the main button here, and has the keyboard.
            .secondary_action(button::standard(fl!("trust-new")).on_press(Message::TrustYes))
            .primary_action(alone(
                button::suggested(fl!("cancel"))
                    .id(CANCEL.clone())
                    .on_press(Message::Cancel),
            )),
        Stage::Unsafe { encrypted, .. } => widget::dialog()
            .title(if *encrypted {
                fl!("unverified-title", name = name)
            } else {
                fl!("unencrypted-title", name = name)
            })
            .icon(widget::icon::from_name("dialog-warning-symbolic").size(24))
            .body(if *encrypted {
                fl!("unverified-body")
            } else {
                fl!("unencrypted-body")
            })
            // Cancel is the main button here, and has the keyboard.
            .secondary_action(button::standard(fl!("connect-anyway")).on_press(Message::UnsafeYes))
            .primary_action(alone(
                button::suggested(fl!("cancel"))
                    .id(CANCEL.clone())
                    .on_press(Message::Cancel),
            )),
        Stage::Asleep { tried } => widget::dialog()
            .title(if *tried {
                fl!("still-asleep-title", name = name)
            } else {
                fl!("asleep-title", name = name)
            })
            .body(if *tried {
                fl!("still-asleep-body")
            } else {
                fl!("asleep-body")
            })
            .secondary_action(cancel())
            .primary_action(primary(fl!("wake"), Some(Message::WakeAttempt))),
        Stage::Failed(problem) => failed(a, *problem),
    }
}

fn failed(a: &Attempt, problem: Problem) -> widget::Dialog<'_, Message> {
    let name = a.computer.name.clone();
    let (title, body) = match problem {
        Problem::NotFound => (fl!("not-found-title", name = name), fl!("not-found-body")),
        Problem::NoAnswer => (fl!("no-answer-title", name = name), fl!("no-answer-body")),
        Problem::Refused => (fl!("refused-title", name = name), fl!("refused-body")),
        Problem::SharingOff => {
            let body = match a.computer.kind {
                Kind::Windows => fl!("sharing-off-windows"),
                Kind::Mac => fl!("sharing-off-mac"),
                Kind::Linux => fl!("sharing-off-linux"),
                Kind::Unknown => fl!("sharing-off-unknown"),
            };
            (fl!("sharing-off-title", name = name), body)
        }
        Problem::NotProven => (
            fl!("not-trusted-title", name = name),
            fl!("not-proven-body"),
        ),
        Problem::NotTrusted => (
            fl!("not-trusted-title", name = name),
            fl!("not-trusted-body"),
        ),
        Problem::Security => (fl!("security-title", name = name), fl!("security-body")),
        Problem::Lost => (fl!("lost-title", name = name), fl!("lost-body")),
        Problem::VncSecurity => {
            let body = if a.computer.fingerprint(Protocol::Vnc).is_some() {
                fl!("vnc-was-encrypted-body")
            } else {
                fl!("vnc-security-body")
            };
            (fl!("vnc-security-title", name = name), body)
        }
        Problem::TooManyTries => (fl!("tries-title", name = name), fl!("tries-body")),
        Problem::NotSaved => (fl!("not-saved-title", name = name), fl!("not-saved-body")),
        Problem::Failed => (fl!("failed-title", name = name), fl!("failed-body")),
    };
    let mut dialog = widget::dialog()
        .title(title)
        .body(body)
        .secondary_action(cancel())
        .primary_action(primary(fl!("try-again"), Some(Message::Retry)));
    if matches!(problem, Problem::NoAnswer | Problem::NotFound) {
        dialog = dialog
            .tertiary_action(button::standard(fl!("edit-address")).on_press(Message::EditAddress));
    }
    dialog
}

pub fn dialog(app: &App) -> Option<Element<'_, Message>> {
    if let Some(a) = &app.attempt {
        return Some(attempt_dialog(a, app.main_w < NARROW).into());
    }
    let new = app.new.as_ref()?;
    let address = field(
        fl!("address"),
        widget::text_input(fl!("address-example"), new.address.as_str())
            .id(ADDRESS.clone())
            .on_input(Message::NewAddress)
            .on_submit(|_| Message::NewCreate),
    );
    let name = field(
        fl!("name"),
        widget::text_input("", new.name.as_str())
            .on_input(Message::NewName)
            .on_submit(|_| Message::NewCreate),
    );
    let body = widget::column::with_capacity(3)
        .spacing(theme::spacing().space_xs)
        .push(address)
        .push(text::caption(if new.bad_address {
            fl!("address-bad")
        } else {
            String::new()
        }))
        .push(name);
    Some(
        widget::dialog()
            .title(fl!("new-title"))
            .control(body)
            .secondary_action(cancel())
            .primary_action(primary(
                fl!("add"),
                (!new.address.trim().is_empty()).then_some(Message::NewCreate),
            ))
            .into(),
    )
}
