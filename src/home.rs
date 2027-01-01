//! The main window: the address field, the saved computers as cards, and those nearby.

use cosmic::iced::{Alignment, ContentFit, Length};
use cosmic::widget::menu::{Item, ItemHeight, ItemWidth};
use cosmic::widget::{self, button, icon, menu, popover, text};
use cosmic::{Element, theme};
use cosmic_ext_parts::{empty, list_head};
use std::sync::LazyLock;
use telescope_core::{Computer, Kind};

use crate::app::{App, CardState, MenuAction, Message, To};
use crate::connect::{Attempt, Stage};

/// The narrowest and widest a card gets.
const CARD_MIN: f32 = 208.0;
const CARD_MAX: f32 = 264.0;
/// The widest a card gets when it has the row to itself.
const CARD_ALONE: f32 = 400.0;
/// The widest the lists get.
const PAGE_MAX: f32 = 1100.0;
/// The room the scrollbar takes beside the content.
const SCROLLBAR: f32 = 16.0;

pub fn card_id(i: usize) -> widget::Id {
    widget::Id::new(format!("card-{i}"))
}

/// The room of the list's content.
fn page_width(app: &App) -> f32 {
    let sp = theme::spacing();
    let room = app.drawer_room();
    // The last part is the scrollbar's.
    (room - 2.0 * f32::from(sp.space_m) - SCROLLBAR).min(PAGE_MAX)
}

pub fn columns(app: &App) -> usize {
    let gap = f32::from(theme::spacing().space_s);
    (((page_width(app) + gap) / (CARD_MIN + gap)).floor() as usize).max(1)
}

pub fn header_start(app: &App) -> Vec<Element<'_, Message>> {
    let when = |can: bool, label: String, action: MenuAction| {
        if can {
            Item::Button(label, None, action)
        } else {
            Item::ButtonDisabled(label, None, action)
        }
    };
    let selected = app.selected.is_some_and(|i| i < app.shown().len());
    let file = vec![
        Item::Button(fl!("menu-new"), None, MenuAction::New),
        Item::Divider,
        Item::Button(fl!("menu-quit"), None, MenuAction::Quit),
    ];
    let edit = vec![
        Item::Button(fl!("menu-undo"), None, MenuAction::Undo),
        Item::Divider,
        Item::Button(fl!("menu-address"), None, MenuAction::Search),
        Item::Divider,
        when(
            selected,
            fl!("menu-computer-settings"),
            MenuAction::ComputerSettings,
        ),
        when(selected, fl!("menu-remove"), MenuAction::Delete),
    ];
    let view = vec![
        Item::Button(fl!("menu-refresh"), None, MenuAction::Refresh),
        Item::CheckBox(
            fl!("menu-nearby"),
            None,
            app.computers.show_nearby,
            MenuAction::ShowNearby,
        ),
        Item::CheckBox(
            fl!("menu-pictures"),
            None,
            app.computers.keeps_pictures(),
            MenuAction::ShowPictures,
        ),
        Item::Divider,
        Item::Button(fl!("menu-settings"), None, MenuAction::Settings),
        Item::Button(fl!("menu-shortcuts"), None, MenuAction::Shortcuts),
        Item::Divider,
        Item::Button(fl!("menu-about"), None, MenuAction::About),
    ];
    vec![cosmic_ext_parts::named::alone(
        widget::responsive_menu_bar()
            .item_height(ItemHeight::Dynamic(40))
            .item_width(ItemWidth::Uniform(280))
            .into_element(
                cosmic::Application::core(app),
                &app.keybinds,
                app.menus.id(),
                Message::Surface,
                vec![
                    (fl!("menu-file"), file),
                    (fl!("menu-edit"), edit),
                    (fl!("menu-view"), view),
                ],
            ),
    )]
}

