//! Source of the key positions and scan codes: Chromium's
//! `ui/events/keycodes/dom/dom_code_data.inc` (the Mac and Windows columns of
//! one table, matched by USB usage). Virtual-key codes are the US-layout codes
//! of `WinUser.h` for each key position.

use crate::input::ModifierKey;
use crate::Modifiers;

/// `(Mac kVK code, Windows virtual-key code, set-1 scan code)`. A key that
/// is extended on a PC carries `0xE000` in its scan code.
const KEYS: &[(u16, u32, u32)] = &[
    (0x00, 0x41, 0x1E),   // A
    (0x01, 0x53, 0x1F),   // S
    (0x02, 0x44, 0x20),   // D
    (0x03, 0x46, 0x21),   // F
    (0x04, 0x48, 0x23),   // H
    (0x05, 0x47, 0x22),   // G
    (0x06, 0x5A, 0x2C),   // Z
    (0x07, 0x58, 0x2D),   // X
    (0x08, 0x43, 0x2E),   // C
    (0x09, 0x56, 0x2F),   // V
    (0x0A, 0xE2, 0x56),   // ISO section: IntlBackslash, VK_OEM_102
    (0x0B, 0x42, 0x30),   // B
    (0x0C, 0x51, 0x10),   // Q
    (0x0D, 0x57, 0x11),   // W
    (0x0E, 0x45, 0x12),   // E
    (0x0F, 0x52, 0x13),   // R
    (0x10, 0x59, 0x15),   // Y
    (0x11, 0x54, 0x14),   // T
    (0x12, 0x31, 0x02),   // 1
    (0x13, 0x32, 0x03),   // 2
    (0x14, 0x33, 0x04),   // 3
    (0x15, 0x34, 0x05),   // 4
    (0x16, 0x36, 0x07),   // 6
    (0x17, 0x35, 0x06),   // 5
    (0x18, 0xBB, 0x0D),   // = VK_OEM_PLUS
    (0x19, 0x39, 0x0A),   // 9
    (0x1A, 0x37, 0x08),   // 7
    (0x1B, 0xBD, 0x0C),   // - VK_OEM_MINUS
    (0x1C, 0x38, 0x09),   // 8
    (0x1D, 0x30, 0x0B),   // 0
    (0x1E, 0xDD, 0x1B),   // ] VK_OEM_6
    (0x1F, 0x4F, 0x18),   // O
    (0x20, 0x55, 0x16),   // U
    (0x21, 0xDB, 0x1A),   // [ VK_OEM_4
    (0x22, 0x49, 0x17),   // I
    (0x23, 0x50, 0x19),   // P
    (0x24, 0x0D, 0x1C),   // Return
    (0x25, 0x4C, 0x26),   // L
    (0x26, 0x4A, 0x24),   // J
    (0x27, 0xDE, 0x28),   // ' VK_OEM_7
    (0x28, 0x4B, 0x25),   // K
    (0x29, 0xBA, 0x27),   // ; VK_OEM_1
    (0x2A, 0xDC, 0x2B),   // \ VK_OEM_5
    (0x2B, 0xBC, 0x33),   // , VK_OEM_COMMA
    (0x2C, 0xBF, 0x35),   // / VK_OEM_2
    (0x2D, 0x4E, 0x31),   // N
    (0x2E, 0x4D, 0x32),   // M
    (0x2F, 0xBE, 0x34),   // . VK_OEM_PERIOD
    (0x30, 0x09, 0x0F),   // Tab
    (0x31, 0x20, 0x39),   // Space
    (0x32, 0xC0, 0x29),   // ` VK_OEM_3
    (0x33, 0x08, 0x0E),   // Delete (Backspace)
    (0x35, 0x1B, 0x01),   // Escape
    (0x36, 0x5C, 0xE05C), // Right Command: VK_RWIN
    (0x37, 0x5B, 0xE05B), // Command: VK_LWIN
    (0x38, 0xA0, 0x2A),   // Shift: VK_LSHIFT
    (0x39, 0x14, 0x3A),   // Caps Lock
    (0x3A, 0xA4, 0x38),   // Option: VK_LMENU
    (0x3B, 0xA2, 0x1D),   // Control: VK_LCONTROL
    (0x3C, 0xA1, 0x36),   // Right Shift: VK_RSHIFT
    (0x3D, 0xA5, 0xE038), // Right Option: VK_RMENU
    (0x3E, 0xA3, 0xE01D), // Right Control: VK_RCONTROL
    (0x40, 0x80, 0x68),   // F17
    (0x41, 0x6E, 0x53),   // Keypad .
    (0x43, 0x6A, 0x37),   // Keypad *
    (0x45, 0x6B, 0x4E),   // Keypad +
    (0x47, 0x90, 0xE045), // Keypad Clear: NumLock position
    (0x48, 0xAF, 0xE030), // Volume Up
    (0x49, 0xAE, 0xE02E), // Volume Down
    (0x4A, 0xAD, 0xE020), // Mute
    (0x4B, 0x6F, 0xE035), // Keypad /
    (0x4C, 0x0D, 0xE01C), // Keypad Enter
    (0x4E, 0x6D, 0x4A),   // Keypad -
    (0x4F, 0x81, 0x69),   // F18
    (0x50, 0x82, 0x6A),   // F19
    (0x51, 0x92, 0x59),   // Keypad = VK_OEM_NEC_EQUAL
    (0x52, 0x60, 0x52),   // Keypad 0
    (0x53, 0x61, 0x4F),   // Keypad 1
    (0x54, 0x62, 0x50),   // Keypad 2
    (0x55, 0x63, 0x51),   // Keypad 3
    (0x56, 0x64, 0x4B),   // Keypad 4
    (0x57, 0x65, 0x4C),   // Keypad 5
    (0x58, 0x66, 0x4D),   // Keypad 6
    (0x59, 0x67, 0x47),   // Keypad 7
    (0x5A, 0x83, 0x6B),   // F20
    (0x5B, 0x68, 0x48),   // Keypad 8
    (0x5C, 0x69, 0x49),   // Keypad 9
    (0x5D, 0xDC, 0x7D),   // JIS Yen: IntlYen
    (0x5E, 0xC1, 0x73),   // JIS Underscore: IntlRo, VK_ABNT_C1
    (0x5F, 0x6C, 0x7E),   // JIS Keypad Comma: VK_SEPARATOR
    (0x60, 0x74, 0x3F),   // F5
    (0x61, 0x75, 0x40),   // F6
    (0x62, 0x76, 0x41),   // F7
    (0x63, 0x72, 0x3D),   // F3
    (0x64, 0x77, 0x42),   // F8
    (0x65, 0x78, 0x43),   // F9
    (0x66, 0x19, 0x71),   // JIS Eisu: Lang2
    (0x67, 0x7A, 0x57),   // F11
    (0x68, 0x15, 0x72),   // JIS Kana: Lang1
    (0x69, 0x7C, 0x64),   // F13
    (0x6A, 0x7F, 0x67),   // F16
    (0x6B, 0x7D, 0x65),   // F14
    (0x6D, 0x79, 0x44),   // F10
    (0x6E, 0x5D, 0xE05D), // Context menu: VK_APPS
    (0x6F, 0x7B, 0x58),   // F12
    (0x71, 0x7E, 0x66),   // F15
    (0x72, 0x2D, 0xE052), // Help: Insert position
    (0x73, 0x24, 0xE047), // Home
    (0x74, 0x21, 0xE049), // Page Up
    (0x75, 0x2E, 0xE053), // Forward Delete
    (0x76, 0x73, 0x3E),   // F4
    (0x77, 0x23, 0xE04F), // End
    (0x78, 0x71, 0x3C),   // F2
    (0x79, 0x22, 0xE051), // Page Down
    (0x7A, 0x70, 0x3B),   // F1
    (0x7B, 0x25, 0xE04B), // Left
    (0x7C, 0x27, 0xE04D), // Right
    (0x7D, 0x28, 0xE050), // Down
    (0x7E, 0x26, 0xE048), // Up
];

