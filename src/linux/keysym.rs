//! X keycodes on Linux are evdev codes plus 8; evdev codes 1-83 equal the
//! set-1 scan codes, the rest come from a table.
//!
//! The keysym follows the core protocol rules (X11 protocol, "Keyboards"):
//! two keysyms per group, Shift and Caps Lock pick the level, Num Lock flips
//! keypad keys; AltGr (level 3 and 4) is read for the first group only, from
//! the third and fourth keysym after both groups' first two levels, as the
//! server's XKB-to-core mapping lays them out.
//!
//! Text covers Latin-1, Latin-2, Cyrillic, Greek, Hebrew, Arabic, the keypad
//! and Unicode keysyms (`0x01000000 + code point`). No compose and no dead
//! keys.

use crate::input::ModifierKey;

const NO_SYMBOL: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Level {
    pub group: u8,
    pub shift: bool,
    pub caps: bool,
    pub num_lock: bool,
    pub level3: bool,
}

fn group_syms(syms: &[u32], group: usize) -> (u32, u32) {
    let at = |i: usize| syms.get(i).copied().unwrap_or(NO_SYMBOL);
    let (mut k1, mut k2) = (at(2 * group), at(2 * group + 1));
    if group > 0 && k1 == NO_SYMBOL && k2 == NO_SYMBOL {
        (k1, k2) = (at(0), at(1));
    }
    if k2 == NO_SYMBOL {
        if is_lower(k1) {
            k2 = to_upper(k1);
        } else {
            k2 = k1;
        }
    }
    (k1, k2)
}

pub(crate) fn base(syms: &[u32], group: u8) -> u32 {
    group_syms(syms, usize::from(group.min(1))).0
}

pub(crate) fn pick(syms: &[u32], level: Level) -> u32 {
    let group = usize::from(level.group.min(1));
    if level.level3 && group == 0 {
        let at = |i: usize| syms.get(i).copied().unwrap_or(NO_SYMBOL);
        let (k3, k4) = (at(4), at(5));
        if k3 != NO_SYMBOL {
            let k4 = if k4 == NO_SYMBOL { k3 } else { k4 };
            return if level.shift { k4 } else { k3 };
        }
    }
    let (k1, k2) = group_syms(syms, group);
    if level.num_lock && is_keypad(k2) {
        return if level.shift { k1 } else { k2 };
    }
    let alphabetic = is_lower(k1) && to_upper(k1) == k2;
    if alphabetic {
        return if level.shift != level.caps { k2 } else { k1 };
    }
    if level.shift {
        k2
    } else {
        k1
    }
}

fn is_keypad(keysym: u32) -> bool {
    (0xFF80..=0xFFBD).contains(&keysym) || (0x1100_0000..=0x1100_FFFF).contains(&keysym)
}

fn is_lower(keysym: u32) -> bool {
    to_upper(keysym) != keysym
}

fn to_upper(keysym: u32) -> u32 {
    match keysym {
        0x61..=0x7A => keysym - 0x20,
        0xE0..=0xFE if keysym != 0xF7 => keysym - 0x20,
        // Latin-2: ą..ż (0x1b1..0x1bf) and ŕ..ţ (0x1e0..0x1fe).
        0x1B1 | 0x1B3 | 0x1B5 | 0x1B6 | 0x1B9..=0x1BC | 0x1BE | 0x1BF => keysym - 0x10,
        0x1E0..=0x1FE if keysym != 0x1F7 => keysym - 0x20,
        0x6C0..=0x6DF => keysym + 0x20,
        0x6A1..=0x6AF => keysym + 0x10,
        0x7E1..=0x7F1 | 0x7F4..=0x7F9 => keysym - 0x20,
        0x7F2 => 0x7D2,
        0x0100_0000..=0x0110_FFFF => {
            let Some(c) = char::from_u32(keysym - 0x0100_0000) else {
                return keysym;
            };
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(u), None) if u != c => 0x0100_0000 + u as u32,
                _ => keysym,
            }
        }
        _ => keysym,
    }
}

