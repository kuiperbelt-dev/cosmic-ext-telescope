//! Turns what the person does into key and pointer messages (RFC 6143 7.5.4 and 7.5.5, QEMU's key
//! event and the extended mouse buttons), and remembers what is held down.

use telescope_session::keys::xt_scancode;
use telescope_session::{Button, Input};

use crate::Offered;

const CAPS_LOCK: u32 = 0xFFE5;
const NUM_LOCK: u32 = 0xFF7F;
const SCROLL_LOCK: u32 = 0xFF14;
/// Most notches taken from one event.
const MOST_NOTCHES: f32 = 50.0;

/// Apple's server takes Alt for Command and Meta for Option, so Super and Alt are sent as those.
fn for_apple(keysym: u32) -> u32 {
    match keysym {
        // Super
        0xFFEB => 0xFFE9,
        0xFFEC => 0xFFEA,
        // Alt
        0xFFE9 => 0xFFE7,
        0xFFEA => 0xFFE8,
        other => other,
    }
}

#[derive(Default)]
pub struct State {
    pub apple: bool,
    /// The keys down in the order pressed, each with the symbol it was pressed with, which its
    /// release repeats.
    keys: Vec<(u16, u32)>,
    buttons: u16,
    at: (u16, u16),
    /// Parts of notches not sent yet.
    wheel: (f32, f32),
}

fn button(button: Button) -> u16 {
    match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 4,
        // Bits 7 and 8, which X calls buttons 8 and 9.
        Button::Back => 1 << 7,
        Button::Forward => 1 << 8,
    }
}

impl State {
    fn pointer(&self, buttons: u16, offered: &Offered, out: &mut Vec<u8>) {
        let low = (buttons & 0x7F) as u8;
        let high = (buttons >> 7) as u8;
        // Without the extension bit 7 is the back button and there is no forward.
        let (mask, extra) = match (offered.extended_mouse, high) {
            (true, 1..) => (low | 0x80, Some(high)),
            (true, 0) => (low, None),
            (false, _) => (low | (high & 1) << 7, None),
        };
        out.extend([5, mask]);
        out.extend(self.at.0.to_be_bytes());
        out.extend(self.at.1.to_be_bytes());
        out.extend(extra);
    }

    fn key(&self, code: u16, keysym: u32, down: bool, offered: &Offered, out: &mut Vec<u8>) {
        let scancode = xt_scancode(code).filter(|_| offered.qemu_keys);
        if let Some((scancode, extended)) = scancode {
            // QEMU's event carries the place of the key; an extended key has the high bit.
            let place = u32::from(scancode) | if extended { 0x80 } else { 0 };
            out.extend([255, 0, 0, u8::from(down)]);
            out.extend(keysym.to_be_bytes());
            out.extend(place.to_be_bytes());
        } else if keysym != 0 {
            out.extend([4, u8::from(down), 0, 0]);
            out.extend(keysym.to_be_bytes());
        }
    }

    pub fn messages(&mut self, input: Input, offered: &mut Offered) -> Vec<u8> {
        let mut out = Vec::new();
        match input {
            Input::Move { x, y } => {
                let clamp = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
                self.at = (clamp(x), clamp(y));
                self.pointer(self.buttons, offered, &mut out);
            }
            Input::Button {
                button: which,
                down,
            } => {
                if down {
                    self.buttons |= button(which);
                } else {
                    self.buttons &= !button(which);
                }
                self.pointer(self.buttons, offered, &mut out);
            }
            Input::Wheel { x, y, .. } => {
                // A notch is a press and release of one of the buttons 4 to 7: up, down, left,
                // right.
                let (mut rest_x, mut rest_y) = self.wheel;
                for (notches, rest, up, down) in
                    [(y, &mut rest_y, 8u16, 16u16), (x, &mut rest_x, 64, 32)]
                {
                    if !notches.is_finite() {
                        continue;
                    }
                    *rest += notches.clamp(-MOST_NOTCHES, MOST_NOTCHES);
                    let whole = rest.trunc();
                    *rest -= whole;
                    let bit = if whole > 0.0 { up } else { down };
                    for _ in 0..whole.abs() as u32 {
                        self.pointer(self.buttons | bit, offered, &mut out);
                        self.pointer(self.buttons, offered, &mut out);
                    }
                }
                self.wheel = (rest_x, rest_y);
            }
            Input::Key { code, keysym, down } => {
                let keysym = if self.apple {
                    for_apple(keysym)
                } else {
                    keysym
                };
                let held = self.keys.iter().position(|k| k.0 == code);
                let was = held.map(|at| self.keys.remove(at).1);
                let keysym = if down {
                    self.keys.push((code, keysym));
                    keysym
                } else {
                    was.unwrap_or(keysym)
                };
                self.key(code, keysym, down, offered, &mut out);
            }
            Input::ReleaseAll => {
                for (code, keysym) in std::mem::take(&mut self.keys).into_iter().rev() {
                    self.key(code, keysym, false, offered, &mut out);
                }
                if self.buttons != 0 {
                    self.buttons = 0;
                    self.pointer(0, offered, &mut out);
                }
            }
            Input::Locks { caps, num, scroll } => {
                // Only a server that tells its locks can be brought to ours: pressing blind
                // could turn them the wrong way.
                let Some(there) = offered.leds else {
                    return out;
                };
                let locks = [
                    (scroll, 1, 70, SCROLL_LOCK),
                    (num, 2, 69, NUM_LOCK),
                    (caps, 4, 58, CAPS_LOCK),
                ];
                for (here, bit, code, keysym) in locks {
                    if here != (there & bit != 0) {
                        self.key(code, keysym, true, offered, &mut out);
                        self.key(code, keysym, false, offered, &mut out);
                    }
                }
                // Asked again before the server tells the change, nothing is pressed twice.
                let here = u8::from(scroll) | u8::from(num) << 1 | u8::from(caps) << 2;
                offered.leds = Some(here);
            }
        }
        out
    }
}
