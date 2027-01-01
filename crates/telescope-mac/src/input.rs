//! Turns what the person does into the Mac's key and pointer messages, and remembers what is held
//! down.

use telescope_session::{Button, Input};

use crate::proto::messages::{
    self, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SCROLL_DOWN, BTN_SCROLL_UP,
};

/// Sideways notches, the next bits after up and down. No Mac has been seen to take them.
const SCROLL_LEFT: u8 = 1 << 5;
const SCROLL_RIGHT: u8 = 1 << 6;
/// The Mac scrolls by one point for each press of a wheel button. A notch of a mouse's wheel is this
/// many, and one of a touchpad as many as the fingers moved.
const POINTS_WHEEL: f32 = 32.0;
const POINTS_TOUCHPAD: f32 = 15.0;
/// Most points sent for one event; the rest goes with the next.
const MOST_POINTS: f32 = 200.0;

/// In this mode Super is Command and Meta is Option, as the Mac reads keysyms. The number pad is
/// sent as the keys a Mac keyboard has.
fn for_mac(keysym: u32) -> u32 {
    match keysym {
        // Alt, and the key that types third-level letters.
        0xffe9 => 0xffe7,
        0xffea | 0xfe03 => 0xffe8,
        // Keypad Enter.
        0xff8d => 0xff0d,
        // Keypad digits and signs with the number lock on.
        0xffb0..=0xffb9 => u32::from(b'0') + (keysym - 0xffb0),
        0xffaa => u32::from(b'*'),
        0xffab => u32::from(b'+'),
        0xffad => u32::from(b'-'),
        0xffae => u32::from(b'.'),
        0xffaf => u32::from(b'/'),
        0xffbd => u32::from(b'='),
        // And off: Home, the arrows, the page keys, End, Insert, Delete.
        0xff95..=0xff9c => keysym - 0x45,
        0xff9e => 0xff63,
        0xff9f => 0xffff,
        other => other,
    }
}

#[derive(Default)]
pub struct State {
    /// The keys down in the order pressed, each with the symbol it was pressed with, which its
    /// release repeats.
    keys: Vec<(u16, u32)>,
    buttons: u8,
    at: (u16, u16),
    /// Points not sent yet.
    wheel: (f32, f32),
}

impl State {
    pub fn holds_any(&self) -> bool {
        !self.keys.is_empty() || self.buttons != 0
    }

    /// The messages that tell the Mac about `input`. Pointer events are encrypted with
    /// `record_key`; `size` is the picture's.
    pub fn messages(
        &mut self,
        input: Input,
        record_key: &[u8; 16],
        size: (u32, u32),
    ) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let pointer = |at: (u16, u16), buttons: u8| {
            messages::encrypted_pointer_event(record_key, buttons, at.0, at.1)
        };
        match input {
            Input::Move { x, y } => {
                let clamp = |v: u32, most: u32| {
                    u16::try_from(v.min(most.saturating_sub(1))).unwrap_or(u16::MAX)
                };
                self.at = (clamp(x, size.0), clamp(y, size.1));
                out.push(pointer(self.at, self.buttons));
            }
            Input::Button { button, down } => {
                let bit = match button {
                    Button::Left => BTN_LEFT,
                    Button::Middle => BTN_MIDDLE,
                    Button::Right => BTN_RIGHT,
                    // The message has no place for them.
                    Button::Back | Button::Forward => return out,
                };
                if down {
                    self.buttons |= bit;
                } else {
                    self.buttons &= !bit;
                }
                out.push(pointer(self.at, self.buttons));
            }
            Input::Wheel { x, y, smooth } => {
                let points = if smooth {
                    POINTS_TOUCHPAD
                } else {
                    POINTS_WHEEL
                };
                // A point is a press and release of a button.
                let (mut rest_x, mut rest_y) = self.wheel;
                for (notches, rest, up, down) in [
                    (y, &mut rest_y, BTN_SCROLL_UP, BTN_SCROLL_DOWN),
                    (x, &mut rest_x, SCROLL_RIGHT, SCROLL_LEFT),
                ] {
                    if !notches.is_finite() {
                        continue;
                    }
                    // A turn the other way counts at once.
                    if *rest * notches < 0.0 {
                        *rest = 0.0;
                    }
                    *rest = (*rest + notches * points).clamp(-5.0 * MOST_POINTS, 5.0 * MOST_POINTS);
                    let whole = rest.trunc().clamp(-MOST_POINTS, MOST_POINTS);
                    *rest -= whole;
                    let bit = if whole > 0.0 { up } else { down };
                    for _ in 0..whole.abs() as u32 {
                        out.push(pointer(self.at, self.buttons | bit));
                        out.push(pointer(self.at, self.buttons));
                    }
                }
                self.wheel = (rest_x, rest_y);
            }
            Input::Key { code, keysym, down } => {
                let held = self.keys.iter().position(|k| k.0 == code);
                let was = held.map(|at| self.keys.remove(at).1);
                let keysym = if down {
                    let keysym = for_mac(keysym);
                    self.keys.push((code, keysym));
                    keysym
                } else {
                    was.unwrap_or_else(|| for_mac(keysym))
                };
                if keysym != 0 {
                    out.push(messages::key_event(down, keysym));
                }
            }
            Input::ReleaseAll => {
                for (_, keysym) in std::mem::take(&mut self.keys).into_iter().rev() {
                    if keysym != 0 {
                        out.push(messages::key_event(false, keysym));
                    }
                }
                if self.buttons != 0 {
                    self.buttons = 0;
                    out.push(pointer(self.at, 0));
                }
            }
            // The Mac does not tell its locks, and pressing blind could turn them the wrong way.
            Input::Locks { .. } => {}
        }
        out
    }
}
