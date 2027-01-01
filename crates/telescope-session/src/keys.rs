//! Linux key codes (`input-event-codes.h`) to PC scancodes, which RDP and QEMU's VNC key event take.

/// The PC (set 1) scancode of a Linux key code, and whether it is an extended key.
pub fn xt_scancode(code: u16) -> Option<(u8, bool)> {
    let plain = |s: u8| Some((s, false));
    let extended = |s: u8| Some((s, true));
    match code {
        // The main block has the same numbers on both sides.
        1..=83 | 86..=88 => plain(u8::try_from(code).ok()?),
        89 => plain(0x73),                                         // Ro
        90 => plain(0x78),                                         // Katakana
        91 => plain(0x77),                                         // Hiragana
        92 => plain(0x79),                                         // Henkan
        93 => plain(0x70),                                         // Katakana/Hiragana
        94 => plain(0x7B),                                         // Muhenkan
        96 => extended(0x1C),                                      // keypad Enter
        97 => extended(0x1D),                                      // right Ctrl
        98 => extended(0x35),                                      // keypad slash
        99 => extended(0x37),                                      // Print Screen
        100 => extended(0x38),                                     // right Alt
        102 => extended(0x47),                                     // Home
        103 => extended(0x48),                                     // Up
        104 => extended(0x49),                                     // Page Up
        105 => extended(0x4B),                                     // Left
        106 => extended(0x4D),                                     // Right
        107 => extended(0x4F),                                     // End
        108 => extended(0x50),                                     // Down
        109 => extended(0x51),                                     // Page Down
        110 => extended(0x52),                                     // Insert
        111 => extended(0x53),                                     // Delete
        113 => extended(0x20),                                     // Mute
        114 => extended(0x2E),                                     // Volume down
        115 => extended(0x30),                                     // Volume up
        116 => extended(0x5E),                                     // Power
        117 => plain(0x59),                                        // keypad equals
        121 => plain(0x7E),                                        // keypad comma
        124 => plain(0x7D),                                        // Yen
        125 => extended(0x5B),                                     // left Super
        126 => extended(0x5C),                                     // right Super
        127 => extended(0x5D),                                     // Menu
        140 => extended(0x21),                                     // Calculator
        142 => extended(0x5F),                                     // Sleep
        155 => extended(0x6C),                                     // Mail
        158 => extended(0x6A),                                     // Back
        159 => extended(0x69),                                     // Forward
        163 => extended(0x19),                                     // Next track
        164 => extended(0x22),                                     // Play/pause
        165 => extended(0x10),                                     // Previous track
        166 => extended(0x24),                                     // Stop
        172 => extended(0x32),                                     // Home page
        183..=193 => plain(0x64 + u8::try_from(code - 183).ok()?), // F13 to F23
        194 => plain(0x76),                                        // F24
        217 => extended(0x65),                                     // Search
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::xt_scancode;

    #[test]
    fn key_codes_become_the_keyboard_s_scancodes() {
        // Linux code, set 1 scancode, extended; taken from the two published tables.
        let known = [
            (1, 0x01, false),   // Esc
            (30, 0x1E, false),  // A
            (29, 0x1D, false),  // left Ctrl
            (97, 0x1D, true),   // right Ctrl
            (56, 0x38, false),  // left Alt
            (100, 0x38, true),  // right Alt
            (88, 0x58, false),  // F12
            (103, 0x48, true),  // Up
            (111, 0x53, true),  // Delete
            (125, 0x5B, true),  // left Super
            (99, 0x37, true),   // Print Screen
            (115, 0x30, true),  // Volume up
            (188, 0x69, false), // F18
        ];
        for (code, scan, extended) in known {
            assert_eq!(xt_scancode(code), Some((scan, extended)), "key {code}");
        }
        assert_eq!(xt_scancode(0), None);
    }
}