fn kind_name(computer: &Computer) -> Option<String> {
    Some(match computer.kind {
        Kind::Windows => fl!("kind-windows"),
        Kind::Mac => fl!("kind-mac"),
        Kind::Linux => fl!("kind-linux"),
        Kind::Unknown => return None,
    })
}

pub fn kind_word(kind: Kind) -> String {
    match kind {
        Kind::Windows => fl!("kind-windows"),
        Kind::Mac => fl!("kind-mac"),
        Kind::Linux => fl!("kind-linux"),
        Kind::Unknown => fl!("kind-unknown"),
    }
}

/// A dot and the words for it: the state is never told by color alone.
fn state_line<'a>(app: &App, computer: &Computer) -> Element<'a, Message> {
    let state = app
        .states
        .get(&computer.id)
        .copied()
        .unwrap_or(CardState::Checking);
    let cosmic = theme::active();
    let cosmic = cosmic.cosmic();
    let (dot, word) = match state {
        CardState::Checking => ("○", fl!("state-checking")),
        CardState::Ready => ("●", fl!("state-ready")),
        CardState::Asleep => ("●", fl!("state-asleep")),
        CardState::NoAnswer => ("○", fl!("state-no-answer")),
        CardState::SharingOff => ("○", fl!("state-sharing-off")),
    };
    let color = match state {
        CardState::Ready => Some(cosmic.success_text_color()),
        CardState::Asleep | CardState::SharingOff => Some(cosmic.warning_text_color()),
        _ => None,
    };
    let dot = text::caption(dot);
    let dot = match color {
        Some(color) => dot.class(theme::Text::Color(color.into())),
        None => dot,
    };
    let line = match kind_name(computer) {
        Some(kind) => format!("{kind} · {word}"),
        None => word,
    };
    widget::row::with_capacity(2)
        .spacing(theme::spacing().space_xxs)
        .push(dot)
        .push(one_line(text::caption(line)))
        .into()
}

pub fn one_line(t: widget::Text<'_, cosmic::Theme>) -> widget::Text<'_, cosmic::Theme> {
    use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit};
    t.wrapping(cosmic::iced::core::text::Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

fn card_menu<'a>(app: &App, computer: &Computer) -> Element<'a, Message> {
    let id = computer.id.clone();
    let asleep = app.states.get(&id) == Some(&CardState::Asleep);
    let entry = |label: String, message: Option<Message>| {
        menu::menu_button(vec![text::body(label).into()]).on_press_maybe(message)
    };
    let items = widget::column::with_capacity(5)
        .push(
            entry(fl!("connect"), Some(Message::Connect(To::Card(id.clone()))))
                .id(FIRST_ENTRY.clone()),
        )
        .push(entry(
            fl!("wake"),
            asleep.then(|| Message::Wake(id.clone())),
        ))
        .push(menu_divider())
        .push(entry(
            fl!("menu-computer-settings"),
            Some(Message::ComputerSettings(id.clone())),
        ))
        .push(entry(fl!("menu-remove"), Some(Message::Remove(id))));
    menu_box(items.into(), 220.0)
}

pub fn menu_divider<'a, M: 'a>() -> Element<'a, M> {
    let sp = theme::spacing();
    widget::container(widget::divider::horizontal::default())
        .padding([sp.space_xxxs, sp.space_s])
        .into()
}

/// The first entry of whichever small menu is open. It gets the keyboard, so that Tab walks the menu.
pub static FIRST_ENTRY: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("menu-first"));

/// The box a small menu of our own is drawn in. It takes the presses on it, so that a popover does not close under one.
pub fn menu_box<'a>(items: Element<'a, Message>, width: f32) -> Element<'a, Message> {
    let sp = theme::spacing();
    let boxed = widget::container(items)
        .padding([sp.space_xxs, 0])
        .width(Length::Fixed(width))
        .class(theme::Container::Dropdown);
    widget::mouse_area(boxed).on_press(Message::Nothing).into()
}

