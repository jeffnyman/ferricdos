//! The ANSI console driver: what `ANSI.SYS` is on a PC.
//!
//! A plain DOS prints what a program sends it and nothing more. A
//! program that wants to move the cursor or change colors has to go
//! around DOS to the BIOS, which ties it to the IBM PC. `ANSI.SYS` was
//! Microsoft's answer: a driver that takes the console's place and
//! obeys the escape sequences of the ANSI X3.64 terminal standard, so
//! that a program can do those things by printing text. A sequence
//! starts with the Escape character and a left bracket, carries
//! numbers separated by semicolons, and ends with a letter saying what
//! to do:
//!
//! ```text
//! ESC [ row ; column H    move the cursor (also f)
//! ESC [ count A B C D     move it up, down, right, left
//! ESC [ s    ESC [ u      remember where it is, and go back there
//! ESC [ 2 J               clear the screen and go to the top left
//! ESC [ K                 clear from the cursor to the end of the row
//! ESC [ n ; ... m         set colors and the like (see below)
//! ESC [ 6 n               ask where the cursor is
//! ESC [ = mode h  or  l   set the video mode; 7 is line wrap on or off
//! ESC [ ... p             give a key a new meaning (read and ignored)
//! ```
//!
//! The numbers after `m`: 0 puts everything back to gray on black, 1
//! is bright, 4 is underlined (which a color screen shows as blue), 5
//! is blinking, 7 is black on gray, 8 is black on black, 30 to 37 set
//! the color of the characters and 40 to 47 the color behind them. The
//! colors run black, red, green, yellow, blue, magenta, cyan, white.
//!
//! This is built from the description of `ANSI.SYS` in the MS-DOS
//! User's Guide and Reference, with the details that leaves open
//! settled from the behavior of the driver in Microsoft's MS-DOS 4.0
//! release.
//!
//! The driver sees everything DOS sends to the console: functions 02h,
//! 06h and 09h, writes to a handle that is the console, and interrupt
//! 29h. It does not see what a program writes through the BIOS.
//!
//! One thing changes for a program that never sends a sequence. The
//! driver prints every character in its own colors, gray on black
//! until told otherwise. Without the driver, DOS leaves the colors on
//! the screen as they are.
//!
//! Some of what the driver does is not in the manual, and I have
//! followed the driver:
//!
//! - A cursor position with a row past the bottom of the screen is
//!   ignored altogether. A column past the end of a row is taken as
//!   the last column.
//! - Clearing the screen pays no attention to its number: `ESC [ J`
//!   clears all of it, as `ESC [ 2 J` does.
//! - Asking where the cursor is pays no attention to its number
//!   either. The answer is `ESC [ row ; column R` and a carriage
//!   return, each number two digits, and the program reads it as
//!   though it had been typed.
//! - A sequence that ends in a character the driver does not know is
//!   dropped, and that character is printed.
//! - A tab is not the driver's business. DOS fills one out with spaces
//!   before the driver sees it, for the functions that do that.
//!
//! In one place I have not followed it. Moving the cursor down stops
//! at the bottom row here. The driver's own limit is one row further,
//! off the screen, which looks like a slip and which I doubt any
//! program relies on.
//!
//! Left out: giving keys new meanings. Such a sequence is read to its
//! end and dropped. The driver also works on the page being shown,
//! where the real one moves the cursor of page 0 whatever is showing.

use std::collections::VecDeque;

use crate::bios::console as bios;
use crate::io::Ports;
use crate::memory::Memory;

const BELL: u8 = 0x07;
const BACKSPACE: u8 = 0x08;
const LINE_FEED: u8 = 0x0A;
const CARRIAGE_RETURN: u8 = 0x0D;
const ESCAPE: u8 = 0x1B;

/// The colors the driver starts with: gray on black.
const GRAY_ON_BLACK: u8 = 0x07;

/// The bits of a character's colors, as the video adapter keeps them.
const FOREGROUND: u8 = 0x07;
const BRIGHT: u8 = 0x08;
const BACKGROUND: u8 = 0x70;
const BLINK: u8 = 0x80;

/// The most numbers a sequence can carry. Any more are dropped.
const NUMBER_LIMIT: usize = 255;

