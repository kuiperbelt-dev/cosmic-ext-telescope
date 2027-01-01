//! The keyboard layout told to Windows when signing in. Keys go as places on the keyboard, and Windows reads them with
//! the layout named here.

const US: u32 = 0x409;

/// The Windows keyboard identifier for an xkb layout and variant (`""` for the plain one). A variant Windows has no
/// counterpart for counts as the plain layout, a layout without one as US.
pub fn windows_layout(layout: &str, variant: &str) -> u32 {
    let find = |variant: &str| {
        LAYOUTS
            .iter()
            .find(|(l, v, _)| *l == layout && *v == variant)
            .map(|(_, _, id)| *id)
    };
    find(variant).or_else(|| find("")).unwrap_or(US)
}

/// xkb layout, variant, and the identifier in Microsoft's list of keyboard identifiers.
#[rustfmt::skip]
const LAYOUTS: &[(&str, &str, u32)] = &[
    ("al", "", 0x41C),
    ("am", "", 0x42B), ("am", "phonetic", 0x2042B), ("am", "western", 0x1042B),
    ("ara", "", 0x401), ("ara", "azerty", 0x20401), ("ara", "azerty_digits", 0x20401),
    ("at", "", 0x407),
    ("az", "", 0x42C), ("az", "cyrillic", 0x82C),
    ("ba", "", 0x41A),
    ("bd", "", 0x445),
    ("be", "", 0x80C),
    ("bg", "", 0x30402), ("bg", "phonetic", 0x40402), ("bg", "bas_phonetic", 0x20402),
    ("br", "", 0x416),
    ("bt", "", 0xC51),
    ("by", "", 0x423),
    ("ca", "", 0x1009), ("ca", "fr-legacy", 0xC0C), ("ca", "multix", 0x11009), ("ca", "eng", US),
    ("ca", "ike", 0x1045D),
    ("ch", "", 0x807), ("ch", "fr", 0x100C), ("ch", "fr_nodeadkeys", 0x100C), ("ch", "fr_mac", 0x100C),
    ("cn", "", 0x804), ("cn", "tib", 0x451), ("cn", "ug", 0x10480),
    ("cz", "", 0x405), ("cz", "qwerty", 0x10405), ("cz", "qwerty_bksl", 0x10405), ("cz", "winkeys-qwerty", 0x10405),
    ("cz", "ucw", 0x20405),
    ("de", "", 0x407),
    ("dk", "", 0x406),
    ("ee", "", 0x425),
    ("eg", "", 0x401),
    ("es", "", 0x40A),
    ("fi", "", 0x40B),
    ("fo", "", 0x438),
    ("fr", "", 0x40C),
    ("gb", "", 0x809), ("gb", "extd", 0x452), ("gb", "dvorak", 0x10409), ("gb", "gla", 0x11809),
    ("ge", "", 0x10437), ("ge", "ergonomic", 0x20437), ("ge", "mess", 0x30437),
    ("gr", "", 0x408), ("gr", "polytonic", 0x60408),
    ("hr", "", 0x41A),
    ("hu", "", 0x40E),
    ("ie", "", 0x1809), ("ie", "ogam", 0x40C00),
    ("il", "", 0x40D), ("il", "si2", 0x2040D),
    ("in", "", 0x439), ("in", "ben", 0x20445), ("in", "eng", 0x4009), ("in", "guj", 0x447), ("in", "guru", 0x446),
    ("in", "kan", 0x44B), ("in", "mal", 0x44C), ("in", "marathi", 0x44E), ("in", "ori", 0x448), ("in", "tel", 0x44A),
    ("in", "urd-winkeys", 0x420),
    ("iq", "", 0x401),
    ("ir", "", 0x50429),
    ("is", "", 0x40F),
    ("it", "", 0x410),
    ("jp", "", 0x411),
    ("kg", "", 0x440),
    ("kh", "", 0x10453),
    ("kr", "", 0x412),
    ("kz", "", 0x43F),
    ("la", "", 0x454),
    ("latam", "", 0x80A),
    ("lk", "", 0x45B),
    ("lt", "", 0x10427), ("lt", "std", 0x20427), ("lt", "ibm", 0x427), ("lt", "us", US),
    ("lv", "", 0x10426), ("lv", "ergonomic", 0x426),
    ("ma", "", 0x401),
    ("md", "", 0x20418),
    ("me", "", 0x81A), ("me", "cyrillic", 0xC1A), ("me", "cyrillicyz", 0xC1A),
    ("me", "cyrillicalternatequotes", 0xC1A),
    ("mk", "", 0x1042F),
    ("mn", "", 0x450),
    ("mt", "", 0x43A),
    ("nl", "", 0x413), ("nl", "us", 0x20409),
    ("no", "", 0x414),
    ("np", "", 0x461),
    ("pk", "", 0x420),
    ("pl", "", 0x415), ("pl", "qwertz", 0x10415),
    ("pt", "", 0x816),
    ("ro", "", 0x20418), ("ro", "std", 0x10418), ("ro", "winkeys", 0x418),
    ("rs", "", 0xC1A), ("rs", "latin", 0x81A), ("rs", "latinalternatequotes", 0x81A), ("rs", "latinunicode", 0x81A),
    ("rs", "latinyz", 0x81A), ("rs", "latinunicodeyz", 0x81A),
    ("ru", "", 0x419), ("ru", "typewriter", 0x10419), ("ru", "bak", 0x46D), ("ru", "sah", 0x485), ("ru", "tt", 0x10444),
    ("se", "", 0x41D),
    ("si", "", 0x424),
    ("sk", "", 0x41B), ("sk", "qwerty", 0x1041B), ("sk", "qwerty_bksl", 0x1041B),
    ("sn", "", 0x488),
    ("sy", "", 0x401),
    ("th", "", 0x41E), ("th", "pat", 0x1041E),
    ("tj", "", 0x428),
    ("tm", "", 0x442),
    ("tr", "", 0x41F), ("tr", "f", 0x1041F),
    ("tw", "", 0x404),
    ("ua", "", 0x20422),
    ("us", "intl", 0x20409), ("us", "alt-intl", 0x20409), ("us", "dvorak", 0x10409), ("us", "dvorak-intl", 0x10409),
    ("us", "dvorak-alt-intl", 0x10409), ("us", "dvorak-l", 0x30409), ("us", "dvorak-r", 0x40409),
    ("us", "chr", 0x1045C), ("us", "haw", 0x475),
    ("vn", "", 0x42A),
];

#[cfg(test)]
mod tests {
    use super::windows_layout;

    #[test]
    fn a_layout_windows_lacks_falls_back_to_the_plain_one_or_us() {
        assert_eq!(windows_layout("ch", "fr"), 0x100C);
        assert_eq!(windows_layout("de", "nodeadkeys"), 0x407);
        assert_eq!(windows_layout("epo", ""), 0x409);
    }
}