fn card<'a>(app: &'a App, i: usize, computer: &'a Computer, width: f32) -> Element<'a, Message> {
    let sp = theme::spacing();
    let inner = width - 2.0 * f32::from(sp.space_xxs);
    let tall = (inner * 9.0 / 16.0).round();
    let picture: Element<'a, Message> = match app.pictures.get(&computer.id) {
        Some(handle) => widget::image(handle.clone())
            .content_fit(ContentFit::Cover)
            .width(Length::Fixed(inner))
            .height(Length::Fixed(tall))
            .into(),
        None => widget::container(icon::from_name("video-display-symbolic").size(48))
            .center_x(Length::Fixed(inner))
            .center_y(Length::Fixed(tall))
            .class(theme::Container::Card)
            .into(),
    };
    let more_w = f32::from(sp.space_l);
    let words = widget::column::with_capacity(2)
        .width(Length::Fixed(inner - more_w))
        .push(one_line(text::heading(computer.name.as_str())))
        .push(state_line(app, computer));
    // The card's button would color its words like a link.
    let words = widget::container(words).class(theme::Container::custom(|theme| {
        widget::container::Style {
            text_color: Some(theme.cosmic().on_bg_color().into()),
            ..Default::default()
        }
    }));
    let body = widget::column::with_capacity(2)
        .spacing(sp.space_xxs)
        .push(picture)
        .push(words);
    let open = button::custom(body)
        .id(card_id(i))
        .padding(sp.space_xxs)
        .selected(app.selected == Some(i))
        .class(theme::Button::Image)
        .on_press(Message::Connect(To::Card(computer.id.clone())));
    let open =
        widget::container(cosmic_ext_parts::named::alone(open)).class(theme::Container::Card);
    let more = button::icon(icon::from_name("view-more-symbolic"))
        .extra_small()
        .tooltip(fl!("more"))
        .on_press(Message::CardMenu(Some(computer.id.clone())));
    let mut more = popover(more).position(popover::Position::Bottom);
    if app.card_menu.as_ref() == Some(&computer.id) {
        more = more
            .popup(card_menu(app, computer))
            .on_close(Message::CardMenu(None));
    }
    let corner = widget::container(more)
        .width(Length::Fixed(width))
        .align_x(Alignment::End)
        .align_bottom(Length::Fill)
        .padding(sp.space_xxs);
    let whole = cosmic::iced::widget::stack![open, corner];
    widget::mouse_area(whole)
        .on_right_press(Message::CardMenu(Some(computer.id.clone())))
        .into()
}

fn nearby<'a>(app: &'a App) -> Option<Element<'a, Message>> {
    let mut rows = widget::settings::section();
    let mut any = false;
    for (i, near) in app.nearby_new() {
        any = true;
        let address = near
            .addresses
            .first()
            .map_or_else(|| near.host.clone(), ToString::to_string);
        let words = widget::column::with_capacity(2)
            .width(Length::Fill)
            .push(one_line(text::body(near.name.as_str())))
            .push(one_line(text::caption(format!(
                "{} · {address}",
                kind_word(near.kind)
            ))));
        rows = rows.add(widget::settings::item_row(vec![
            icon::from_name("video-display-symbolic").size(16).into(),
            words.into(),
            button::standard(fl!("connect"))
                .on_press(Message::Connect(To::Nearby(i)))
                .into(),
        ]));
    }
    // While nothing is found yet, the heading shows that the search runs.
    let searching = app.searching.then(|| {
        widget::tooltip(
            widget::indeterminate_circular().size(16.0),
            text::body(fl!("searching")),
            widget::tooltip::Position::Left,
        )
        .into()
    });
    (any || app.searching).then(|| {
        widget::column::with_capacity(2)
            .spacing(theme::spacing().space_xs)
            .push(list_head::view(fl!("nearby"), searching))
            .push_maybe(any.then_some(rows))
            .into()
    })
}