pub(crate) fn windows_key(keycode: u16) -> Option<(u32, u32)> {
    KEYS.iter()
        .find(|(mac, _, _)| *mac == keycode)
        .map(|&(_, vk, scan)| (vk, scan))
}

/// `NSEventModifierFlags` bits (Caps Lock, `1 << 16`, is not a modifier here:
/// its key reports toggles, see [`flag_transitions`]).
const FLAG_SHIFT: u64 = 1 << 17;
const FLAG_CONTROL: u64 = 1 << 18;
const FLAG_OPTION: u64 = 1 << 19;
const FLAG_COMMAND: u64 = 1 << 20;

/// Device-dependent bits (`NX_DEVICE*KEYMASK` in IOKit's `IOLLEvent.h`): which
/// side of a modifier is held.
const DEVICE_LEFT_CONTROL: u64 = 0x0001;
const DEVICE_LEFT_SHIFT: u64 = 0x0002;
const DEVICE_RIGHT_SHIFT: u64 = 0x0004;
const DEVICE_LEFT_COMMAND: u64 = 0x0008;
const DEVICE_RIGHT_COMMAND: u64 = 0x0010;
const DEVICE_LEFT_OPTION: u64 = 0x0020;
const DEVICE_RIGHT_OPTION: u64 = 0x0040;
const DEVICE_RIGHT_CONTROL: u64 = 0x2000;
const DEVICE_MASK: u64 = DEVICE_LEFT_CONTROL
    | DEVICE_LEFT_SHIFT
    | DEVICE_RIGHT_SHIFT
    | DEVICE_LEFT_COMMAND
    | DEVICE_RIGHT_COMMAND
    | DEVICE_LEFT_OPTION
    | DEVICE_RIGHT_OPTION
    | DEVICE_RIGHT_CONTROL;