/// ISO 8859-2 bytes 0xA1–0xFF that differ from Latin-1, as keysym
/// `0x100 | byte` → code point.
const LATIN2: &[(u16, u16)] = &[
    (0x1A1, 0x0104),
    (0x1A2, 0x02D8),
    (0x1A3, 0x0141),
    (0x1A5, 0x013D),
    (0x1A6, 0x015A),
    (0x1A9, 0x0160),
    (0x1AA, 0x015E),
    (0x1AB, 0x0164),
    (0x1AC, 0x0179),
    (0x1AE, 0x017D),
    (0x1AF, 0x017B),
    (0x1B1, 0x0105),
    (0x1B2, 0x02DB),
    (0x1B3, 0x0142),
    (0x1B5, 0x013E),
    (0x1B6, 0x015B),
    (0x1B7, 0x02C7),
    (0x1B9, 0x0161),
    (0x1BA, 0x015F),
    (0x1BB, 0x0165),
    (0x1BC, 0x017A),
    (0x1BD, 0x02DD),
    (0x1BE, 0x017E),
    (0x1BF, 0x017C),
    (0x1C0, 0x0154),
    (0x1C3, 0x0102),
    (0x1C5, 0x0139),
    (0x1C6, 0x0106),
    (0x1C8, 0x010C),
    (0x1CA, 0x0118),
    (0x1CC, 0x011A),
    (0x1CF, 0x010E),
    (0x1D0, 0x0110),
    (0x1D1, 0x0143),
    (0x1D2, 0x0147),
    (0x1D5, 0x0150),
    (0x1D8, 0x0158),
    (0x1D9, 0x016E),
    (0x1DB, 0x0170),
    (0x1DE, 0x0162),
    (0x1E0, 0x0155),
    (0x1E3, 0x0103),
    (0x1E5, 0x013A),
    (0x1E6, 0x0107),
    (0x1E8, 0x010D),
    (0x1EA, 0x0119),
    (0x1EC, 0x011B),
    (0x1EF, 0x010F),
    (0x1F0, 0x0111),
    (0x1F1, 0x0144),
    (0x1F2, 0x0148),
    (0x1F5, 0x0151),
    (0x1F8, 0x0159),
    (0x1F9, 0x016F),
    (0x1FB, 0x0171),
    (0x1FE, 0x0163),
    (0x1FF, 0x02D9),
];

/// Cyrillic keysyms 0x6c0–0x6df (lowercase, KOI8 order) → code points;
/// 0x6e0–0x6ff are the same letters uppercase (code point − 0x20).
const CYRILLIC: [u16; 32] = [
    0x044E, 0x0430, 0x0431, 0x0446, 0x0434, 0x0435, 0x0444, 0x0433, 0x0445, 0x0438, 0x0439, 0x043A,
    0x043B, 0x043C, 0x043D, 0x043E, 0x043F, 0x044F, 0x0440, 0x0441, 0x0442, 0x0443, 0x0436, 0x0432,
    0x044C, 0x044B, 0x0437, 0x0448, 0x044D, 0x0449, 0x0447, 0x044A,
];

/// Cyrillic keysyms 0x6a1–0x6bf (Serbian, Macedonian, Ukrainian,
/// Belarusian letters and №); 0 where no keysym is defined.
const CYRILLIC_EXTRA: [u16; 31] = [
    0x0452, 0x0453, 0x0451, 0x0454, 0x0455, 0x0456, 0x0457, 0x0458, 0x0459, 0x045A, 0x045B, 0x045C,
    0x0491, 0x045E, 0x045F, 0x2116, 0x0402, 0x0403, 0x0401, 0x0404, 0x0405, 0x0406, 0x0407, 0x0408,
    0x0409, 0x040A, 0x040B, 0x040C, 0x0490, 0x040E, 0x040F,
];

