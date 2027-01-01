//! The X keysym of a key press here, for a protocol that takes symbols rather than places (VNC).
//! The values are those of X11's `keysymdef.h`.

use cosmic::iced::keyboard::Key;
use cosmic::iced::keyboard::key::Named;

/// Keys that are told apart by their place: the two sides of the modifiers, and the keypad.
fn by_place(code: u16) -> Option<u32> {
    Some(match code {
        29 => 0xFFE3,
        97 => 0xFFE4,
        42 => 0xFFE1,
        54 => 0xFFE2,
        56 => 0xFFE9,
        125 => 0xFFEB,
        126 => 0xFFEC,
        55 => 0xFFAA,
        74 => 0xFFAD,
        78 => 0xFFAB,
        96 => 0xFF8D,
        98 => 0xFFAF,
        117 => 0xFFBD,
        _ => return None,
    })
}

fn named(key: Named) -> u32 {
    use Named as N;
    match key {
        // AltGr is its own key, whatever place it has.
        N::AltGraph => 0xFE03,
        N::Alt => 0xFFEA,
        N::Backspace => 0xFF08,
        N::Tab => 0xFF09,
        N::Enter => 0xFF0D,
        N::Pause => 0xFF13,
        N::ScrollLock => 0xFF14,
        N::Escape => 0xFF1B,
        N::Compose => 0xFF20,
        N::Home => 0xFF50,
        N::ArrowLeft => 0xFF51,
        N::ArrowUp => 0xFF52,
        N::ArrowRight => 0xFF53,
        N::ArrowDown => 0xFF54,
        N::PageUp => 0xFF55,
        N::PageDown => 0xFF56,
        N::End => 0xFF57,
        N::PrintScreen => 0xFF61,
        N::Insert => 0xFF63,
        N::ContextMenu => 0xFF67,
        N::NumLock => 0xFF7F,
        N::F1 => 0xFFBE,
        N::F2 => 0xFFBF,
        N::F3 => 0xFFC0,
        N::F4 => 0xFFC1,
        N::F5 => 0xFFC2,
        N::F6 => 0xFFC3,
        N::F7 => 0xFFC4,
        N::F8 => 0xFFC5,
        N::F9 => 0xFFC6,
        N::F10 => 0xFFC7,
        N::F11 => 0xFFC8,
        N::F12 => 0xFFC9,
        N::CapsLock => 0xFFE5,
        N::Delete => 0xFFFF,
        N::AudioVolumeDown => 0x1008_FF11,
        N::AudioVolumeMute => 0x1008_FF12,
        N::AudioVolumeUp => 0x1008_FF13,
        _ => 0,
    }
}

/// The keysym of the key at `code` that gives `key` here, or 0.
pub fn of(code: u16, key: &Key) -> u32 {
    if let Some(keysym) = by_place(code) {
        return keysym;
    }
    match key {
        Key::Named(key) => named(*key),
        Key::Character(text) => {
            let Some(c) = text.chars().next() else {
                return 0;
            };
            // Digits and the separator of the keypad have symbols of their own.
            if (71..=83).contains(&code) || code == 121 {
                return match c {
                    '0'..='9' => 0xFFB0 + (u32::from(c) - u32::from('0')),
                    ',' => 0xFFAC,
                    '.' => 0xFFAE,
                    _ => u32::from(c),
                };
            }
            // Latin-1 keeps its numbers; the rest of Unicode is offset.
            match u32::from(c) {
                c @ (0x20..=0x7E | 0xA0..=0xFF) => c,
                c @ 0x100.. => 0x0100_0000 + c,
                _ => 0,
            }
        }
        Key::Unidentified => 0,
    }
}
