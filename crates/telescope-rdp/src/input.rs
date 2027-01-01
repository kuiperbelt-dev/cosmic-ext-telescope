//! Turns what the person does into input events, and remembers what is held down.

use std::collections::BTreeSet;

use ironrdp_pdu::input::fast_path::{FastPathInputEvent, SynchronizeFlags};
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::mouse_x::PointerXFlags;
use ironrdp_pdu::input::{MousePdu, MouseXPdu};
use telescope_session::{Button, Input};

use crate::keys;

/// One notch of a wheel, in RDP's units.
const NOTCH: f32 = 120.0;
/// The most one wheel event can carry.
const WHEEL_STEP: i32 = 255;

#[derive(Default)]
pub struct State {
    keys: BTreeSet<u16>,
    buttons: Vec<Button>,
    at: (u16, u16),
    /// Parts of wheel units not sent yet.
    wheel: (f32, f32),
}

impl State {
    pub fn events(&mut self, input: Input) -> Vec<FastPathInputEvent> {
        match input {
            Input::Move { x, y } => {
                let clamp = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
                self.at = (clamp(x), clamp(y));
                vec![self.mouse(PointerFlags::MOVE, 0)]
            }
            Input::Button { button, down } => {
                self.buttons.retain(|b| *b != button);
                if down {
                    self.buttons.push(button);
                }
                vec![self.button(button, down)]
            }
            Input::Wheel { x, y, .. } => {
                let mut events = Vec::new();
                let (mut rest_x, mut rest_y) = self.wheel;
                for (notches, rest, flag) in [
                    (x, &mut rest_x, PointerFlags::HORIZONTAL_WHEEL),
                    (y, &mut rest_y, PointerFlags::VERTICAL_WHEEL),
                ] {
                    if !notches.is_finite() {
                        continue;
                    }
                    *rest += notches.clamp(-100.0, 100.0) * NOTCH;
                    let mut units = rest.trunc() as i32;
                    *rest -= units as f32;
                    while units != 0 {
                        let step = units.clamp(-WHEEL_STEP, WHEEL_STEP);
                        events.push(self.mouse(flag, step as i16));
                        units -= step;
                    }
                }
                self.wheel = (rest_x, rest_y);
                events
            }
            Input::Key { code, down, .. } => {
                if down {
                    self.keys.insert(code);
                } else {
                    self.keys.remove(&code);
                }
                keys::events(code, down)
            }
            Input::Locks { caps, num, scroll } => {
                let mut on = SynchronizeFlags::empty();
                on.set(SynchronizeFlags::CAPS_LOCK, caps);
                on.set(SynchronizeFlags::NUM_LOCK, num);
                on.set(SynchronizeFlags::SCROLL_LOCK, scroll);
                vec![FastPathInputEvent::SyncEvent(on)]
            }
            Input::ReleaseAll => {
                let mut events: Vec<_> = std::mem::take(&mut self.keys)
                    .into_iter()
                    .flat_map(|code| keys::events(code, false))
                    .collect();
                for button in std::mem::take(&mut self.buttons) {
                    events.push(self.button(button, false));
                }
                events
            }
        }
    }

    fn mouse(&self, flags: PointerFlags, wheel: i16) -> FastPathInputEvent {
        FastPathInputEvent::MouseEvent(MousePdu {
            flags,
            number_of_wheel_rotation_units: wheel,
            x_position: self.at.0,
            y_position: self.at.1,
        })
    }

    fn button(&self, button: Button, down: bool) -> FastPathInputEvent {
        let mut flags = match button {
            Button::Left => PointerFlags::LEFT_BUTTON,
            Button::Right => PointerFlags::RIGHT_BUTTON,
            Button::Middle => PointerFlags::MIDDLE_BUTTON_OR_WHEEL,
            Button::Back | Button::Forward => {
                let mut flags = if button == Button::Back {
                    PointerXFlags::BUTTON1
                } else {
                    PointerXFlags::BUTTON2
                };
                flags.set(PointerXFlags::DOWN, down);
                return FastPathInputEvent::MouseEventEx(MouseXPdu {
                    flags,
                    x_position: self.at.0,
                    y_position: self.at.1,
                });
            }
        };
        flags.set(PointerFlags::DOWN, down);
        self.mouse(flags, 0)
    }
}
