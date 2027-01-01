//! Turning text into keys.
//!
//! The machine takes keys the way a PC keyboard sends them: a scan
//! code for a key going down and another for it coming up. Nobody
//! wants to write a test or a command line in scan codes, so this
//! works them out from text.
//!
//! [`keystroke`] knows the key for each character on a US keyboard.
//! [`script`] reads a line of text with the keys that have no
//! character written by name in braces:
//!
//! ```text
//! dir{enter}{wait 70}{f1}{ctrl-c}{alt-x}{screen}
//! ```
//!
//! The scan codes are the PC XT's, set 1, as listed in the IBM PC
//! Technical Reference's keyboard chapter.

use ferricdos::MouseButton;

/// One key going down or coming up: its scan code, and which.
pub type KeyEvent = (u8, bool);

/// Scan codes of the keys that are held while another is struck.
const CTRL: u8 = 0x1D;
const LEFT_SHIFT: u8 = 0x2A;
const ALT: u8 = 0x38;

/// The scan code of F1, the first of ten in a row.
pub const F1: u8 = 0x3B;

/// The keys that type a character, each with its scan code, what it
/// types alone and what it types with Shift.
const TYPING: [(u8, char, char); 47] = [
    (0x02, '1', '!'),
    (0x03, '2', '@'),
    (0x04, '3', '#'),
    (0x05, '4', '$'),
    (0x06, '5', '%'),
    (0x07, '6', '^'),
    (0x08, '7', '&'),
    (0x09, '8', '*'),
    (0x0A, '9', '('),
    (0x0B, '0', ')'),
    (0x0C, '-', '_'),
    (0x0D, '=', '+'),
    (0x10, 'q', 'Q'),
    (0x11, 'w', 'W'),
    (0x12, 'e', 'E'),
    (0x13, 'r', 'R'),
    (0x14, 't', 'T'),
    (0x15, 'y', 'Y'),
    (0x16, 'u', 'U'),
    (0x17, 'i', 'I'),
    (0x18, 'o', 'O'),
    (0x19, 'p', 'P'),
    (0x1A, '[', '{'),
    (0x1B, ']', '}'),
    (0x1E, 'a', 'A'),
    (0x1F, 's', 'S'),
    (0x20, 'd', 'D'),
    (0x21, 'f', 'F'),
    (0x22, 'g', 'G'),
    (0x23, 'h', 'H'),
    (0x24, 'j', 'J'),
    (0x25, 'k', 'K'),
    (0x26, 'l', 'L'),
    (0x27, ';', ':'),
    (0x28, '\'', '"'),
    (0x29, '`', '~'),
    (0x2B, '\\', '|'),
    (0x2C, 'z', 'Z'),
    (0x2D, 'x', 'X'),
    (0x2E, 'c', 'C'),
    (0x2F, 'v', 'V'),
    (0x30, 'b', 'B'),
    (0x31, 'n', 'N'),
    (0x32, 'm', 'M'),
    (0x33, ',', '<'),
    (0x34, '.', '>'),
    (0x35, '/', '?'),
];

/// The keys a script writes by name.
const NAMED: [(&str, u8); 15] = [
    ("esc", 0x01),
    ("backspace", 0x0E),
    ("tab", 0x0F),
    ("enter", 0x1C),
    ("space", 0x39),
    ("home", 0x47),
    ("up", 0x48),
    ("pgup", 0x49),
    ("left", 0x4B),
    ("right", 0x4D),
    ("end", 0x4F),
    ("down", 0x50),
    ("pgdn", 0x51),
    ("ins", 0x52),
    ("del", 0x53),
];

/// A key struck by itself.
fn strike(scan_code: u8) -> Vec<KeyEvent> {
    vec![(scan_code, true), (scan_code, false)]
}

/// A key struck while others are held.
fn held(holding: &[u8], scan_code: u8) -> Vec<KeyEvent> {
    let mut events: Vec<KeyEvent> = holding.iter().map(|&key| (key, true)).collect();
    events.extend(strike(scan_code));
    events.extend(holding.iter().rev().map(|&key| (key, false)));
    events
}