const CAPS_LOCK_KEY: u16 = 0x39;

pub(crate) fn modifiers(flags: u64) -> Modifiers {
    Modifiers {
        shift: flags & FLAG_SHIFT != 0,
        control: flags & FLAG_CONTROL != 0,
        alt: flags & FLAG_OPTION != 0,
        meta: flags & FLAG_COMMAND != 0,
    }
}

fn modifier_bits(keycode: u16) -> Option<(ModifierKey, u64, u64)> {
    Some(match keycode {
        0x38 => (ModifierKey::Shift, FLAG_SHIFT, DEVICE_LEFT_SHIFT),
        0x3C => (ModifierKey::Shift, FLAG_SHIFT, DEVICE_RIGHT_SHIFT),
        0x3B => (ModifierKey::Control, FLAG_CONTROL, DEVICE_LEFT_CONTROL),
        0x3E => (ModifierKey::Control, FLAG_CONTROL, DEVICE_RIGHT_CONTROL),
        0x3A => (ModifierKey::Alt, FLAG_OPTION, DEVICE_LEFT_OPTION),
        0x3D => (ModifierKey::Alt, FLAG_OPTION, DEVICE_RIGHT_OPTION),
        0x37 => (ModifierKey::Meta, FLAG_COMMAND, DEVICE_LEFT_COMMAND),
        0x36 => (ModifierKey::Meta, FLAG_COMMAND, DEVICE_RIGHT_COMMAND),
        _ => return None,
    })
}

pub(crate) fn modifier_key(keycode: u16) -> Option<ModifierKey> {
    modifier_bits(keycode).map(|(key, _, _)| key)
}