/// The video mode number that, in a set or reset mode sequence, means
/// line wrap instead.
const WRAP: u8 = 7;

/// Where the driver is in what it is being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    /// Ordinary text.
    #[default]
    Text,
    /// An Escape has come, and a left bracket may follow.
    Escape,
    /// Inside a sequence, reading its numbers.
    Sequence,
    /// Inside a quoted string in a sequence, until this quote mark
    /// comes again.
    Quoted(u8),
}

/// The driver's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ansi {
    state: State,
    /// The numbers of the sequence being read that are complete.
    numbers: Vec<u8>,
    /// The number being read, if a digit of it has come.
    number: Option<u8>,
    /// Whether the sequence being read had an equals sign or a
    /// question mark in it, as the mode sequences do.
    marked: bool,
    /// The colors characters are printed in.
    attribute: u8,
    /// The row and column that were last remembered.
    saved: (u8, u8),
    /// Whether a character printed in the last column moves the
    /// cursor to the next row.
    wrap: bool,
    /// What the driver has to say to the program, which the program
    /// reads as though it were typed.
    reply: VecDeque<u8>,
}

impl Default for Ansi {
    fn default() -> Ansi {
        Ansi {
            state: State::Text,
            numbers: Vec::new(),
            number: None,
            marked: false,
            attribute: GRAY_ON_BLACK,
            saved: (0, 0),
            wrap: true,
            reply: VecDeque::new(),
        }
    }
}

impl Ansi {
    /// Takes one character a program sent to the console.
    pub(super) fn write(&mut self, mem: &mut Memory, ports: &mut Ports, character: u8) {
        match self.state {
            State::Text => {
                if character == ESCAPE {
                    self.state = State::Escape;
                } else {
                    self.print(mem, ports, character);
                }
            }
            State::Escape => {
                if character == b'[' {
                    self.numbers.clear();
                    self.number = None;
                    self.marked = false;
                    self.state = State::Sequence;
                } else if character != ESCAPE {
                    // Not a sequence after all. The Escape is dropped
                    // and the character is printed.
                    self.state = State::Text;
                    self.print(mem, ports, character);
                }
            }
            State::Sequence => self.sequence(mem, ports, character),
            State::Quoted(quote) => {
                if character == quote {
                    self.state = State::Sequence;
                }
            }
        }
    }

    /// The next byte of what the driver has to say, if there is one.
    pub(super) fn take_reply(&mut self) -> Option<u8> {
        self.reply.pop_front()
    }

    /// Throws away what the driver has to say, as emptying the
    /// keyboard's buffer does.
    pub(super) fn discard_reply(&mut self) {
        self.reply.clear();
    }

    /// Whether the driver has something to say.
    pub(super) fn has_reply(&self) -> bool {
        !self.reply.is_empty()
    }

    /// Takes one character of a sequence, and obeys the sequence if
    /// this ends it.
    fn sequence(&mut self, mem: &mut Memory, ports: &mut Ports, character: u8) {
        match character {
            b'0'..=b'9' => {
                // A number is kept in a byte, and one too big for a
                // byte wraps around: 300 is 44.
                let digit = character - b'0';
                let number = self.number.unwrap_or(0);
                self.number = Some(number.wrapping_mul(10).wrapping_add(digit));
            }
            b';' => self.end_number(),
            b'=' | b'?' => self.marked = true,
            b'"' | b'\'' => self.state = State::Quoted(character),
            _ => {
                self.end_number();
                self.state = State::Text;
                self.obey(mem, ports, character);
            }
        }
    }

    /// Puts the number being read with the rest. A place with no
    /// digits in it counts as zero.
    fn end_number(&mut self) {
        let number = self.number.take().unwrap_or(0);
        if self.numbers.len() < NUMBER_LIMIT {
            self.numbers.push(number);
        }
    }

    /// One of the sequence's numbers, counted from 0, or `default` if
    /// it was left out or is zero.
    fn number_or(&self, place: usize, default: u8) -> u8 {
        match self.numbers.get(place) {
            None | Some(0) => default,
            Some(&number) => number,
        }
    }