/// The character a keysym types, if any. Control keys (Return, Tab,
/// BackSpace, Escape, Delete) map to their control characters, which the
/// router drops.
pub(crate) fn char_of(keysym: u32) -> Option<char> {
    let code = match keysym {
        0x20..=0x7E | 0xA0..=0xFF => keysym,
        0x1A1..=0x1FF => {
            let entry = LATIN2.iter().find(|(k, _)| u32::from(*k) == keysym)?;
            u32::from(entry.1)
        }
        0x6A1..=0x6BF => {
            let code = CYRILLIC_EXTRA[(keysym - 0x6A1) as usize];
            u32::from(code)
        }
        0x6C0..=0x6DF => u32::from(CYRILLIC[(keysym - 0x6C0) as usize]),
        0x6E0..=0x6FF => u32::from(CYRILLIC[(keysym - 0x6E0) as usize]) - 0x20,
        0x7C1..=0x7D1 => 0x0391 + (keysym - 0x7C1),
        0x7D2 => 0x03A3,
        0x7D4..=0x7D9 => 0x03A4 + (keysym - 0x7D4),
        0x7E1..=0x7F1 => 0x03B1 + (keysym - 0x7E1),
        0x7F2 => 0x03C3,
        0x7F3 => 0x03C2,
        0x7F4..=0x7F9 => 0x03C4 + (keysym - 0x7F4),
        0x5AC => 0x060C,
        0x5BB => 0x061B,
        0x5BF => 0x061F,
        0x5C1..=0x5DA => 0x0621 + (keysym - 0x5C1),
        0x5E0..=0x5F2 => 0x0640 + (keysym - 0x5E0),
        0xCDF => 0x2017,
        0xCE0..=0xCFA => 0x05D0 + (keysym - 0xCE0),
        0x20AC => 0x20AC,
        0xFF08 => 0x08,
        0xFF09 => 0x09,
        0xFF0D | 0xFF8D => 0x0D,
        0xFF1B => 0x1B,
        0xFFFF => 0x7F,
        0xFF80 => 0x20,
        0xFFAA => 0x2A,
        0xFFAB => 0x2B,
        0xFFAC => 0x2C,
        0xFFAD => 0x2D,
        0xFFAE => 0x2E,
        0xFFAF => 0x2F,
        0xFFB0..=0xFFB9 => 0x30 + (keysym - 0xFFB0),
        0xFFBD => 0x3D,
        0x0100_0000..=0x0110_FFFF => keysym - 0x0100_0000,
        _ => return None,
    };
    if code == 0 {
        return None;
    }
    char::from_u32(code)
}

pub(crate) fn modifier_of(keysym: u32) -> Option<ModifierKey> {
    match keysym {
        0xFFE1 | 0xFFE2 => Some(ModifierKey::Shift),
        0xFFE3 | 0xFFE4 => Some(ModifierKey::Control),
        // Alt and Meta, and AltGr (ISO_Level3_Shift), which Windows reports
        // as the right Alt key.
        0xFFE7..=0xFFEA | 0xFE03 => Some(ModifierKey::Alt),
        0xFFEB | 0xFFEC => Some(ModifierKey::Meta),
        _ => None,
    }
}

fn vk_of_keysym(keysym: u32) -> Option<u32> {
    let vk = match keysym {
        0x20 => 0x20,
        0xFF08 => 0x08,
        0xFF09 | 0xFE20 => 0x09,
        0xFF0D => 0x0D,
        0xFF13 => 0x13,
        0xFF14 => 0x91,
        0xFF1B => 0x1B,
        0xFF50 => 0x24,
        0xFF51 => 0x25,
        0xFF52 => 0x26,
        0xFF53 => 0x27,
        0xFF54 => 0x28,
        0xFF55 => 0x21,
        0xFF56 => 0x22,
        0xFF57 => 0x23,
        0xFF61 => 0x2C,
        0xFF63 => 0x2D,
        0xFF67 => 0x5D,
        0xFF7F => 0x90,
        0xFF8D => 0x0D,
        0xFF95 => 0x24,
        0xFF96 => 0x25,
        0xFF97 => 0x26,
        0xFF98 => 0x27,
        0xFF99 => 0x28,
        0xFF9A => 0x21,
        0xFF9B => 0x22,
        0xFF9C => 0x23,
        0xFF9D => 0x0C,
        0xFF9E => 0x2D,
        0xFF9F => 0x2E,
        0xFFAA => 0x6A,
        0xFFAB => 0x6B,
        0xFFAC => 0x6C,
        0xFFAD => 0x6D,
        0xFFAE => 0x6E,
        0xFFAF => 0x6F,
        0xFFB0..=0xFFB9 => 0x60 + (keysym - 0xFFB0),
        0xFFBE..=0xFFD5 => 0x70 + (keysym - 0xFFBE),
        0xFFE1 => 0xA0,
        0xFFE2 => 0xA1,
        0xFFE3 => 0xA2,
        0xFFE4 => 0xA3,
        0xFFE5 => 0x14,
        0xFFE7 | 0xFFE9 => 0xA4,
        0xFFE8 | 0xFFEA | 0xFE03 => 0xA5,
        0xFFEB => 0x5B,
        0xFFEC => 0x5C,
        0xFFFF => 0x2E,
        0x1008_FF11 => 0xAE,
        0x1008_FF12 => 0xAD,
        0x1008_FF13 => 0xAF,
        0x1008_FF14 => 0xB3,
        0x1008_FF15 => 0xB2,
        0x1008_FF16 => 0xB1,
        0x1008_FF17 => 0xB0,
        _ => return None,
    };
    Some(vk)
}