/// The key transitions one `flagsChanged` event stands for, as
/// `(down)` values in order: a modifier goes down or up by the side bit of
/// its own key (by the generic bit when the event carries no side bits);
/// Caps Lock reports a toggle, which a PC sees as one press, so it gives a
/// down and an up. Empty for a key that is neither.
pub(crate) fn flag_transitions(keycode: u16, flags: u64) -> Vec<bool> {
    if keycode == CAPS_LOCK_KEY {
        return vec![true, false];
    }
    let Some((_, generic, side)) = modifier_bits(keycode) else {
        return Vec::new();
    };
    let down = if flags & DEVICE_MASK != 0 {
        flags & side != 0
    } else {
        flags & generic != 0
    };
    vec![down]
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAG_CAPS_LOCK: u64 = 1 << 16;

    #[test]
    fn every_mac_code_appears_once() {
        for (index, (mac, _, _)) in KEYS.iter().enumerate() {
            assert!(
                KEYS[index + 1..].iter().all(|(other, _, _)| other != mac),
                "{mac:#x} twice"
            );
        }
    }

    #[test]
    fn letters_digits_and_punctuation_map_by_position() {
        assert_eq!(windows_key(0x00), Some((0x41, 0x1E)));
        assert_eq!(windows_key(0x06), Some((0x5A, 0x2C)));
        assert_eq!(windows_key(0x1D), Some((0x30, 0x0B)));
        assert_eq!(windows_key(0x12), Some((0x31, 0x02)));
        assert_eq!(windows_key(0x29), Some((0xBA, 0x27)));
        assert_eq!(windows_key(0x32), Some((0xC0, 0x29)));
        assert_eq!(windows_key(0x0A), Some((0xE2, 0x56))); // ISO section
    }

    #[test]
    fn extended_keys_carry_the_e0_prefix() {
        for (mac, scan) in [
            (0x7B, 0xE04B),
            (0x7E, 0xE048),
            (0x73, 0xE047),
            (0x75, 0xE053),
            (0x4C, 0xE01C),
            (0x4B, 0xE035),
            (0x3D, 0xE038),
            (0x37, 0xE05B),
        ] {
            assert_eq!(windows_key(mac).map(|k| k.1), Some(scan), "{mac:#x}");
        }
        // The main Return is not extended; the keypad Enter is.
        assert_eq!(windows_key(0x24), Some((0x0D, 0x1C)));
    }

    #[test]
    fn function_keys_follow_their_mac_codes() {
        assert_eq!(windows_key(0x7A), Some((0x70, 0x3B)));
        assert_eq!(windows_key(0x60), Some((0x74, 0x3F)));
        assert_eq!(windows_key(0x6F), Some((0x7B, 0x58)));
        assert_eq!(windows_key(0x5A), Some((0x83, 0x6B)));
    }

    #[test]
    fn keys_without_a_pc_equivalent_map_to_none() {
        assert_eq!(windows_key(0x3F), None); // Fn
        assert_eq!(windows_key(0xFF), None);
    }

    #[test]
    fn modifiers_read_the_generic_flags() {
        assert_eq!(modifiers(0), Modifiers::default());
        let all = modifiers(FLAG_SHIFT | FLAG_CONTROL | FLAG_OPTION | FLAG_COMMAND);
        assert!(all.shift && all.control && all.alt && all.meta);
        assert_eq!(
            modifiers(FLAG_COMMAND | FLAG_CAPS_LOCK),
            Modifiers {
                meta: true,
                ..Modifiers::default()
            }
        );
    }

    #[test]
    fn modifier_keys_are_recognised() {
        assert_eq!(modifier_key(0x38), Some(ModifierKey::Shift));
        assert_eq!(modifier_key(0x3E), Some(ModifierKey::Control));
        assert_eq!(modifier_key(0x3D), Some(ModifierKey::Alt));
        assert_eq!(modifier_key(0x36), Some(ModifierKey::Meta));
        assert_eq!(modifier_key(0x00), None);
        assert_eq!(modifier_key(CAPS_LOCK_KEY), None);
    }

    #[test]
    fn a_side_goes_up_while_the_other_side_stays_down() {
        // Both shifts held, then the left one released.
        let both = FLAG_SHIFT | DEVICE_LEFT_SHIFT | DEVICE_RIGHT_SHIFT;
        assert_eq!(flag_transitions(0x38, both), vec![true]);
        let right_only = FLAG_SHIFT | DEVICE_RIGHT_SHIFT;
        assert_eq!(flag_transitions(0x38, right_only), vec![false]);
        assert_eq!(flag_transitions(0x3C, right_only), vec![true]);
    }

    #[test]
    fn events_without_side_bits_use_the_generic_flag() {
        assert_eq!(flag_transitions(0x3B, FLAG_CONTROL), vec![true]);
        assert_eq!(flag_transitions(0x3B, 0), vec![false]);
    }

    #[test]
    fn caps_lock_is_one_press_per_toggle() {
        assert_eq!(
            flag_transitions(CAPS_LOCK_KEY, FLAG_CAPS_LOCK),
            vec![true, false]
        );
        assert_eq!(flag_transitions(CAPS_LOCK_KEY, 0), vec![true, false]);
        assert!(flag_transitions(0x00, FLAG_SHIFT).is_empty());
    }
}
