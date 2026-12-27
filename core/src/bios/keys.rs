//! What each key means.
//!
//! The keyboard only says which key moved. Turning that into a letter
//! is the BIOS's doing, and it depends on what else is held down. The
//! BIOS answers with two bytes for each key: an ASCII character, and
//! the key's scan code alongside it so a program can tell the Enter
//! key from Ctrl-M. Keys with no character at all, such as F1 or the
//! arrows, give a character of zero, and the second byte alone says
//! which key it was.
//!
//! The codes here are the ones for the 83-key keyboard with a US
//! layout, from the keyboard encoding tables in IBM's Technical
//! Reference for the Personal Computer XT and the key code tables of
//! interrupt 16h in Ralf Brown's Interrupt List.

/// What is held down or locked as a key is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Modifiers {
    /// Either Shift key is down.
    pub shift: bool,
    /// The Ctrl key is down.
    pub ctrl: bool,
    /// The Alt key is down.
    pub alt: bool,
    /// Caps Lock is on.
    pub caps_lock: bool,
    /// Num Lock is on.
    pub num_lock: bool,
}

/// The first and last of the ten function keys, which are in a row.
const F1: u8 = 0x3B;
const F10: u8 = 0x44;

/// The first and last keys of the numeric keypad's block.
const KEYPAD_FIRST: u8 = 0x47;
const KEYPAD_LAST: u8 = 0x53;

/// The gray minus and plus keys at the keypad's edge.
const KEYPAD_MINUS: u8 = 0x4A;
const KEYPAD_PLUS: u8 = 0x4E;

/// One row of [`SYMBOLS`]: the scan code, the character alone, the
/// character with Shift, and the whole two-byte code with Ctrl and
/// with Alt where the combination means anything.
type Symbol = (u8, u8, u8, Option<u16>, Option<u16>);

/// The keys that are neither letters, function keys, nor on the
/// keypad.
const SYMBOLS: [Symbol; 27] = [
    (0x01, 0x1B, 0x1B, Some(0x011B), None),
    (0x02, b'1', b'!', None, Some(0x7800)),
    (0x03, b'2', b'@', Some(0x0300), Some(0x7900)),
    (0x04, b'3', b'#', None, Some(0x7A00)),
    (0x05, b'4', b'$', None, Some(0x7B00)),
    (0x06, b'5', b'%', None, Some(0x7C00)),
    (0x07, b'6', b'^', Some(0x071E), Some(0x7D00)),
    (0x08, b'7', b'&', None, Some(0x7E00)),
    (0x09, b'8', b'*', None, Some(0x7F00)),
    (0x0A, b'9', b'(', None, Some(0x8000)),
    (0x0B, b'0', b')', None, Some(0x8100)),
    (0x0C, b'-', b'_', Some(0x0C1F), Some(0x8200)),
    (0x0D, b'=', b'+', None, Some(0x8300)),
    (0x0E, 0x08, 0x08, Some(0x0E7F), None),
    (0x0F, 0x09, 0x00, None, None),
    (0x1A, b'[', b'{', Some(0x1A1B), None),
    (0x1B, b']', b'}', Some(0x1B1D), None),
    (0x1C, 0x0D, 0x0D, Some(0x1C0A), None),
    (0x27, b';', b':', None, None),
    (0x28, b'\'', b'"', None, None),
    (0x29, b'`', b'~', None, None),
    (0x2B, b'\\', b'|', Some(0x2B1C), None),
    (0x33, b',', b'<', None, None),
    (0x34, b'.', b'>', None, None),
    (0x35, b'/', b'?', None, None),
    (0x37, b'*', b'*', Some(0x7200), None),
    (0x39, b' ', b' ', Some(0x3920), Some(0x3920)),
];

/// The keys of the numeric keypad that are both a digit and a cursor
/// key: the scan code, the digit, and the second byte of the code
/// with Ctrl where there is one.
const KEYPAD: [(u8, u8, Option<u8>); 11] = [
    (0x47, b'7', Some(0x77)),
    (0x48, b'8', None),
    (0x49, b'9', Some(0x84)),
    (0x4B, b'4', Some(0x73)),
    (0x4C, b'5', None),
    (0x4D, b'6', Some(0x74)),
    (0x4F, b'1', Some(0x75)),
    (0x50, b'2', None),
    (0x51, b'3', Some(0x76)),
    (0x52, b'0', None),
    (0x53, b'.', None),
];

