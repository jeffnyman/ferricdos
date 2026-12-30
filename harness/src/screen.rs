//! Reading the text on the machine's screen.
//!
//! In a text mode the screen is a run of memory at `B800:0000`: two
//! bytes for each place, a character and then its color. This reads
//! the characters out as text a person, or a test, can look at.
//!
//! The PC's character set is the one now called code page 437. Its
//! first half is ASCII, with drawings in place of the control
//! characters, and its second half is accented letters, line-drawing
//! pieces and symbols. Each is turned into the Unicode character that
//! looks like it, by the table IBM and Microsoft both publish for the
//! code page.
//!
//! How wide the screen is and where the page being shown starts are
//! read from the BIOS data area (`0040:004A` and `0040:004E`), where
//! the BIOS keeps them.

use ferricdos::memory::Memory;

/// Where the text on the screen is kept.
const TEXT_MEMORY: u32 = 0xB8000;

/// How many rows a text screen has.
pub const ROWS: u32 = 25;

/// Where the BIOS keeps the video mode, the number of columns and the
/// offset of the page being shown.
const BIOS_MODE: u32 = 0x449;
const BIOS_COLUMNS: u32 = 0x44A;
const BIOS_PAGE_START: u32 = 0x44E;

/// What the PC shows for character codes 00h to 1Fh. Code 0 is blank.
const LOW: &str = " ☺☻♥♦♣♠•◘○◙♂♀♪♫☼►◄↕‼¶§▬↨↑↓→←∟↔▲▼";

/// What the PC shows for character codes 7Fh to FFh. Code FFh is
/// blank.
const HIGH: &str = "⌂\
    ÇüéâäàåçêëèïîìÄÅ\
    ÉæÆôöòûùÿÖÜ¢£¥₧ƒ\
    áíóúñÑªº¿⌐¬½¼¡«»\
    ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
    └┴┬├─┼╞╟╚╔╩╦╠═╬╧\
    ╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
    αßΓπΣσµτΦΘΩδ∞φε∩\
    ≡±≥≤⌠⌡÷≈°∙·√ⁿ²■ ";

/// The Unicode character that looks like one of the PC's.
pub fn character(code: u8) -> char {
    let drawn = |table: &str, place: u8| {
        table
            .chars()
            .nth(usize::from(place))
            .expect("the table covers its range")
    };
    match code {
        0x00..=0x1F => drawn(LOW, code),
        0x20..=0x7E => char::from(code),
        0x7F..=0xFF => drawn(HIGH, code - 0x7F),
    }
}

/// The video mode the BIOS last set. Modes 0 to 3 and 7 are text;
/// in any other, what [`rows`] returns is not what the screen shows.
pub fn mode(mem: &Memory) -> u8 {
    mem.read_u8(BIOS_MODE)
}

/// One row of the screen as text, counted from 0 at the top, without
/// the blanks at its end.
pub fn row(mem: &Memory, row: u32) -> String {
    // A machine whose BIOS has not run yet has nothing in the data
    // area, and anything but 40 columns is taken as 80.
    let columns = match mem.read_u8(BIOS_COLUMNS) {
        40 => 40,
        _ => 80,
    };
    let start = TEXT_MEMORY + u32::from(mem.read_u16(BIOS_PAGE_START));
    let text: String = (0..columns)
        .map(|column| character(mem.read_u8(start + (row * columns + column) * 2)))
        .collect();
    text.trim_end().to_string()
}

/// The whole screen as text, down to the last row with anything on
/// it.
pub fn rows(mem: &Memory) -> Vec<String> {
    let mut rows: Vec<String> = (0..ROWS).map(|number| row(mem, number)).collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_cover_every_character() {
        assert_eq!(LOW.chars().count(), 0x20);
        assert_eq!(HIGH.chars().count(), 0x81);
    }

    #[test]
    fn ascii_is_itself() {
        for code in 0x20..=0x7E {
            assert_eq!(character(code), char::from(code));
        }
    }

    #[test]
    fn the_rest_are_the_characters_they_look_like() {
        assert_eq!(character(0x00), ' ');
        assert_eq!(character(0x01), '☺');
        assert_eq!(character(0x1F), '▼');
        assert_eq!(character(0x7F), '⌂');
        assert_eq!(character(0x80), 'Ç');
        assert_eq!(character(0xB3), '│');
        assert_eq!(character(0xC4), '─');
        assert_eq!(character(0xC9), '╔');
        assert_eq!(character(0xDB), '█');
        assert_eq!(character(0xE3), 'π');
        assert_eq!(character(0xFE), '■');
        assert_eq!(character(0xFF), ' ');
    }

    #[test]
    fn a_row_is_read_from_the_page_being_shown() {
        let mut mem = Memory::new();
        mem.write_u8(BIOS_COLUMNS, 80);
        mem.write_u8(TEXT_MEMORY + 160, b'H');
        mem.write_u8(TEXT_MEMORY + 162, b'i');
        assert_eq!(row(&mem, 0), "");
        assert_eq!(row(&mem, 1), "Hi");
        assert_eq!(rows(&mem), ["", "Hi"]);

        mem.write_u16(BIOS_PAGE_START, 0x1000);
        assert!(rows(&mem).is_empty());
        mem.write_u8(TEXT_MEMORY + 0x1000, 0xC9);
        assert_eq!(rows(&mem), ["╔"]);
    }

    #[test]
    fn a_row_of_a_forty_column_screen_is_forty_wide() {
        let mut mem = Memory::new();
        mem.write_u8(BIOS_COLUMNS, 40);
        mem.write_u8(TEXT_MEMORY + 80, b'x');
        assert_eq!(row(&mem, 0), "");
        assert_eq!(row(&mem, 1), "x");
    }
}
