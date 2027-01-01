//! The list of computers: removing one, the menu, the keys and closing.

use std::time::Duration;

use cosmic::Application;
use cosmic::app::Task;
use cosmic::iced::keyboard::{Key, Modifiers, key::Named};
use cosmic::iced::window;
use cosmic::widget::{self, toaster};
use telescope_core::Id;
use telescope_core::secrets::KeyringError;

use crate::app::{App, MenuAction, Message, NewComputer, blocking, focus_soon};
use crate::drawer::Drawer;
use crate::{dialogs, home, session};

/// How long a removed computer can be brought back.
const UNDO_FOR: Duration = Duration::from_secs(15);

impl App {
    pub(crate) fn remove(&mut self, id: &Id) -> Task<Message> {
        if self.computer(id).is_none() {
            return Task::none();
        }
        self.card_menu = None;
        self.drawer = None;
        self.selected = None;
        let earlier = self.forget_removed();
        self.numbers += 1;
        let number = self.numbers;
        self.removed = Some((number, id.clone()));
        let toast = self
            .toasts
            .push(
                toaster::Toast::new(fl!("toast-removed"))
                    .action(fl!("undo"), |_| Message::Undo)
                    .duration(UNDO_FOR),
            )
            .map(cosmic::Action::App);
        let later = cosmic::task::future(async move {
            tokio::time::sleep(UNDO_FOR).await;
            Message::Forgotten(number)
        });
        Task::batch([earlier, toast, later])
    }

    /// Deletes a removed computer, with its password and picture.
    pub(crate) fn forget_removed(&mut self) -> Task<Message> {
        let Some((_, id)) = self.removed.take() else {
            return Task::none();
        };
        self.states.remove(&id);
        self.pictures.remove(&id);
        let (backend, store) = (self.world.backend.clone(), self.world.store.clone());
        let deleted = blocking(
            move || match backend.forget_password(&id, None) {
                // Without a keyring there is no password to leave behind.
                Ok(()) | Err(KeyringError::NoService) => {
                    if store.remove(&id).is_ok() {
                        Message::Nothing
                    } else {
                        Message::Toast(fl!("toast-not-saved"))
                    }
                }
                // The computer stays in the list, where its password can still be reached.
                Err(_) => Message::NotForgotten(id, true),
            },
            |done| done,
        );
        deleted.chain(self.load())
    }

    pub(crate) fn escape(&mut self, captured: bool) -> Task<Message> {
        if self.menus.escape(captured) {
            return Task::none();
        }
        if self.card_menu.take().is_some() || self.new.take().is_some() {
            return Task::none();
        }
        if self.attempt.take().is_some() || self.drawer.take().is_some() {
            return Task::none();
        }
        self.selected = None;
        self.address.clear();
        self.address_bad = false;
        Task::none()
    }

    /// Closing the list ends the app, unless a computer is connected: then the list is only put away.
    pub(crate) fn close_main(&mut self) -> Task<Message> {
        match self.main() {
            Some(main) if !self.sessions.is_empty() => {
                self.put_away = true;
                window::minimize(main, true)
            }
            _ => self.quit(),
        }
    }

    pub(crate) fn quit(&mut self) -> Task<Message> {
        // On this thread: the process ends next.
        for session in self.sessions.values() {
            session::keep_picture(&self.world.store, session);
        }
        // Off this thread: the keyring may stop to ask for its password.
        let removed = self.forget_removed();
        for session in self.sessions.values() {
            session.detach();
        }
        let sessions = std::mem::take(&mut self.sessions);
        let sizes = Task::batch(sessions.values().map(|s| session::keep_size(self, s)));
        removed.chain(sizes).chain(cosmic::iced::exit())
    }

    pub(crate) fn menu(&mut self, action: MenuAction) -> Task<Message> {
        let selected = self
            .selected
            .and_then(|i| self.shown().get(i).copied())
            .map(|c| c.id.clone());
        match action {
            MenuAction::New => {
                self.new = Some(NewComputer::default());
                focus_soon(dialogs::ADDRESS.clone())
            }
            MenuAction::Quit => self.quit(),
            MenuAction::Undo => self.update(Message::Undo),
            MenuAction::Search => widget::text_input::focus(self.address_id.clone()),
            MenuAction::ComputerSettings => match selected {
                Some(id) => self.update(Message::ComputerSettings(id)),
                None => Task::none(),
            },
            MenuAction::Delete => match selected {
                Some(id) => self.remove(&id),
                None => Task::none(),
            },
            MenuAction::Refresh => Task::batch([self.look(), self.browse()]),
            MenuAction::ShowNearby => self.update(Message::ShowNearby(!self.computers.show_nearby)),
            MenuAction::ShowPictures => {
                self.update(Message::KeepPictures(!self.computers.keeps_pictures()))
            }
            MenuAction::Settings => self.show_drawer(Drawer::App),
            MenuAction::Shortcuts => self.show_drawer(Drawer::Shortcuts),
            MenuAction::About => self.show_drawer(Drawer::About),
        }
    }

    pub(crate) fn show_drawer(&mut self, drawer: Drawer) -> Task<Message> {
        self.drawer = (self.drawer.as_ref() != Some(&drawer)).then_some(drawer);
        Task::none()
    }

    pub(crate) fn key(
        &mut self,
        window: window::Id,
        key: Key,
        modifiers: Modifiers,
        captured: bool,
        repeat: bool,
    ) -> Task<Message> {
        if self.sessions.contains_key(&window) {
            session::key(self, window, key);
            return Task::none();
        }
        if Some(window) != self.main() {
            return Task::none();
        }
        if key == Key::Named(Named::Escape) {
            return self.escape(captured);
        }
        if self.attempt.is_some() || self.new.is_some() {
            return Task::none();
        }
        if !captured && !modifiers.control() {
            let step = match key {
                Key::Named(Named::ArrowLeft) => Some(-1),
                Key::Named(Named::ArrowRight) => Some(1),
                Key::Named(Named::ArrowUp) => Some(-(home::columns(self) as isize)),
                Key::Named(Named::ArrowDown) => Some(home::columns(self) as isize),
                _ => None,
            };
            let cards = self.shown().len();
            if let Some(step) = step
                && cards > 0
            {
                let next = match self.selected {
                    Some(i) => i.saturating_add_signed(step),
                    None => 0,
                };
                let next = if next < cards {
                    next
                } else {
                    self.selected.unwrap_or(0)
                };
                self.selected = Some(next);
                return widget::button::focus(home::card_id(next));
            }
        }
        // A key a text field used is not a shortcut, and a held Delete removes one computer.
        let delete = key == Key::Named(Named::Delete);
        if delete && (captured || repeat) {
            return Task::none();
        }
        if modifiers.control() && matches!(&key, Key::Character(c) if c == "/" || c == "?") {
            return self.menu(MenuAction::Shortcuts);
        }
        // Not in the table of shortcuts: the menu shows one for each entry.
        if modifiers == Modifiers::CTRL && matches!(&key, Key::Character(c) if c == "l") {
            return self.menu(MenuAction::Search);
        }
        let action = self
            .keybinds
            .iter()
            .find(|(bind, _)| bind.matches(modifiers, &key, None))
            .map(|(_, a)| *a);
        match action {
            Some(action) => self.menu(action),
            None => Task::none(),
        }
    }
}
