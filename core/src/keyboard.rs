//! The keyboard of a PC XT.
//!
//! The keyboard is a small computer of its own at the far end of a
//! cable. It watches the keys, and each time one goes down or comes up
//! it sends the machine a single byte, called a scan code. A scan code
//! names a key by its position, not by the letter printed on it. Going
//! down, a key sends its number. Coming up, it sends the same number
//! with the top bit set. Working out that a key means the letter A is
//! left to the software on the other end.
//!
//! This follows the keyboard section of IBM's Technical Reference for
//! the Personal Computer XT: the scan codes, the 16-byte buffer, the
//! overrun code, and the reset and its answer.
//!
//! Two things a real keyboard does are left out. It repeats a key that
//! is held down, which here is left to whoever reports the keys: a
//! second press of a key that is already down sends its scan code again,
//! and that is all a repeat is. And it takes a moment to send a byte and
//! to test itself after a reset, where this one answers at once.

use std::collections::VecDeque;

/// How many scan codes the keyboard holds when the machine is not taking
/// them.
const BUFFER_SIZE: usize = 16;

/// What the keyboard sends after a reset to say it tested itself and
/// found nothing wrong.
pub const SELF_TEST_PASSED: u8 = 0xAA;

/// What the keyboard sends in place of the first scan code it had no
/// room for.
pub const OVERRUN: u8 = 0xFF;

/// The bit that marks a scan code as a key coming up.
const RELEASED: u8 = 0x80;

/// The keyboard: the bytes it has ready for the machine.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Keyboard {
    /// Bytes waiting to be sent, oldest first.
    buffer: VecDeque<u8>,
}

impl Keyboard {
    /// Creates a keyboard with nothing to send.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reports that a key went down or came up.
    ///
    /// `scan_code` is the key's number, 1 to 127. The top bit is not
    /// part of the number and is ignored, and so is a number of zero,
    /// which no key has.
    ///
    /// The byte is kept until the machine takes it. There is room for
    /// sixteen. The seventeenth is replaced by [`OVERRUN`], so that the
    /// machine can tell keys were lost, and anything after that is
    /// dropped until there is room again.
    pub fn key_event(&mut self, scan_code: u8, pressed: bool) {
        let key = scan_code & !RELEASED;
        if key == 0 {
            return;
        }

        let byte = if pressed { key } else { key | RELEASED };
        match self.buffer.len() {
            len if len < BUFFER_SIZE => self.buffer.push_back(byte),
            BUFFER_SIZE => self.buffer.push_back(OVERRUN),
            _ => {}
        }
    }

    /// Resets the keyboard, as the machine does by holding the clock
    /// wire of the cable low.
    ///
    /// Whatever was waiting is thrown away, and the keyboard answers
    /// with [`SELF_TEST_PASSED`].
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.buffer.push_back(SELF_TEST_PASSED);
    }

    /// Takes the next byte the keyboard has to send, if it has one.
    pub fn next_byte(&mut self) -> Option<u8> {
        self.buffer.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything the keyboard has to send, in order.
    fn drain(keyboard: &mut Keyboard) -> Vec<u8> {
        std::iter::from_fn(|| keyboard.next_byte()).collect()
    }

    #[test]
    fn a_new_keyboard_has_nothing_to_send() {
        let mut keyboard = Keyboard::new();
        assert_eq!(keyboard.next_byte(), None);
    }

    #[test]
    fn a_key_going_down_sends_its_scan_code() {
        let mut keyboard = Keyboard::new();
        keyboard.key_event(0x1E, true);

        assert_eq!(keyboard.next_byte(), Some(0x1E));
        assert_eq!(keyboard.next_byte(), None);
    }

    #[test]
    fn a_key_coming_up_sends_its_scan_code_with_the_top_bit_set() {
        let mut keyboard = Keyboard::new();
        keyboard.key_event(0x1E, false);

        assert_eq!(keyboard.next_byte(), Some(0x9E));
    }

    #[test]
    fn bytes_are_sent_in_the_order_the_keys_moved() {
        let mut keyboard = Keyboard::new();
        // Shift down, A down, A up, shift up.
        keyboard.key_event(0x2A, true);
        keyboard.key_event(0x1E, true);
        keyboard.key_event(0x1E, false);
        keyboard.key_event(0x2A, false);

        assert_eq!(drain(&mut keyboard), [0x2A, 0x1E, 0x9E, 0xAA]);
    }

    #[test]
    fn a_key_held_down_can_be_reported_again_as_a_repeat() {
        let mut keyboard = Keyboard::new();
        keyboard.key_event(0x39, true);
        keyboard.key_event(0x39, true);
        keyboard.key_event(0x39, false);

        assert_eq!(drain(&mut keyboard), [0x39, 0x39, 0xB9]);
    }

    #[test]
    fn the_top_bit_of_the_scan_code_given_is_ignored() {
        let mut keyboard = Keyboard::new();
        keyboard.key_event(0x9E, true);
        keyboard.key_event(0x9E, false);

        assert_eq!(drain(&mut keyboard), [0x1E, 0x9E]);
    }

    #[test]
    fn a_scan_code_of_zero_is_not_a_key() {
        let mut keyboard = Keyboard::new();
        keyboard.key_event(0x00, true);
        keyboard.key_event(0x80, false);

        assert_eq!(keyboard.next_byte(), None);
    }

    #[test]
    fn the_seventeenth_waiting_byte_becomes_the_overrun_code() {
        let mut keyboard = Keyboard::new();
        for key in 1..=20 {
            keyboard.key_event(key, true);
        }

        let mut expected: Vec<u8> = (1..=16).collect();
        expected.push(OVERRUN);
        assert_eq!(drain(&mut keyboard), expected);
    }

    #[test]
    fn there_is_room_again_once_bytes_are_taken() {
        let mut keyboard = Keyboard::new();
        for key in 1..=20 {
            keyboard.key_event(key, true);
        }
        drain(&mut keyboard);

        keyboard.key_event(0x1E, true);

        assert_eq!(drain(&mut keyboard), [0x1E]);
    }

    #[test]
    fn a_reset_empties_the_buffer_and_answers_with_aa() {
        let mut keyboard = Keyboard::new();
        keyboard.key_event(0x1E, true);
        keyboard.key_event(0x1E, false);

        keyboard.reset();

        assert_eq!(drain(&mut keyboard), [SELF_TEST_PASSED]);
    }
}