/// The center key of the keypad, which is a 5 and nothing else.
const KEYPAD_CENTER: u8 = 0x4C;

/// The two-byte code for a key pressed with the given modifiers: the
/// character in the low byte and the scan code, or a code standing in
/// for it, in the high byte.
///
/// `None` means the combination produces nothing, as with Ctrl-1, or
/// with a key that is not a character key at all.
///
/// When more than one of Alt, Ctrl, and Shift is down, Alt wins over
/// Ctrl and Ctrl over Shift.
pub(super) fn translate(scan_code: u8, modifiers: Modifiers) -> Option<u16> {
    let with_character = |character: u8| Some(u16::from(scan_code) << 8 | u16::from(character));
    let without_character = |code: u8| Some(u16::from(code) << 8);

    if let Some(lowercase) = letter(scan_code) {
        return if modifiers.alt {
            without_character(scan_code)
        } else if modifiers.ctrl {
            // Ctrl-A is 1, Ctrl-B is 2, and so on.
            with_character(lowercase & 0x1F)
        } else if modifiers.shift != modifiers.caps_lock {
            with_character(lowercase.to_ascii_uppercase())
        } else {
            with_character(lowercase)
        };
    }

    match scan_code {
        F1..=F10 => {
            // Each modifier moves the ten keys to a row of codes of
            // its own.
            let row = if modifiers.alt {
                0x68
            } else if modifiers.ctrl {
                0x5E
            } else if modifiers.shift {
                0x54
            } else {
                F1
            };
            without_character(row + (scan_code - F1))
        }
        KEYPAD_MINUS | KEYPAD_PLUS => {
            let character = if scan_code == KEYPAD_MINUS {
                b'-'
            } else {
                b'+'
            };
            if modifiers.alt || modifiers.ctrl {
                None
            } else {
                with_character(character)
            }
        }
        KEYPAD_FIRST..=KEYPAD_LAST => {
            let &(_, digit, with_ctrl) = KEYPAD.iter().find(|key| key.0 == scan_code)?;
            if modifiers.alt {
                None
            } else if modifiers.ctrl {
                with_ctrl.and_then(without_character)
            } else if modifiers.shift != modifiers.num_lock {
                // Num Lock makes the keypad digits, and Shift turns
                // whichever it is into the other.
                with_character(digit)
            } else if scan_code == KEYPAD_CENTER {
                None
            } else {
                without_character(scan_code)
            }
        }
        _ => {
            let &(_, plain, shifted, with_ctrl, with_alt) =
                SYMBOLS.iter().find(|key| key.0 == scan_code)?;
            if modifiers.alt {
                with_alt
            } else if modifiers.ctrl {
                with_ctrl
            } else if modifiers.shift {
                with_character(shifted)
            } else {
                with_character(plain)
            }
        }
    }
}