    /// Does what a sequence asks, going by the character that ended
    /// it. If that is not one the driver knows, the sequence is
    /// dropped and the character is printed.
    fn obey(&mut self, mem: &mut Memory, ports: &mut Ports, last: u8) {
        let (row, column) = position(mem);
        let count = self.number_or(0, 1);
        match last {
            b'H' | b'f' => {
                // Rows and columns in a sequence are counted from 1.
                // A column past the end of the row is taken as the
                // last. A row past the bottom of the screen is not
                // taken at all, and the cursor stays where it is.
                let row = self.number_or(0, 1);
                let column = self.number_or(1, 1).min(bios::columns(mem));
                if row <= bios::rows(mem) {
                    bios::move_cursor(mem, ports, row - 1, column - 1);
                }
            }
            b'A' => bios::move_cursor(mem, ports, row.saturating_sub(count), column),
            b'B' => {
                let row = row.saturating_add(count).min(bios::rows(mem) - 1);
                bios::move_cursor(mem, ports, row, column);
            }
            b'C' => {
                let column = column.saturating_add(count).min(bios::columns(mem) - 1);
                bios::move_cursor(mem, ports, row, column);
            }
            b'D' => bios::move_cursor(mem, ports, row, column.saturating_sub(count)),
            b's' => self.saved = (row, column),
            b'u' => bios::move_cursor(mem, ports, self.saved.0, self.saved.1),
            b'J' => {
                bios::clear(mem, self.attribute);
                bios::move_cursor(mem, ports, 0, 0);
            }
            b'K' => bios::blank(mem, self.attribute, row, column, bios::columns(mem) - 1),
            b'm' => {
                for place in 0..self.numbers.len() {
                    self.color(self.numbers[place]);
                }
            }
            // The number is supposed to be 6, and the driver does not
            // look.
            b'n' => self.report(row, column),
            b'h' | b'l' => self.mode(mem, ports, last == b'h'),
            // Giving a key a new meaning, the switch that goes with
            // it, and the driver's own report coming back to it.
            b'p' | b'q' | b'R' => {}
            _ => self.print(mem, ports, last),
        }
    }

    /// Changes the colors characters are printed in, as one number of
    /// a sequence ending in `m` asks.
    fn color(&mut self, number: u8) {
        // The standard's colors have red in the lowest bit and blue in
        // the highest of three. The adapter has them the other way
        // around.
        let adapter = |color: u8| (color & 0b001) << 2 | (color & 0b010) | (color & 0b100) >> 2;
        match number {
            0 => self.attribute = GRAY_ON_BLACK,
            1 => self.attribute |= BRIGHT,
            // Underlining is something only the monochrome adapter
            // does, with the color that is blue on any other.
            4 => self.attribute = self.attribute & !FOREGROUND | 0x01,
            5 => self.attribute |= BLINK,
            7 => self.attribute = self.attribute & !(FOREGROUND | BACKGROUND) | BACKGROUND,
            8 => self.attribute &= !(FOREGROUND | BACKGROUND),
            30..=37 => self.attribute = self.attribute & !FOREGROUND | adapter(number - 30),
            40..=47 => self.attribute = self.attribute & !BACKGROUND | adapter(number - 40) << 4,
            _ => {}
        }
    }

    /// Tells the program where the cursor is, in a sequence of the
    /// driver's own.
    fn report(&mut self, row: u8, column: u8) {
        let text = format!("\x1B[{:02};{:02}R\r", row + 1, column + 1);
        self.reply.extend(text.bytes());
    }

    /// Sets the video mode, or turns line wrap on or off.
    fn mode(&mut self, mem: &mut Memory, ports: &mut Ports, set: bool) {
        let Some(&number) = self.numbers.first() else {
            return;
        };
        match number {
            WRAP => self.wrap = set,
            // Setting and resetting a video mode both set it.
            0..=6 | 13..=19 => bios::set_mode(mem, ports, number),
            _ => {}
        }
    }

    /// Prints a character at the cursor in the driver's colors.
    fn print(&mut self, mem: &mut Memory, ports: &mut Ports, character: u8) {
        let (mut row, mut column) = position(mem);
        match character {
            BELL => return,
            BACKSPACE => column = column.saturating_sub(1),
            CARRIAGE_RETURN => column = 0,
            LINE_FEED => row += 1,
            _ => {
                bios::put(mem, row, column, character, self.attribute);
                if column < bios::columns(mem) - 1 {
                    column += 1;
                } else if self.wrap {
                    column = 0;
                    row += 1;
                }
            }
        }
        if row == bios::rows(mem) {
            row = bios::rows(mem) - 1;
            bios::scroll_up(mem, self.attribute);
        }
        bios::move_cursor(mem, ports, row, column);
    }
}

