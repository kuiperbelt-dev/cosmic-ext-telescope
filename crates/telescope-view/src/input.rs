//! Keys and buttons held down, the combinations the app keeps for itself, and key codes.

use cosmic::iced::keyboard::{Modifiers, key};
use telescope_session::{Button, Input};

pub const KEY_ESC: u16 = 1;
pub const KEY_ENTER: u16 = 28;
const KEY_ALT: [u16; 2] = [56, 100];
const KEY_SUPER: [u16; 2] = [125, 126];

/// What a key press or release means.
#[derive(Debug, PartialEq)]
pub enum KeyAction {
    /// Send these; the list may be empty.
    Send(Vec<Input>),
    /// Ctrl+Alt+Esc: send these, and give the shortcuts back to this computer.
    Release(Vec<Input>),
    /// Ctrl+Alt+Enter: send these, and enter or leave full screen.
    FullScreen(Vec<Input>),
}

/// What is down on the other computer because of us.
#[derive(Default)]
pub struct Held {
    keys: Vec<u16>,
    buttons: Vec<Button>,
    /// Alt and its symbol, pressed here while the shortcuts stay here and not sent yet.
    alt: Option<(u16, u32)>,
}

impl Held {
    /// `typing` is whether the picture has the keyboard. The app's own combinations work without it.
    /// `there` is whether the desktop's shortcuts go to the other computer. While they stay here,
    /// Super is this computer's alone, and Alt is sent only once a key or button follows it: pressed
    /// by itself or with Tab it would open menus there.
    pub fn key(
        &mut self,
        (code, keysym): (u16, u32),
        down: bool,
        repeat: bool,
        modifiers: Modifiers,
        typing: bool,
        there: bool,
    ) -> KeyAction {
        if down {
            let ours = modifiers.control() && modifiers.alt();
            if ours && (code == KEY_ESC || code == KEY_ENTER || code == 96) {
                // The other computer has Ctrl and Alt down by now.
                let release = if repeat {
                    Vec::new()
                } else {
                    self.release_all()
                };
                return match code {
                    _ if repeat => KeyAction::Send(release),
                    KEY_ESC => KeyAction::Release(release),
                    _ => KeyAction::FullScreen(release),
                };
            }
            // The other computer repeats held keys itself.
            if repeat || !typing || self.keys.contains(&code) {
                return KeyAction::Send(Vec::new());
            }
            if !there && KEY_SUPER.contains(&code) {
                return KeyAction::Send(Vec::new());
            }
            if !there && KEY_ALT.contains(&code) && self.alt.is_none() {
                self.alt = Some((code, keysym));
                return KeyAction::Send(Vec::new());
            }
            let mut inputs = self.held_back();
            self.keys.push(code);
            inputs.push(Input::Key { code, keysym, down });
            return KeyAction::Send(inputs);
        } else {
            if self.alt.is_some_and(|(held, _)| held == code) {
                self.alt = None;
                return KeyAction::Send(Vec::new());
            }
            let Some(at) = self.keys.iter().position(|k| *k == code) else {
                return KeyAction::Send(Vec::new());
            };
            self.keys.remove(at);
        }
        KeyAction::Send(vec![Input::Key { code, keysym, down }])
    }

    /// The press of an Alt held back, which now has to go out first.
    pub fn held_back(&mut self) -> Vec<Input> {
        let Some((code, keysym)) = self.alt.take() else {
            return Vec::new();
        };
        self.keys.push(code);
        vec![Input::Key {
            code,
            keysym,
            down: true,
        }]
    }

    /// The input for a button going down or up, if the other computer has to hear of it.
    pub fn button(&mut self, button: Button, down: bool) -> Option<Input> {
        if down {
            if self.buttons.contains(&button) {
                return None;
            }
            self.buttons.push(button);
        } else {
            let at = self.buttons.iter().position(|b| *b == button)?;
            self.buttons.remove(at);
        }
        Some(Input::Button { button, down })
    }