/// The keys that go down and come up to type a character, or `None`
/// if no key on a US keyboard types it.
///
/// Besides the characters printed on the keys, `\r` and `\n` are
/// Enter, `\t` is Tab, `\x08` is Backspace, `\x1B` is Esc and `\x03`
/// is Ctrl-C.
pub fn keystroke(character: char) -> Option<Vec<KeyEvent>> {
    match character {
        '\x1B' => Some(strike(0x01)),
        '\x08' => Some(strike(0x0E)),
        '\t' => Some(strike(0x0F)),
        '\r' | '\n' => Some(strike(0x1C)),
        ' ' => Some(strike(0x39)),
        '\x03' => Some(held(&[CTRL], 0x2E)),
        _ => TYPING.iter().find_map(|&(scan_code, plain, shifted)| {
            if character == plain {
                Some(strike(scan_code))
            } else if character == shifted {
                Some(held(&[LEFT_SHIFT], scan_code))
            } else {
                None
            }
        }),
    }
}

/// One thing a script asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Type one keystroke: the keys that go down and come up for it.
    Keys(Vec<KeyEvent>),
    /// Let this many frames go by with nothing typed.
    Wait(u32),
    /// Note what is on the screen at this point.
    Screen,
    /// Move the mouse this many mickeys to the right and down.
    Mouse(i16, i16),
    /// Put a button of the mouse down, or let it up.
    Button(MouseButton, bool),
}

/// Reads a script: text to type, with the rest in braces.
///
/// - `{enter}`, `{esc}`, `{tab}`, `{backspace}`, `{space}`, `{up}`,
///   `{down}`, `{left}`, `{right}`, `{home}`, `{end}`, `{pgup}`,
///   `{pgdn}`, `{ins}`, `{del}` and `{f1}` to `{f10}` are keys.
/// - `{ctrl-c}`, `{alt-x}`, `{shift-f1}` and the like hold a key down
///   while another is struck. The other key is a name from the list
///   above or a single character, and more than one can be held:
///   `{ctrl-alt-del}`.
/// - `{hold right}` puts a key down and leaves it there, and
///   `{release right}` lets it up again. A game that watches the
///   keyboard itself wants a key held for as long as something should
///   keep moving. The key is named as above.
/// - `{mouse 10 -5}` moves the mouse 10 mickeys to the right and 5
///   up. `{click left}` presses a button of the mouse and lets it go
///   a keystroke's time later; `{button left down}` and
///   `{button left up}` do one or the other. The buttons are `left`
///   and `right`.
/// - `{wait 70}` lets 70 frames go by, which is about a second.
/// - `{screen}` notes what is on the screen at that point.
/// - `{{` is an opening brace.
///
/// Fails with a sentence saying what it could not read.
pub fn script(text: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    let mut rest = text.chars().peekable();
    while let Some(character) = rest.next() {
        if character != '{' {
            let keys =
                keystroke(character).ok_or_else(|| format!("no key is known for {character:?}"))?;
            steps.push(Step::Keys(keys));
            continue;
        }
        if rest.peek() == Some(&'{') {
            rest.next();
            steps.push(Step::Keys(held(&[LEFT_SHIFT], 0x1A)));
            continue;
        }
        let mut inside = String::new();
        loop {
            match rest.next() {
                Some('}') => break,
                Some(character) => inside.push(character),
                None => return Err(format!("{{{inside} has no closing brace")),
            }
        }
        steps.extend(braced(&inside)?);
    }
    Ok(steps)
}