/// Where the cursor is, kept to the screen. A program can put the
/// BIOS's cursor anywhere at all.
fn position(mem: &Memory) -> (u8, u8) {
    let (row, column) = bios::cursor(mem);
    (
        row.min(bios::rows(mem) - 1),
        column.min(bios::columns(mem) - 1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios;
    use crate::cpu::{Cpu, CpuModel};

    /// A screen that the BIOS has set up, and a driver for it.
    struct Screen {
        ansi: Ansi,
        mem: Memory,
        ports: Ports,
    }

    impl Screen {
        fn new() -> Screen {
            let mut cpu = Cpu::new(CpuModel::Intel8088);
            let mut mem = Memory::new();
            let mut ports = Ports::new();
            bios::install(&mut mem);
            bios::run(bios::Service::PowerOn, &mut cpu, &mut mem, &mut ports);
            Screen {
                ansi: Ansi::default(),
                mem,
                ports,
            }
        }

        /// Sends text to the driver.
        fn send(&mut self, text: &str) {
            for character in text.bytes() {
                self.ansi.write(&mut self.mem, &mut self.ports, character);
            }
        }

        /// A screen with text already sent to it.
        fn after(text: &str) -> Screen {
            let mut screen = Screen::new();
            screen.send(text);
            screen
        }

        /// The row and column the cursor is at.
        fn cursor(&self) -> (u8, u8) {
            super::bios::cursor(&self.mem)
        }

        fn cell(&self, row: u8, column: u8) -> u32 {
            0xB8000 + (u32::from(row) * 80 + u32::from(column)) * 2
        }

        fn character(&self, row: u8, column: u8) -> u8 {
            self.mem.read_u8(self.cell(row, column))
        }

        fn attribute(&self, row: u8, column: u8) -> u8 {
            self.mem.read_u8(self.cell(row, column) + 1)
        }

        /// A row as text, without the blanks at its end.
        fn row(&self, row: u8) -> String {
            let text: String = (0..80)
                .map(|column| char::from(self.character(row, column)))
                .collect();
            text.trim_end().to_string()
        }

        /// The colors a character printed now would have.
        fn colors_after(text: &str) -> u8 {
            let mut screen = Screen::after(text);
            screen.send("\x1B[1;1Hx");
            screen.attribute(0, 0)
        }

        /// What the driver has to say.
        fn reply(&mut self) -> Vec<u8> {
            std::iter::from_fn(|| self.ansi.take_reply()).collect()
        }
    }

    #[test]
    fn plain_text_is_printed_gray_on_black() {
        let screen = Screen::after("Hi");
        assert_eq!(screen.row(0), "Hi");
        assert_eq!(screen.attribute(0, 0), 0x07);
        assert_eq!(screen.cursor(), (0, 2));
    }

    #[test]
    fn plain_text_takes_the_place_of_the_colors_that_were_there() {
        let mut screen = Screen::new();
        let cell = screen.cell(0, 0);
        screen.mem.write_u8(cell + 1, 0x4E);
        screen.send("x");
        assert_eq!(screen.attribute(0, 0), 0x07);
    }

    #[test]
    fn a_carriage_return_and_a_line_feed_start_a_new_row() {
        let screen = Screen::after("one\r\ntwo");
        assert_eq!(screen.row(0), "one");
        assert_eq!(screen.row(1), "two");
        assert_eq!(screen.cursor(), (1, 3));
    }

    #[test]
    fn a_backspace_goes_back_and_rubs_nothing_out() {
        let screen = Screen::after("ab\x08");
        assert_eq!(screen.row(0), "ab");
        assert_eq!(screen.cursor(), (0, 1));
        assert_eq!(Screen::after("\x08").cursor(), (0, 0));
    }

    #[test]
    fn a_bell_prints_nothing() {
        let screen = Screen::after("\x07");
        assert_eq!(screen.row(0), "");
        assert_eq!(screen.cursor(), (0, 0));
    }

    #[test]
    fn a_tab_is_printed_as_the_character_it_is() {
        let screen = Screen::after("\t");
        assert_eq!(screen.character(0, 0), 0x09);
        assert_eq!(screen.cursor(), (0, 1));
    }

    #[test]
    fn text_runs_on_to_the_next_row() {
        let mut screen = Screen::after("\x1B[1;80H");
        screen.send("ab");
        assert_eq!(screen.character(0, 79), b'a');
        assert_eq!(screen.character(1, 0), b'b');
        assert_eq!(screen.cursor(), (1, 1));
    }

    #[test]
    fn with_wrap_off_text_piles_up_in_the_last_column() {
        let mut screen = Screen::after("\x1B[=7l\x1B[1;80H");
        screen.send("abc");
        assert_eq!(screen.character(0, 79), b'c');
        assert_eq!(screen.row(1), "");
        assert_eq!(screen.cursor(), (0, 79));

        // And back on again, with or without the mark.
        screen.send("\x1B[7hde");
        assert_eq!(screen.character(0, 79), b'd');
        assert_eq!(screen.character(1, 0), b'e');
    }

    #[test]
    fn the_screen_scrolls_from_the_bottom_row_in_the_drivers_colors() {
        let mut screen = Screen::after("top\x1B[25;1Hbottom\x1B[44m\n");
        assert_eq!(screen.row(0), "");
        assert_eq!(screen.row(23), "bottom");
        assert_eq!(screen.row(24), "");
        assert_eq!(screen.attribute(24, 0), 0x17);
        assert_eq!(screen.attribute(24, 79), 0x17);
        assert_eq!(screen.cursor(), (24, 6));

        // Running off the end of the bottom row scrolls too.
        screen.send("\x1B[25;80Hx");
        assert_eq!(screen.character(23, 79), b'x');
        assert_eq!(screen.cursor(), (24, 0));
    }

    #[test]
    fn the_cursor_goes_to_a_row_and_column_counted_from_one() {
        assert_eq!(Screen::after("\x1B[5;10H").cursor(), (4, 9));
        assert_eq!(Screen::after("\x1B[5;10f").cursor(), (4, 9));
        assert_eq!(Screen::after("\x1B[25;80H").cursor(), (24, 79));
    }

    #[test]
    fn a_row_or_column_left_out_is_the_first() {
        assert_eq!(Screen::after("abc\x1B[H").cursor(), (0, 0));
        assert_eq!(Screen::after("\x1B[5H").cursor(), (4, 0));
        assert_eq!(Screen::after("\x1B[;10H").cursor(), (0, 9));
        assert_eq!(Screen::after("\x1B[0;0H").cursor(), (0, 0));
    }

    #[test]
    fn a_column_past_the_end_of_the_row_is_the_last() {
        assert_eq!(Screen::after("\x1B[5;200H").cursor(), (4, 79));
    }

    #[test]
    fn a_row_past_the_bottom_of_the_screen_is_ignored() {
        assert_eq!(Screen::after("\x1B[3;3H\x1B[26;10H").cursor(), (2, 2));
    }

    #[test]
    fn the_cursor_moves_by_a_count_and_stops_at_the_edges() {
        let middle = "\x1B[10;10H";
        let after = |sequence: &str| Screen::after(&format!("{middle}{sequence}")).cursor();
        assert_eq!(after("\x1B[A"), (8, 9));
        assert_eq!(after("\x1B[B"), (10, 9));
        assert_eq!(after("\x1B[C"), (9, 10));
        assert_eq!(after("\x1B[D"), (9, 8));
        assert_eq!(after("\x1B[0A"), (8, 9));
        assert_eq!(after("\x1B[3A"), (6, 9));
        assert_eq!(after("\x1B[3B"), (12, 9));
        assert_eq!(after("\x1B[3C"), (9, 12));
        assert_eq!(after("\x1B[3D"), (9, 6));
        assert_eq!(after("\x1B[99A"), (0, 9));
        assert_eq!(after("\x1B[99B"), (24, 9));
        assert_eq!(after("\x1B[99C"), (9, 79));
        assert_eq!(after("\x1B[99D"), (9, 0));
    }

    #[test]
    fn moving_down_from_the_bottom_row_does_not_scroll() {
        let screen = Screen::after("top\x1B[25;1H\x1B[B");
        assert_eq!(screen.row(0), "top");
        assert_eq!(screen.cursor(), (24, 0));
    }

    #[test]
    fn the_cursor_is_remembered_and_put_back() {
        let screen = Screen::after("\x1B[5;10H\x1B[s\x1B[20;40H\x1B[u");
        assert_eq!(screen.cursor(), (4, 9));
        // With nothing remembered, back is the top left.
        assert_eq!(Screen::after("abc\x1B[u").cursor(), (0, 0));
    }

    #[test]
    fn clearing_the_screen_fills_it_with_the_drivers_colors_and_goes_home() {
        for sequence in ["\x1B[2J", "\x1B[J", "\x1B[0J"] {
            let screen = Screen::after(&format!("one\r\ntwo\x1B[37;44m{sequence}"));
            assert_eq!(screen.row(0), "", "{sequence:?}");
            assert_eq!(screen.row(1), "");
            assert_eq!(screen.attribute(0, 0), 0x17);
            assert_eq!(screen.attribute(24, 79), 0x17);
            assert_eq!(screen.cursor(), (0, 0));
        }
    }

    #[test]
    fn clearing_a_row_goes_from_the_cursor_to_its_end() {
        let screen = Screen::after("abcdef\r\nnext\x1B[1;4H\x1B[41m\x1B[K");
        assert_eq!(screen.row(0), "abc");
        assert_eq!(screen.attribute(0, 2), 0x07);
        assert_eq!(screen.attribute(0, 3), 0x47);
        assert_eq!(screen.attribute(0, 79), 0x47);
        assert_eq!(screen.row(1), "next");
        assert_eq!(screen.attribute(1, 0), 0x07);
        assert_eq!(screen.cursor(), (0, 3));
    }

    #[test]
    fn colors_are_the_standards_with_red_and_blue_changed_over() {
        let expected = [0x00, 0x04, 0x02, 0x06, 0x01, 0x05, 0x03, 0x07];
        for (color, adapter) in expected.into_iter().enumerate() {
            let foreground = Screen::colors_after(&format!("\x1B[{}m", 30 + color));
            assert_eq!(foreground, adapter, "foreground {color}");
            let background = Screen::colors_after(&format!("\x1B[{}m", 40 + color));
            assert_eq!(background, adapter << 4 | 0x07, "background {color}");
        }
    }

    #[test]
    fn several_numbers_are_obeyed_in_turn() {
        assert_eq!(Screen::colors_after("\x1B[1;33;44m"), 0x1E);
        assert_eq!(Screen::colors_after("\x1B[33;44m\x1B[0m"), 0x07);
        assert_eq!(Screen::colors_after("\x1B[33;44m\x1B[m"), 0x07);
        assert_eq!(Screen::colors_after("\x1B[33;44;0;31m"), 0x04);
    }

    #[test]
    fn bright_and_blinking_are_each_a_bit() {
        assert_eq!(Screen::colors_after("\x1B[1m"), 0x0F);
        assert_eq!(Screen::colors_after("\x1B[5m"), 0x87);
        assert_eq!(Screen::colors_after("\x1B[1;5;32m"), 0x8A);
    }

    #[test]
    fn reverse_is_black_on_gray_and_keeps_bright_and_blinking() {
        assert_eq!(Screen::colors_after("\x1B[7m"), 0x70);
        assert_eq!(Screen::colors_after("\x1B[33;44m\x1B[7m"), 0x70);
        assert_eq!(Screen::colors_after("\x1B[1;5;7m"), 0xF8);
        // It is a pair of colors and not a state: a color after it
        // takes its place.
        assert_eq!(Screen::colors_after("\x1B[7;31m"), 0x74);
        // Zork's status line asks for it this way.
        assert_eq!(Screen::colors_after("\x1B[37;7m"), 0x70);
    }

    #[test]
    fn underlined_is_blue_and_hidden_is_black_on_black() {
        assert_eq!(Screen::colors_after("\x1B[4m"), 0x01);
        assert_eq!(Screen::colors_after("\x1B[44;4m"), 0x11);
        assert_eq!(Screen::colors_after("\x1B[33;44m\x1B[8m"), 0x00);
        assert_eq!(Screen::colors_after("\x1B[1;8m"), 0x08);
    }

    #[test]
    fn a_number_the_driver_does_not_know_changes_nothing() {
        assert_eq!(Screen::colors_after("\x1B[33;99;2;38m"), 0x06);
    }

    #[test]
    fn asking_where_the_cursor_is_gets_an_answer_to_read() {
        let mut screen = Screen::after("\x1B[5;10H");
        assert!(!screen.ansi.has_reply());
        screen.send("\x1B[6n");
        assert!(screen.ansi.has_reply());
        assert_eq!(screen.reply(), b"\x1B[05;10R\r");
        assert!(!screen.ansi.has_reply());
        // Nothing was printed in the asking.
        assert_eq!(screen.row(4), "");

        // The number is not looked at.
        screen.send("\x1B[25;80H\x1B[n");
        assert_eq!(screen.reply(), b"\x1B[25;80R\r");
    }

    #[test]
    fn an_answer_can_be_thrown_away() {
        let mut screen = Screen::after("\x1B[6n");
        screen.ansi.discard_reply();
        assert!(!screen.ansi.has_reply());
    }

    #[test]
    fn an_escape_with_no_bracket_after_it_is_dropped() {
        let screen = Screen::after("a\x1Bbc");
        assert_eq!(screen.row(0), "abc");
        // A second Escape still waits for the bracket.
        let screen = Screen::after("\x1B\x1B[5;5H");
        assert_eq!(screen.row(0), "");
        assert_eq!(screen.cursor(), (4, 4));
    }

    #[test]
    fn a_sequence_the_driver_does_not_know_is_dropped_and_its_last_character_printed() {
        let screen = Screen::after("\x1B[12;34zok");
        assert_eq!(screen.row(0), "zok");
        // That goes for a control character too.
        let screen = Screen::after("ab\x1B[1\rc");
        assert_eq!(screen.row(0), "cb");
        // And an Escape is drawn, without starting a new sequence.
        let screen = Screen::after("\x1B[1\x1B[H");
        assert_eq!(screen.character(0, 0), 0x1B);
        assert_eq!(screen.row(0), "\x1B[H");
    }

    #[test]
    fn a_sequence_can_come_in_pieces() {
        let mut screen = Screen::new();
        for piece in ["\x1B", "[", "1", "0;", "2", "0", "H"] {
            screen.send(piece);
        }
        assert_eq!(screen.cursor(), (9, 19));
        assert_eq!(screen.row(0), "");
    }

    #[test]
    fn a_number_too_big_for_a_byte_wraps_around() {
        // 300 is 44 in a byte, which is a blue background.
        assert_eq!(Screen::colors_after("\x1B[300m"), 0x17);
    }

    #[test]
    fn giving_a_key_a_new_meaning_is_read_and_ignored() {
        let screen = Screen::after("\x1B[0;59;\"dir;H\";13pok");
        assert_eq!(screen.row(0), "ok");
        assert_eq!(screen.cursor(), (0, 2));
        let screen = Screen::after("\x1B['A';'B'p\x1B[1q\x1B[5;5Rok");
        assert_eq!(screen.row(0), "ok");
    }

    #[test]
    fn setting_a_text_mode_clears_the_screen() {
        let mut screen = Screen::after("abc");
        screen.send("\x1B[=3h");
        assert_eq!(screen.row(0), "");
        assert_eq!(screen.cursor(), (0, 0));
        // Resetting a mode sets it too.
        screen.send("abc\x1B[=3l");
        assert_eq!(screen.row(0), "");
        // A mode that is not one is ignored.
        screen.send("abc\x1B[=9h");
        assert_eq!(screen.row(0), "abc");
    }

    #[test]
    fn a_cursor_the_program_put_off_the_screen_is_brought_back() {
        let mut screen = Screen::new();
        super::bios::move_cursor(&mut screen.mem, &mut screen.ports, 60, 200);
        // The bottom right corner, from where the screen scrolls.
        screen.send("x");
        assert_eq!(screen.character(23, 79), b'x');
        assert_eq!(screen.cursor(), (24, 0));
    }
}