fn address<'a>(app: &'a App) -> Element<'a, Message> {
    let sp = theme::spacing();
    let mut field = widget::text_input(fl!("address-placeholder"), app.address.as_str())
        .id(app.address_id.clone())
        .leading_icon(icon::from_name("system-search-symbolic").size(16).into())
        .width(Length::Fill);
    // It keeps the keyboard under a dialog, whose own fields and buttons get the keys as well. Correcting
    // the address of a try that failed closes the message; everywhere else it takes nothing.
    let quiet = |a: &Attempt| {
        matches!(
            a.stage,
            Stage::Looking | Stage::Connecting | Stage::Failed(_)
        )
    };
    if app.new.is_none() && app.attempt.as_ref().is_none_or(quiet) {
        field = field.on_input(Message::Address);
        if !app.address.is_empty() {
            // As the toolkit's own, at a size that leaves the height of the field alone.
            field = field.trailing_icon(
                button::icon(icon::from_name("edit-clear-symbolic").size(16))
                    .padding(4)
                    .on_press(Message::ClearAddress)
                    .into(),
            );
        }
    }
    if app.new.is_none() && app.attempt.is_none() {
        field = field.on_submit(|_| Message::Connect(To::Typed));
    }
    let mut column = widget::column::with_capacity(3)
        .spacing(sp.space_xxs)
        .max_width(480.0)
        .push(field);
    if app.address_bad {
        column = column.push(text::caption(fl!("address-bad")));
    } else if !app.address.trim().is_empty() {
        let row = widget::row::with_capacity(3)
            .spacing(sp.space_s)
            .align_y(Alignment::Center)
            .push(icon::from_name("video-display-symbolic").size(16))
            .push(one_line(text::body(app.address.trim())).width(Length::Fill))
            .push(button::suggested(fl!("connect")).on_press(Message::Connect(To::Typed)));
        column = column.push(
            widget::container(row)
                .padding([sp.space_xxs, sp.space_s])
                .class(theme::Container::Card),
        );
    }
    widget::container(column).center_x(Length::Fill).into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let new = list_head::new_button(fl!("new"), Some(Message::Menu(MenuAction::New)));
    let shown = app.shown();
    let mut page = widget::column::with_capacity(4)
        .spacing(sp.space_m)
        .max_width(PAGE_MAX)
        .push(address(app));
    if app.store_failed {
        page = page.push(text::body(fl!("store-failed")));
    }
    // While an address is typed, connecting to it is the one thing to do.
    let typing = !app.address.trim().is_empty() && !app.address_bad;
    if shown.is_empty() {
        if !typing {
            let empty = empty::page("video-display-symbolic", fl!("empty-title"))
                .buttons([(fl!("new"), Message::Menu(MenuAction::New))])
                .view();
            page = page.push(widget::container(empty).height(Length::Fixed(220.0)));
        }
    } else {
        let gap = f32::from(sp.space_s);
        let n = columns(app) as f32;
        let widest = if n > 1.0 { CARD_MAX } else { CARD_ALONE };
        let width = ((page_width(app) - gap * (n - 1.0)) / n)
            .floor()
            .min(widest);
        let cards = shown
            .into_iter()
            .enumerate()
            .map(|(i, c)| card(app, i, c, width))
            .collect::<Vec<_>>();
        page = page.push(
            widget::column::with_capacity(2)
                .spacing(sp.space_xs)
                .push(list_head::view(fl!("computers"), Some(new)))
                .push(widget::flex_row(cards).spacing(sp.space_s)),
        );
    }
    if app.computers.show_nearby
        && let Some(near) = nearby(app)
    {
        page = page.push(near);
    }
    let page = widget::container(page)
        .center_x(Length::Fill)
        .padding([sp.space_s, sp.space_m, sp.space_m, sp.space_m]);
    widget::scrollable(page).height(Length::Fill).into()
}