/// What the text between a pair of braces asks for.
fn braced(inside: &str) -> Result<Vec<Step>, String> {
    let lower = inside.trim().to_ascii_lowercase();
    if lower == "screen" {
        return Ok(vec![Step::Screen]);
    }
    if let Some(count) = lower.strip_prefix("wait") {
        return count
            .trim()
            .parse()
            .map(|count| vec![Step::Wait(count)])
            .map_err(|_| format!("{{{inside}}} does not say how many frames to wait"));
    }

    let words: Vec<&str> = lower.split_whitespace().collect();
    let button = |name: &str| match name {
        "left" => Ok(MouseButton::Left),
        "right" => Ok(MouseButton::Right),
        _ => Err(format!("{{{inside}}} does not name a button of the mouse")),
    };
    match words[..] {
        ["mouse", dx, dy] => {
            let far = |text: &str| {
                text.parse()
                    .map_err(|_| format!("{{{inside}}} does not say how far to move the mouse"))
            };
            return Ok(vec![Step::Mouse(far(dx)?, far(dy)?)]);
        }
        ["mouse", ..] => {
            return Err(format!(
                "{{{inside}}} does not say how far to move the mouse"
            ));
        }
        ["click", name] => {
            let button = button(name)?;
            return Ok(vec![
                Step::Button(button, true),
                Step::Button(button, false),
            ]);
        }
        ["button", name, way @ ("down" | "up")] => {
            return Ok(vec![Step::Button(button(name)?, way == "down")]);
        }
        ["click" | "button", ..] => {
            return Err(format!("{{{inside}}} does not name a button of the mouse"));
        }
        _ => {}
    }

    for (word, pressed) in [("hold ", true), ("release ", false)] {
        if let Some(key) = lower.strip_prefix(word) {
            let scan_code =
                named(key.trim()).ok_or_else(|| format!("{{{inside}}} is not a key I know"))?;
            return Ok(vec![Step::Keys(vec![(scan_code, pressed)])]);
        }
    }

    let mut holding = Vec::new();
    let mut key = lower.as_str();
    loop {
        let (modifier, after) = if let Some(after) = key.strip_prefix("ctrl-") {
            (CTRL, after)
        } else if let Some(after) = key.strip_prefix("alt-") {
            (ALT, after)
        } else if let Some(after) = key.strip_prefix("shift-") {
            (LEFT_SHIFT, after)
        } else {
            break;
        };
        holding.push(modifier);
        key = after;
    }

    let scan_code = named(key).ok_or_else(|| format!("{{{inside}}} is not a key I know"))?;
    Ok(vec![Step::Keys(held(&holding, scan_code))])
}