/// Letter keys by position (US layout), by evdev code.
const LETTERS: &[(u8, u8)] = &[
    (16, b'Q'),
    (17, b'W'),
    (18, b'E'),
    (19, b'R'),
    (20, b'T'),
    (21, b'Y'),
    (22, b'U'),
    (23, b'I'),
    (24, b'O'),
    (25, b'P'),
    (30, b'A'),
    (31, b'S'),
    (32, b'D'),
    (33, b'F'),
    (34, b'G'),
    (35, b'H'),
    (36, b'J'),
    (37, b'K'),
    (38, b'L'),
    (44, b'Z'),
    (45, b'X'),
    (46, b'C'),
    (47, b'V'),
    (48, b'B'),
    (49, b'N'),
    (50, b'M'),
];

/// Punctuation keys by position (US layout): the Windows `VK_OEM_*` codes.
const OEM: &[(u8, u8)] = &[
    (12, 0xBD),
    (13, 0xBB),
    (26, 0xDB),
    (27, 0xDD),
    (39, 0xBA),
    (40, 0xDE),
    (41, 0xC0),
    (43, 0xDC),
    (51, 0xBC),
    (52, 0xBE),
    (53, 0xBF),
    (86, 0xE2),
];

/// Windows virtual-key code. `base` is the key's level-1 keysym in the
/// current group (letters follow the layout, as on Windows); `chosen` the
/// keysym it produces now (keypad keys follow Num Lock). 0 when unknown.
pub(crate) fn vk(keycode: u8, base: u32, chosen: u32) -> u32 {
    let evdev = keycode.wrapping_sub(8);
    match base {
        0x41..=0x5A => return base,
        0x61..=0x7A => return base - 0x20,
        _ => {}
    }
    if (2..=11).contains(&evdev) {
        // The digit row: 1..9, then 0.
        return if evdev == 11 {
            0x30
        } else {
            0x30 + u32::from(evdev - 1)
        };
    }
    if let Some(vk) = vk_of_keysym(chosen).or_else(|| vk_of_keysym(base)) {
        return vk;
    }
    OEM.iter()
        .chain(LETTERS)
        .find(|(code, _)| *code == evdev)
        .map(|(_, vk)| u32::from(*vk))
        .unwrap_or(0)
}

/// Extended set-1 scan codes by evdev code (without the `0xE000` flag).
const EXTENDED: &[(u8, u8)] = &[
    (69, 0x45),
    (96, 0x1C),
    (97, 0x1D),
    (98, 0x35),
    (99, 0x37),
    (100, 0x38),
    (102, 0x47),
    (103, 0x48),
    (104, 0x49),
    (105, 0x4B),
    (106, 0x4D),
    (107, 0x4F),
    (108, 0x50),
    (109, 0x51),
    (110, 0x52),
    (111, 0x53),
    (113, 0x20),
    (114, 0x2E),
    (115, 0x30),
    (125, 0x5B),
    (126, 0x5C),
    (127, 0x5D),
    (163, 0x19),
    (164, 0x22),
    (165, 0x10),
    (166, 0x24),
];

/// Plain set-1 scan codes above 83, by evdev code.
const PLAIN: &[(u8, u8)] = &[
    (86, 0x56),
    (87, 0x57),
    (88, 0x58),
    (89, 0x73),
    (92, 0x79),
    (93, 0x70),
    (94, 0x7B),
    (117, 0x59),
    (119, 0x45),
    (121, 0x7E),
    (122, 0x72),
    (123, 0x71),
    (124, 0x7D),
    (194, 0x76),
];