    pub fn dragging(&self) -> bool {
        !self.buttons.is_empty()
    }

    /// Lets go of everything.
    pub fn release_all(&mut self) -> Vec<Input> {
        self.alt = None;
        if self.keys.is_empty() && self.buttons.is_empty() {
            return Vec::new();
        }
        self.keys.clear();
        self.buttons.clear();
        vec![Input::ReleaseAll]
    }
}

/// Notches of the wheel, positive up and right, from what the window system reports: notches
/// with positive up and left, or a touchpad's screen pixels.
pub fn notches(delta: cosmic::iced::mouse::ScrollDelta, scale: f32) -> (f32, f32) {
    use cosmic::iced::mouse::ScrollDelta;
    match delta {
        ScrollDelta::Lines { x, y } => (-x, y),
        // A wheel notch is 15 logical units of touchpad scrolling.
        ScrollDelta::Pixels { x, y } => (-x / (15.0 * scale), y / (15.0 * scale)),
    }
}

/// The Linux key code of a physical key.
pub fn linux_code(physical: key::Physical) -> Option<u16> {
    use key::Code as C;
    let code = match physical {
        key::Physical::Code(code) => code,
        key::Physical::Unidentified(key::NativeCode::Xkb(raw)) => {
            return u16::try_from(raw).ok().filter(|c| *c != 0);
        }
        key::Physical::Unidentified(_) => return None,
    };
    Some(match code {
        C::Escape => 1,
        C::Digit1 => 2,
        C::Digit2 => 3,
        C::Digit3 => 4,
        C::Digit4 => 5,
        C::Digit5 => 6,
        C::Digit6 => 7,
        C::Digit7 => 8,
        C::Digit8 => 9,
        C::Digit9 => 10,
        C::Digit0 => 11,
        C::Minus => 12,
        C::Equal => 13,
        C::Backspace => 14,
        C::Tab => 15,
        C::KeyQ => 16,
        C::KeyW => 17,
        C::KeyE => 18,
        C::KeyR => 19,
        C::KeyT => 20,
        C::KeyY => 21,
        C::KeyU => 22,
        C::KeyI => 23,
        C::KeyO => 24,
        C::KeyP => 25,
        C::BracketLeft => 26,
        C::BracketRight => 27,
        C::Enter => 28,
        C::ControlLeft => 29,
        C::KeyA => 30,
        C::KeyS => 31,
        C::KeyD => 32,
        C::KeyF => 33,
        C::KeyG => 34,
        C::KeyH => 35,
        C::KeyJ => 36,
        C::KeyK => 37,
        C::KeyL => 38,
        C::Semicolon => 39,
        C::Quote => 40,
        C::Backquote => 41,
        C::ShiftLeft => 42,
        C::Backslash => 43,
        C::KeyZ => 44,
        C::KeyX => 45,
        C::KeyC => 46,
        C::KeyV => 47,
        C::KeyB => 48,
        C::KeyN => 49,
        C::KeyM => 50,
        C::Comma => 51,
        C::Period => 52,
        C::Slash => 53,
        C::ShiftRight => 54,
        C::NumpadMultiply => 55,
        C::AltLeft => 56,
        C::Space => 57,
        C::CapsLock => 58,
        C::F1 => 59,
        C::F2 => 60,
        C::F3 => 61,
        C::F4 => 62,
        C::F5 => 63,
        C::F6 => 64,
        C::F7 => 65,
        C::F8 => 66,
        C::F9 => 67,
        C::F10 => 68,
        C::NumLock => 69,
        C::ScrollLock => 70,
        C::Numpad7 => 71,
        C::Numpad8 => 72,
        C::Numpad9 => 73,
        C::NumpadSubtract => 74,
        C::Numpad4 => 75,
        C::Numpad5 => 76,
        C::Numpad6 => 77,
        C::NumpadAdd => 78,
        C::Numpad1 => 79,
        C::Numpad2 => 80,
        C::Numpad3 => 81,
        C::Numpad0 => 82,
        C::NumpadDecimal => 83,
        C::Lang5 => 85,
        C::IntlBackslash => 86,
        C::F11 => 87,
        C::F12 => 88,
        C::IntlRo => 89,
        C::Katakana => 90,
        C::Hiragana => 91,
        C::Convert => 92,
        C::KanaMode => 93,
        C::NonConvert => 94,
        C::NumpadEnter => 96,
        C::ControlRight => 97,
        C::NumpadDivide => 98,
        C::PrintScreen => 99,
        C::AltRight => 100,
        C::Home => 102,
        C::ArrowUp => 103,
        C::PageUp => 104,
        C::ArrowLeft => 105,
        C::ArrowRight => 106,
        C::End => 107,
        C::ArrowDown => 108,
        C::PageDown => 109,
        C::Insert => 110,
        C::Delete => 111,
        C::AudioVolumeMute => 113,
        C::AudioVolumeDown => 114,
        C::AudioVolumeUp => 115,
        C::Power => 116,
        C::NumpadEqual => 117,
        C::Pause => 119,
        C::NumpadComma => 121,
        C::Lang1 => 122,
        C::Lang2 => 123,
        C::IntlYen => 124,
        C::SuperLeft => 125,
        C::SuperRight => 126,
        C::ContextMenu => 127,
        C::BrowserStop => 128,
        C::Again => 129,
        C::Props => 130,
        C::Undo => 131,
        C::Copy => 133,
        C::Open => 134,
        C::Paste => 135,
        C::Find => 136,
        C::Cut => 137,
        C::Help => 138,
        C::Sleep => 142,
        C::WakeUp => 143,
        C::BrowserBack => 158,
        C::BrowserForward => 159,
        C::MediaTrackNext => 163,
        C::MediaPlayPause => 164,
        C::MediaTrackPrevious => 165,
        C::MediaStop => 166,
        C::BrowserRefresh => 173,
        C::F13 => 183,
        C::F14 => 184,
        C::F15 => 185,
        C::F16 => 186,
        C::F17 => 187,
        C::F18 => 188,
        C::F19 => 189,
        C::F20 => 190,
        C::F21 => 191,
        C::F22 => 192,
        C::F23 => 193,
        C::F24 => 194,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::empty();
    fn sent(inputs: &[(u16, bool)]) -> KeyAction {
        KeyAction::Send(
            inputs
                .iter()
                .map(|&(code, down)| Input::Key {
                    code,
                    keysym: 0,
                    down,
                })
                .collect(),
        )
    }

    #[test]
    fn everything_is_let_go_when_focus_leaves() {
        let mut held = Held::default();
        assert_eq!(
            held.key((30, 0), true, false, NONE, true, true),
            sent(&[(30, true)])
        );
        assert_eq!(held.key((30, 0), true, true, NONE, true, true), sent(&[]));
        held.button(Button::Left, true);
        assert_eq!(held.release_all(), vec![Input::ReleaseAll]);
        assert_eq!(held.key((30, 0), false, false, NONE, true, true), sent(&[]));
        assert_eq!(held.button(Button::Left, false), None);
    }

    #[test]
    fn ctrl_alt_esc_is_never_sent() {
        let mut held = Held::default();
        let both = Modifiers::CTRL | Modifiers::ALT;
        held.key((29, 0), true, false, Modifiers::CTRL, true, true);
        held.key((56, 0), true, false, both, true, true);
        assert_eq!(
            held.key((KEY_ESC, 0), true, false, both, true, true),
            KeyAction::Release(vec![Input::ReleaseAll])
        );
        assert_eq!(
            held.key((KEY_ESC, 0), true, true, both, true, true),
            sent(&[])
        );
        assert_eq!(
            held.key((KEY_ESC, 0), false, false, both, true, true),
            sent(&[])
        );
        assert_eq!(held.key((29, 0), false, false, NONE, true, true), sent(&[]));
    }
}