/// The scan code of a key written in braces: one with a name, or one
/// given by the character it types alone.
fn named(key: &str) -> Option<u8> {
    if let Some(&(_, scan_code)) = NAMED.iter().find(|(name, _)| *name == key) {
        return Some(scan_code);
    }
    if let Some(number) = key.strip_prefix('f')
        && let Ok(number @ 1..=10) = number.parse::<u8>()
    {
        return Some(F1 + number - 1);
    }
    let mut characters = key.chars();
    let (Some(character), None) = (characters.next(), characters.next()) else {
        return None;
    };
    TYPING
        .iter()
        .find(|&&(_, plain, _)| plain == character)
        .map(|&(scan_code, _, _)| scan_code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_is_typed_by_striking_its_key() {
        assert_eq!(keystroke('a').unwrap(), [(0x1E, true), (0x1E, false)]);
        assert_eq!(keystroke('m').unwrap(), [(0x32, true), (0x32, false)]);
        assert_eq!(keystroke('1').unwrap(), [(0x02, true), (0x02, false)]);
        assert_eq!(keystroke('0').unwrap(), [(0x0B, true), (0x0B, false)]);
        assert_eq!(keystroke('\r').unwrap(), [(0x1C, true), (0x1C, false)]);
        assert_eq!(keystroke(' ').unwrap(), [(0x39, true), (0x39, false)]);
        assert_eq!(keystroke('.').unwrap(), [(0x34, true), (0x34, false)]);
        assert_eq!(keystroke('\\').unwrap(), [(0x2B, true), (0x2B, false)]);
    }

    #[test]
    fn a_capital_or_ctrl_c_is_typed_with_another_key_held() {
        assert_eq!(
            keystroke('A').unwrap(),
            [(0x2A, true), (0x1E, true), (0x1E, false), (0x2A, false)]
        );
        assert_eq!(
            keystroke('*').unwrap(),
            [(0x2A, true), (0x09, true), (0x09, false), (0x2A, false)]
        );
        assert_eq!(
            keystroke('\x03').unwrap(),
            [(0x1D, true), (0x2E, true), (0x2E, false), (0x1D, false)]
        );
    }

    #[test]
    fn a_character_no_key_types_has_no_keystroke() {
        assert_eq!(keystroke('é'), None);
        assert_eq!(keystroke('\x00'), None);
    }

    #[test]
    fn every_printable_ascii_character_has_a_key() {
        for character in ' '..='~' {
            assert!(keystroke(character).is_some(), "{character:?}");
        }
    }

    #[test]
    fn a_script_is_typed_a_character_at_a_time() {
        assert_eq!(
            script("a1").unwrap(),
            [Step::Keys(strike(0x1E)), Step::Keys(strike(0x02))]
        );
        assert_eq!(script("").unwrap(), []);
    }

    #[test]
    fn a_script_names_the_keys_that_type_nothing() {
        assert_eq!(script("{enter}").unwrap(), [Step::Keys(strike(0x1C))]);
        assert_eq!(script("{F1}").unwrap(), [Step::Keys(strike(0x3B))]);
        assert_eq!(script("{f10}").unwrap(), [Step::Keys(strike(0x44))]);
        assert_eq!(script("{up}").unwrap(), [Step::Keys(strike(0x48))]);
        assert_eq!(script("{del}").unwrap(), [Step::Keys(strike(0x53))]);
    }

    #[test]
    fn a_script_holds_keys_down() {
        assert_eq!(
            script("{ctrl-c}").unwrap(),
            [Step::Keys(held(&[CTRL], 0x2E))]
        );
        assert_eq!(script("{alt-x}").unwrap(), [Step::Keys(held(&[ALT], 0x2D))]);
        assert_eq!(
            script("{shift-f1}").unwrap(),
            [Step::Keys(held(&[LEFT_SHIFT], 0x3B))]
        );
        assert_eq!(
            script("{ctrl-alt-del}").unwrap(),
            [Step::Keys(vec![
                (CTRL, true),
                (ALT, true),
                (0x53, true),
                (0x53, false),
                (ALT, false),
                (CTRL, false),
            ])]
        );
    }

    #[test]
    fn a_script_holds_a_key_down_and_lets_it_up() {
        assert_eq!(
            script("{hold right}{wait 30}{release right}{hold x}{Release X}").unwrap(),
            [
                Step::Keys(vec![(0x4D, true)]),
                Step::Wait(30),
                Step::Keys(vec![(0x4D, false)]),
                Step::Keys(vec![(0x2D, true)]),
                Step::Keys(vec![(0x2D, false)]),
            ]
        );
        assert!(script("{hold bogus}").unwrap_err().contains("not a key"));
        assert!(script("{release}").unwrap_err().contains("not a key"));
    }

    #[test]
    fn a_script_moves_the_mouse_and_works_its_buttons() {
        assert_eq!(
            script("{mouse 10 -5}{click left}{button Right down}{button right up}").unwrap(),
            [
                Step::Mouse(10, -5),
                Step::Button(MouseButton::Left, true),
                Step::Button(MouseButton::Left, false),
                Step::Button(MouseButton::Right, true),
                Step::Button(MouseButton::Right, false),
            ]
        );
        assert!(script("{mouse 10}").unwrap_err().contains("how far"));
        assert!(script("{mouse ten 5}").unwrap_err().contains("how far"));
        assert!(script("{click middle}").unwrap_err().contains("button"));
        assert!(script("{button left}").unwrap_err().contains("button"));
    }

    #[test]
    fn a_script_waits_and_looks_at_the_screen() {
        assert_eq!(
            script("a{wait 70}{screen}").unwrap(),
            [Step::Keys(strike(0x1E)), Step::Wait(70), Step::Screen]
        );
    }

    #[test]
    fn two_opening_braces_type_one() {
        assert_eq!(
            script("{{}").unwrap(),
            [
                Step::Keys(held(&[LEFT_SHIFT], 0x1A)),
                Step::Keys(held(&[LEFT_SHIFT], 0x1B)),
            ]
        );
    }

    #[test]
    fn a_script_that_cannot_be_read_says_why() {
        assert!(script("{enter").unwrap_err().contains("closing brace"));
        assert!(script("{bogus}").unwrap_err().contains("not a key"));
        assert!(script("{wait}").unwrap_err().contains("how many"));
        assert!(script("{f11}").unwrap_err().contains("not a key"));
        assert!(script("é").unwrap_err().contains("no key is known"));
    }
}