/// PC set-1 scan code, plus `0xE000` for an extended key, of an X keycode;
/// 0 when unknown. Num Lock is extended and Pause is not, as Windows
/// low-level keyboard hooks report them.
pub(crate) fn scan(keycode: u8) -> u32 {
    let Some(evdev) = keycode.checked_sub(8) else {
        return 0;
    };
    if let Some((_, code)) = EXTENDED.iter().find(|(e, _)| *e == evdev) {
        return 0xE000 | u32::from(*code);
    }
    if (1..=83).contains(&evdev) {
        return u32::from(evdev);
    }
    if (183..=193).contains(&evdev) {
        // F13..F23.
        return 0x64 + u32::from(evdev - 183);
    }
    PLAIN
        .iter()
        .find(|(e, _)| *e == evdev)
        .map(|(_, code)| u32::from(*code))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // X keycodes (evdev + 8) of a US keyboard.
    const KEY_A: u8 = 38;
    const KEY_1: u8 = 10;
    const KEY_MINUS: u8 = 20;
    const KEY_ENTER: u8 = 36;
    const KEY_KP7: u8 = 79;
    const KEY_RIGHT: u8 = 114;
    const KEY_RCTRL: u8 = 105;
    const KEY_NUMLOCK: u8 = 77;
    const KEY_PAUSE: u8 = 127;
    const KEY_F1: u8 = 67;
    const KEY_F12: u8 = 96;
    const KEY_LMETA: u8 = 133;

    #[test]
    fn scan_codes_match_windows_hooks() {
        assert_eq!(scan(KEY_A), 0x1E);
        assert_eq!(scan(KEY_1), 0x02);
        assert_eq!(scan(KEY_ENTER), 0x1C);
        assert_eq!(scan(KEY_KP7), 0x47);
        assert_eq!(scan(KEY_F1), 0x3B);
        assert_eq!(scan(KEY_F12), 0x58);
        assert_eq!(scan(KEY_RIGHT), 0xE04D);
        assert_eq!(scan(KEY_RCTRL), 0xE01D);
        assert_eq!(scan(KEY_NUMLOCK), 0xE045);
        assert_eq!(scan(KEY_PAUSE), 0x45);
        assert_eq!(scan(KEY_LMETA), 0xE05B);
        assert_eq!(scan(104), 0xE01C);
        assert_eq!(scan(191), 0x64);
        assert_eq!(scan(5), 0);
        assert_eq!(scan(255), 0);
    }

    #[test]
    fn virtual_keys_follow_the_layout_for_letters_and_position_otherwise() {
        assert_eq!(vk(KEY_A, 0x61, 0x61), 0x41);
        // AZERTY: the Q position types `a`.
        assert_eq!(vk(24, 0x61, 0x61), 0x41);
        // AZERTY digit row types `&` but stays VK_1.
        assert_eq!(vk(KEY_1, 0x26, 0x26), 0x31);
        assert_eq!(vk(19, 0xE0, 0xE0), 0x30);
        assert_eq!(vk(KEY_MINUS, 0x2D, 0x5F), 0xBD);
        assert_eq!(vk(KEY_ENTER, 0xFF0D, 0xFF0D), 0x0D);
        assert_eq!(vk(KEY_F1, 0xFFBE, 0xFFBE), 0x70);
        // Keypad 7: Home without Num Lock, VK_NUMPAD7 with it.
        assert_eq!(vk(KEY_KP7, 0xFF95, 0xFF95), 0x24);
        assert_eq!(vk(KEY_KP7, 0xFF95, 0xFFB7), 0x67);
        assert_eq!(vk(KEY_RCTRL, 0xFFE4, 0xFFE4), 0xA3);
        // A Cyrillic layout keeps the US positions.
        assert_eq!(vk(KEY_A, 0x6C6, 0x6C6), 0x41);
        assert_eq!(vk(200, 0, 0), 0);
    }

    #[test]
    fn levels_follow_shift_caps_and_num_lock() {
        let a = [0x61, 0x41];
        let one = [0x31, 0x21];
        let kp7 = [0xFF95, 0xFFB7];
        let plain = Level::default();
        let shift = Level {
            shift: true,
            ..plain
        };
        let caps = Level {
            caps: true,
            ..plain
        };
        let both = Level {
            shift: true,
            caps: true,
            ..plain
        };
        let num = Level {
            num_lock: true,
            ..plain
        };
        assert_eq!(pick(&a, plain), 0x61);
        assert_eq!(pick(&a, shift), 0x41);
        assert_eq!(pick(&a, caps), 0x41);
        assert_eq!(pick(&a, both), 0x61);
        assert_eq!(pick(&one, caps), 0x31);
        assert_eq!(pick(&one, shift), 0x21);
        assert_eq!(pick(&kp7, plain), 0xFF95);
        assert_eq!(pick(&kp7, num), 0xFFB7);
        assert_eq!(pick(&kp7, Level { shift: true, ..num }), 0xFF95);
        assert_eq!(pick(&[0x62], shift), 0x42);
        assert_eq!(pick(&[0xFF0D], shift), 0xFF0D);
    }

    #[test]
    fn groups_and_altgr_pick_their_keysyms() {
        // `a` key with a US first group and a Russian second group, and
        // AltGr levels æ/Æ on the first group.
        let syms = [0x61, 0x41, 0x6C6, 0x6E6, 0xE6, 0xC6];
        let second = Level {
            group: 1,
            ..Level::default()
        };
        assert_eq!(pick(&syms, second), 0x6C6);
        assert_eq!(
            pick(
                &syms,
                Level {
                    shift: true,
                    ..second
                }
            ),
            0x6E6
        );
        assert_eq!(base(&syms, 1), 0x6C6);
        let altgr = Level {
            level3: true,
            ..Level::default()
        };
        assert_eq!(pick(&syms, altgr), 0xE6);
        assert_eq!(
            pick(
                &syms,
                Level {
                    shift: true,
                    ..altgr
                }
            ),
            0xC6
        );
        // A group the key lacks falls back to the first.
        assert_eq!(pick(&[0x61, 0x41], second), 0x61);
    }

    #[test]
    fn text_covers_common_scripts() {
        assert_eq!(char_of(0x61), Some('a'));
        assert_eq!(char_of(0xE9), Some('é'));
        assert_eq!(char_of(0x1B1), Some('ą'));
        assert_eq!(char_of(0x1A3), Some('Ł'));
        assert_eq!(char_of(0x6C1), Some('а'));
        assert_eq!(char_of(0x6E1), Some('А'));
        assert_eq!(char_of(0x6C0), Some('ю'));
        assert_eq!(char_of(0x6A3), Some('ё'));
        assert_eq!(char_of(0x6B3), Some('Ё'));
        assert_eq!(char_of(0x7E1), Some('α'));
        assert_eq!(char_of(0x7F2), Some('σ'));
        assert_eq!(char_of(0x7F3), Some('ς'));
        assert_eq!(char_of(0x7D9), Some('Ω'));
        assert_eq!(char_of(0xCE0), Some('א'));
        assert_eq!(char_of(0xCFA), Some('ת'));
        assert_eq!(char_of(0x5C7), Some('ا'));
        assert_eq!(char_of(0x20AC), Some('€'));
        assert_eq!(char_of(0x0100_20AC), Some('€'));
        assert_eq!(char_of(0xFFB5), Some('5'));
        assert_eq!(char_of(0xFF0D), Some('\r'));
        assert_eq!(char_of(0xFFBE), None);
        assert_eq!(char_of(0x1A4), None);
    }

    #[test]
    fn uppercase_pairs_exist_for_letters_only() {
        assert_eq!(to_upper(0x61), 0x41);
        assert_eq!(to_upper(0xF7), 0xF7);
        assert_eq!(to_upper(0x1B1), 0x1A1);
        assert_eq!(to_upper(0x1E8), 0x1C8);
        assert_eq!(to_upper(0x6C1), 0x6E1);
        assert_eq!(to_upper(0x6A6), 0x6B6);
        assert_eq!(to_upper(0x7E1), 0x7C1);
        assert_eq!(to_upper(0x0100_0101), 0x0100_0100);
        assert_eq!(to_upper(0x31), 0x31);
    }

    #[test]
    fn modifier_keysyms_are_recognised() {
        assert_eq!(modifier_of(0xFFE1), Some(ModifierKey::Shift));
        assert_eq!(modifier_of(0xFFE4), Some(ModifierKey::Control));
        assert_eq!(modifier_of(0xFFE9), Some(ModifierKey::Alt));
        assert_eq!(modifier_of(0xFE03), Some(ModifierKey::Alt));
        assert_eq!(modifier_of(0xFFEB), Some(ModifierKey::Meta));
        assert_eq!(modifier_of(0x61), None);
    }
}