/// The lowercase letter on a key, for the keys that are letters.
///
/// The letter keys sit in three rows, each a run of scan codes.
fn letter(scan_code: u8) -> Option<u8> {
    let (first, row): (u8, &[u8]) = match scan_code {
        0x10..=0x19 => (0x10, b"qwertyuiop"),
        0x1E..=0x26 => (0x1E, b"asdfghjkl"),
        0x2C..=0x32 => (0x2C, b"zxcvbnm"),
        _ => return None,
    };
    Some(row[usize::from(scan_code - first)])
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
        caps_lock: false,
        num_lock: false,
    };
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ..PLAIN
    };
    const CTRL: Modifiers = Modifiers {
        ctrl: true,
        ..PLAIN
    };
    const ALT: Modifiers = Modifiers { alt: true, ..PLAIN };
    const CAPS_LOCK: Modifiers = Modifiers {
        caps_lock: true,
        ..PLAIN
    };
    const NUM_LOCK: Modifiers = Modifiers {
        num_lock: true,
        ..PLAIN
    };

    #[test]
    fn a_letter_gives_its_character_and_scan_code() {
        assert_eq!(translate(0x1E, PLAIN), Some(0x1E61));
        assert_eq!(translate(0x10, PLAIN), Some(0x1071));
        assert_eq!(translate(0x32, PLAIN), Some(0x326D));
    }

    #[test]
    fn every_letter_key_is_where_the_layout_puts_it() {
        let typed: Vec<u8> = (0x10..=0x32)
            .filter_map(|scan_code| translate(scan_code, PLAIN))
            .map(|code| code as u8)
            .filter(u8::is_ascii_lowercase)
            .collect();

        assert_eq!(typed, b"qwertyuiopasdfghjklzxcvbnm");
    }

    #[test]
    fn shift_makes_a_letter_uppercase() {
        assert_eq!(translate(0x1E, SHIFT), Some(0x1E41));
    }

    #[test]
    fn caps_lock_makes_a_letter_uppercase_and_shift_undoes_it() {
        let both = Modifiers {
            shift: true,
            ..CAPS_LOCK
        };

        assert_eq!(translate(0x1E, CAPS_LOCK), Some(0x1E41));
        assert_eq!(translate(0x1E, both), Some(0x1E61));
    }

    #[test]
    fn caps_lock_leaves_the_other_keys_alone() {
        assert_eq!(translate(0x02, CAPS_LOCK), Some(0x0231));
        assert_eq!(translate(0x27, CAPS_LOCK), Some(0x273B));
    }

    #[test]
    fn ctrl_with_a_letter_gives_a_control_character() {
        // Ctrl-A is 1, Ctrl-C is 3, Ctrl-Z is 26.
        assert_eq!(translate(0x1E, CTRL), Some(0x1E01));
        assert_eq!(translate(0x2E, CTRL), Some(0x2E03));
        assert_eq!(translate(0x2C, CTRL), Some(0x2C1A));
    }

    #[test]
    fn alt_with_a_letter_gives_the_scan_code_and_no_character() {
        assert_eq!(translate(0x1E, ALT), Some(0x1E00));
        assert_eq!(translate(0x2D, ALT), Some(0x2D00));
    }

    #[test]
    fn the_top_row_gives_digits_and_with_shift_the_symbols_above_them() {
        assert_eq!(translate(0x02, PLAIN), Some(0x0231));
        assert_eq!(translate(0x02, SHIFT), Some(0x0221));
        assert_eq!(translate(0x03, SHIFT), Some(0x0340));
        assert_eq!(translate(0x0B, PLAIN), Some(0x0B30));
        assert_eq!(translate(0x0D, SHIFT), Some(0x0D2B));
    }

    #[test]
    fn alt_with_the_top_row_gives_codes_from_78h_up() {
        assert_eq!(translate(0x02, ALT), Some(0x7800));
        assert_eq!(translate(0x0B, ALT), Some(0x8100));
        assert_eq!(translate(0x0D, ALT), Some(0x8300));
    }

    #[test]
    fn ctrl_means_something_on_only_a_few_of_the_symbol_keys() {
        // Ctrl-2 is the null character, Ctrl-6 is 1Eh, Ctrl-minus 1Fh.
        assert_eq!(translate(0x03, CTRL), Some(0x0300));
        assert_eq!(translate(0x07, CTRL), Some(0x071E));
        assert_eq!(translate(0x0C, CTRL), Some(0x0C1F));
        assert_eq!(translate(0x02, CTRL), None);
        assert_eq!(translate(0x27, CTRL), None);
    }

    #[test]
    fn the_editing_keys_give_their_control_characters() {
        // Esc, Backspace, Tab, Enter, and the space bar.
        assert_eq!(translate(0x01, PLAIN), Some(0x011B));
        assert_eq!(translate(0x0E, PLAIN), Some(0x0E08));
        assert_eq!(translate(0x0F, PLAIN), Some(0x0F09));
        assert_eq!(translate(0x1C, PLAIN), Some(0x1C0D));
        assert_eq!(translate(0x39, PLAIN), Some(0x3920));
        // Shift-Tab has no character. Ctrl turns Enter into a line
        // feed and Backspace into Delete.
        assert_eq!(translate(0x0F, SHIFT), Some(0x0F00));
        assert_eq!(translate(0x1C, CTRL), Some(0x1C0A));
        assert_eq!(translate(0x0E, CTRL), Some(0x0E7F));
    }

    #[test]
    fn the_function_keys_have_a_row_of_codes_for_each_modifier() {
        assert_eq!(translate(0x3B, PLAIN), Some(0x3B00));
        assert_eq!(translate(0x44, PLAIN), Some(0x4400));
        assert_eq!(translate(0x3B, SHIFT), Some(0x5400));
        assert_eq!(translate(0x44, SHIFT), Some(0x5D00));
        assert_eq!(translate(0x3B, CTRL), Some(0x5E00));
        assert_eq!(translate(0x44, CTRL), Some(0x6700));
        assert_eq!(translate(0x3B, ALT), Some(0x6800));
        assert_eq!(translate(0x44, ALT), Some(0x7100));
    }

    #[test]
    fn the_keypad_moves_the_cursor_unless_num_lock_is_on() {
        // Home, the up arrow, and Del.
        assert_eq!(translate(0x47, PLAIN), Some(0x4700));
        assert_eq!(translate(0x48, PLAIN), Some(0x4800));
        assert_eq!(translate(0x53, PLAIN), Some(0x5300));

        assert_eq!(translate(0x47, NUM_LOCK), Some(0x4737));
        assert_eq!(translate(0x48, NUM_LOCK), Some(0x4838));
        assert_eq!(translate(0x53, NUM_LOCK), Some(0x532E));
    }

    #[test]
    fn shift_swaps_what_the_keypad_does() {
        let both = Modifiers {
            shift: true,
            ..NUM_LOCK
        };

        assert_eq!(translate(0x47, SHIFT), Some(0x4737));
        assert_eq!(translate(0x47, both), Some(0x4700));
    }

    #[test]
    fn the_center_of_the_keypad_is_only_ever_a_5() {
        assert_eq!(translate(0x4C, PLAIN), None);
        assert_eq!(translate(0x4C, NUM_LOCK), Some(0x4C35));
    }

    #[test]
    fn ctrl_with_the_keypad_gives_codes_for_some_keys() {
        // Ctrl with the left arrow, the right arrow, End, PgDn, Home,
        // and PgUp.
        assert_eq!(translate(0x4B, CTRL), Some(0x7300));
        assert_eq!(translate(0x4D, CTRL), Some(0x7400));
        assert_eq!(translate(0x4F, CTRL), Some(0x7500));
        assert_eq!(translate(0x51, CTRL), Some(0x7600));
        assert_eq!(translate(0x47, CTRL), Some(0x7700));
        assert_eq!(translate(0x49, CTRL), Some(0x8400));
        // The up arrow has none.
        assert_eq!(translate(0x48, CTRL), None);
    }

    #[test]
    fn the_gray_minus_and_plus_are_always_those_characters() {
        assert_eq!(translate(0x4A, PLAIN), Some(0x4A2D));
        assert_eq!(translate(0x4E, PLAIN), Some(0x4E2B));
        assert_eq!(translate(0x4A, NUM_LOCK), Some(0x4A2D));
        assert_eq!(translate(0x4E, SHIFT), Some(0x4E2B));
    }

    #[test]
    fn alt_wins_over_ctrl_and_ctrl_over_shift() {
        let alt_ctrl = Modifiers { ctrl: true, ..ALT };
        let ctrl_shift = Modifiers {
            shift: true,
            ..CTRL
        };

        assert_eq!(translate(0x1E, alt_ctrl), Some(0x1E00));
        assert_eq!(translate(0x1E, ctrl_shift), Some(0x1E01));
    }

    #[test]
    fn keys_that_are_not_character_keys_give_nothing() {
        // Ctrl, the left Shift, Alt, Caps Lock, Num Lock, and a scan
        // code past the end of the keyboard.
        for scan_code in [0x1D, 0x2A, 0x38, 0x3A, 0x45, 0x54] {
            assert_eq!(translate(scan_code, PLAIN), None);
        }
    }
}
