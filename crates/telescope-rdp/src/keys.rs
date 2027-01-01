//! Linux key codes to RDP keyboard events.

use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};
use telescope_session::keys::xt_scancode;

const PAUSE: u16 = 119;

/// Ctrl, Shift, Alt and Super, both sides, let go.
pub fn modifiers_up() -> Vec<FastPathInputEvent> {
    [29, 97, 42, 54, 56, 100, 125, 126]
        .into_iter()
        .flat_map(|code| events(code, false))
        .collect()
}

/// The events for one key going down or up. Empty for a key RDP does not have.
pub fn events(code: u16, down: bool) -> Vec<FastPathInputEvent> {
    let event = |flags, code| FastPathInputEvent::KeyboardEvent(flags, code);
    if code == PAUSE {
        // Pause has no release of its own: the whole sequence goes out when it is pressed.
        let (none, release) = (KeyboardFlags::empty(), KeyboardFlags::RELEASE);
        let ctrl = KeyboardFlags::EXTENDED1;
        return if down {
            vec![
                event(ctrl, 0x1D),
                event(none, 0x45),
                event(ctrl | release, 0x1D),
                event(release, 0x45),
            ]
        } else {
            Vec::new()
        };
    }
    let Some((scancode, extended)) = xt_scancode(code) else {
        return Vec::new();
    };
    let mut flags = KeyboardFlags::empty();
    flags.set(KeyboardFlags::EXTENDED, extended);
    flags.set(KeyboardFlags::RELEASE, !down);
    vec![event(flags, scancode)]
}
