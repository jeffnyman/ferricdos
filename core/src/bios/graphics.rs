//! Dots and text in the graphics modes.
//!
//! In a text mode the adapter draws the characters, and the BIOS only
//! has to put a character's number in video memory. In a graphics mode
//! video memory is dots and nothing else, so everything the BIOS does
//! there comes down to dots: setting one or reading one back (functions
//! 0Ch and 0Dh of interrupt 10h), drawing a character from a font,
//! moving part of the picture up or down to scroll it, and even
//! reading a character, which means looking at the dots and finding
//! the character in the font that has that shape.
//!
//! The modes keep their dots in four different ways:
//!
//! - Mode 6 has one bit to a dot, eight dots to a byte, in ordinary
//!   memory at `B8000h`. The even lines of the picture come first and
//!   the odd lines start 2000h further on, as on the first color
//!   adapter, whose picture was drawn in two passes.
//! - Modes 4 and 5 have two bits to a dot, four dots to a byte, laid
//!   out the same way.
//! - The sixteen-color modes, and mode 11h, have one bit to a dot in
//!   each of the adapter's four planes. The four bits are the dot's
//!   color.
//! - Mode 13h has a byte to a dot. The adapter spreads those bytes
//!   over its four planes, four dots to an address.
//!
//! All four fit one way of working. A character is eight dots wide in
//! every mode, so the picture is cut into pieces eight dots wide and
//! one line tall, and each piece is one, two, four or eight bytes of
//! video memory. Everything here reads and writes those pieces.
//!
//! What the functions take and return follows the interrupt 10h
//! entries in Ralf Brown's Interrupt List, as does the use of
//! interrupt vectors 1Fh and 43h to find the font. How each mode keeps
//! its dots follows the descriptions of the modes in IBM's technical
//! references for the Color Graphics Adapter and the VGA, and the
//! FreeVGA Project's pages on the VGA's memory.
//!
//! Three things here are choices of mine where those are silent:
//!
//! - The BIOS reaches the planes directly and leaves the adapter's
//!   registers alone. A BIOS on a real card has to go through the
//!   registers, and leaves them set for ordinary writing afterward.
//! - A scroll fills the lines it empties with the color it is given,
//!   taken as a dot's color and not as a text attribute.
//! - Reading a character looks for a shape that matches exactly, in
//!   order from character 00h, and answers 00h if there is none. An
//!   empty place therefore reads as 00h, not as a space.

use super::data_area;
use super::video::{self, Colors, Kind, Mode};
use crate::memory::{Memory, physical_address};

/// Where the dots of modes 4, 5 and 6 are, how many bytes one line of
/// the picture takes there, and how far past the even lines the odd
/// lines start.
const CGA_MEMORY: u32 = 0xB8000;
const CGA_LINE_BYTES: u32 = 80;
const CGA_ODD_LINES: u32 = 0x2000;

/// How many dots wide mode 13h is.
const BYTE_MODE_WIDTH: u32 = 320;

/// The bit of a color that asks for it to be combined with what is on
/// the screen by exclusive or. Drawing the same thing twice that way
/// puts the screen back as it was.
const XOR: u8 = 0x80;

/// The tallest character there can be, and the most bytes a piece of
/// the picture can take.
const TALLEST: usize = 32;
const PIECE: usize = 8;

/// The interrupt vectors that point at fonts: 43h at the font in use,
/// and 1Fh at characters 80h to FFh of the eight-line font for the
/// first color adapter's modes.
const FONT_VECTOR: u32 = 0x43;
const HIGH_FONT_VECTOR: u32 = 0x1F;

/// How a mode keeps its dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dots {
    OneBit,
    TwoBits,
    Planes,
    Bytes,
}

/// The screen in a graphics mode, as much as is needed to find a dot.
#[derive(Debug, Clone, Copy)]
pub(super) struct Screen {
    dots: Dots,
    /// How many characters fit across, which is also how many bytes a
    /// line of the picture takes in one plane.
    columns: u32,
    /// How many lines of dots the picture has.
    lines: u32,
    /// How many lines tall a character is.
    height: u32,
    /// Where in each plane the page starts.
    page_start: u32,
}

impl Screen {
    /// The screen as the mode in the data area has it, or nothing in a
    /// text mode. A page the mode does not have is taken as the first.
    pub(super) fn of(mem: &Memory, page: u8) -> Option<Screen> {
        let mode = video::current_mode(mem);
        let dots = dots_of(mode)?;
        let page = if page < mode.pages { page } else { 0 };
        // A program may have set a font of another height. One that
        // could not be a font is taken as the mode's own.
        let height = match mem.read_u16(data_area::address(data_area::CHARACTER_HEIGHT)) {
            height @ 1..=32 => u32::from(height),
            _ => u32::from(mode.character_height),
        };
        Some(Screen {
            dots,
            columns: u32::from(mode.columns),
            lines: (u32::from(mode.last_row) + 1) * u32::from(mode.character_height),
            height,
            page_start: u32::from(page) * u32::from(mode.page_bytes),
        })
    }

    /// How many dots the picture has across and down.
    pub(super) fn size(&self) -> (u32, u32) {
        (self.columns * 8, self.lines)
    }

    /// How many bits of video memory make up one dot.
    pub(super) fn depth(&self) -> u8 {
        match self.dots {
            Dots::OneBit => 1,
            Dots::TwoBits => 2,
            Dots::Planes => 4,
            Dots::Bytes => 8,
        }
    }

    /// Sets the color of one dot. A dot that is off the screen is
    /// ignored.
    pub(super) fn write_dot(&self, mem: &mut Memory, x: u16, y: u16, color: u8) {
        let (x, y) = (u32::from(x), u32::from(y));
        if x >= self.columns * 8 || y >= self.lines {
            return;
        }
        let dot = 0x80 >> (x % 8);
        let old = self.read_piece(mem, x / 8, y);
        let new = self.pattern(dot, color);
        let piece = if self.combines(color) {
            std::array::from_fn(|byte| old[byte] ^ new[byte])
        } else {
            let all = self.pattern(dot, 0xFF);
            std::array::from_fn(|byte| old[byte] & !all[byte] | new[byte])
        };
        self.write_piece(mem, x / 8, y, piece);
    }

    /// The color of one dot. A dot that is off the screen reads as
    /// color 0.
    pub(super) fn read_dot(&self, mem: &Memory, x: u16, y: u16) -> u8 {
        let (x, y) = (u32::from(x), u32::from(y));
        if x >= self.columns * 8 || y >= self.lines {
            return 0;
        }
        let piece = self.read_piece(mem, x / 8, y);
        let place = x % 8;
        match self.dots {
            Dots::OneBit => piece[0] >> (7 - place) & 1,
            Dots::TwoBits => piece[place as usize / 4] >> (6 - place % 4 * 2) & 0b11,
            Dots::Planes => (0..4)
                .map(|plane| (piece[plane] >> (7 - place) & 1) << plane)
                .sum(),
            Dots::Bytes => piece[place as usize],
        }
    }

    /// Draws a character at a row and column, in a color on black, or
    /// combined with what is there if the color asks for that.
    pub(super) fn draw(&self, mem: &mut Memory, row: u8, column: u8, character: u8, color: u8) {
        let glyph = self.glyph(mem, character);
        let column = u32::from(column);
        if column >= self.columns {
            return;
        }
        for (line, &shape) in glyph.iter().enumerate().take(self.height as usize) {
            let y = u32::from(row) * self.height + line as u32;
            if y >= self.lines {
                break;
            }
            let mut piece = self.pattern(shape, color);
            if self.combines(color) {
                let old = self.read_piece(mem, column, y);
                piece = std::array::from_fn(|byte| old[byte] ^ piece[byte]);
            }
            self.write_piece(mem, column, y, piece);
        }
    }

    /// The character at a row and column: the first one in the font
    /// whose shape is exactly what is lit there, or 00h.
    pub(super) fn read(&self, mem: &Memory, row: u8, column: u8) -> u8 {
        let mut shown = [0; TALLEST];
        for (line, shape) in shown.iter_mut().enumerate().take(self.height as usize) {
            let y = u32::from(row) * self.height + line as u32;
            if u32::from(column) < self.columns && y < self.lines {
                *shape = self.lit(self.read_piece(mem, u32::from(column), y));
            }
        }
        (0..=u8::MAX)
            .find(|&character| self.glyph(mem, character) == shown)
            .unwrap_or(0)
    }

    /// Scrolls a window up or down by some rows of characters and
    /// fills the rows left empty with a color. The window is named by
    /// its top left and bottom right corners, each a row and a column,
    /// and has already been checked against the screen. No rows at
    /// all, or as many as the window is tall, clears it.
    pub(super) fn scroll(
        &self,
        mem: &mut Memory,
        down: bool,
        rows: u8,
        color: u8,
        (top, left): (u8, u8),
        (bottom, right): (u8, u8),
    ) {
        let first = u32::from(top) * self.height;
        let end = ((u32::from(bottom) + 1) * self.height).min(self.lines);
        if first >= end {
            return;
        }
        let window = end - first;
        let shift = match u32::from(rows) * self.height {
            0 => window,
            shift => shift.min(window),
        };
        let fill = self.pattern(0xFF, color & !XOR);

        // Going up, lines are filled from the top of the window, each
        // from the line some way below it. Going down, it is the other
        // way around. Either way a line is read before it is written.
        for step in 0..window {
            let (y, from) = if down {
                (end - 1 - step, (end - 1 - step).checked_sub(shift))
            } else {
                (first + step, Some(first + step + shift))
            };
            let from = from.filter(|from| (first..end).contains(from));
            for column in u32::from(left)..=u32::from(right) {
                let piece = match from {
                    Some(from) => self.read_piece(mem, column, from),
                    None => fill,
                };
                self.write_piece(mem, column, y, piece);
            }
        }
    }

    /// Whether drawing in a color combines it with what is there. In
    /// mode 13h all eight bits of a color are the color.
    fn combines(&self, color: u8) -> bool {
        self.dots != Dots::Bytes && color & XOR != 0
    }

    /// The bytes that show eight dots, some of them lit in a color and
    /// the rest black. The leftmost dot is the top bit of `shape`.
    fn pattern(&self, shape: u8, color: u8) -> [u8; PIECE] {
        let mut piece = [0; PIECE];
        match self.dots {
            Dots::OneBit => {
                if color & 1 != 0 {
                    piece[0] = shape;
                }
            }
            Dots::TwoBits => {
                for dot in 0..8 {
                    if shape & 0x80 >> dot != 0 {
                        piece[dot / 4] |= (color & 0b11) << (6 - dot % 4 * 2);
                    }
                }
            }
            Dots::Planes => {
                for (plane, byte) in piece.iter_mut().enumerate().take(4) {
                    if color >> plane & 1 != 0 {
                        *byte = shape;
                    }
                }
            }
            Dots::Bytes => {
                for (dot, byte) in piece.iter_mut().enumerate() {
                    if shape & 0x80 >> dot != 0 {
                        *byte = color;
                    }
                }
            }
        }
        piece
    }

    /// Which of the eight dots in a piece are any color but black.
    fn lit(&self, piece: [u8; PIECE]) -> u8 {
        match self.dots {
            Dots::OneBit => piece[0],
            Dots::TwoBits => (0..8)
                .filter(|dot| piece[dot / 4] >> (6 - dot % 4 * 2) & 0b11 != 0)
                .fold(0, |lit, dot| lit | 0x80 >> dot),
            Dots::Planes => piece[0] | piece[1] | piece[2] | piece[3],
            Dots::Bytes => (0..8)
                .filter(|&dot| piece[dot] != 0)
                .fold(0, |lit, dot| lit | 0x80 >> dot),
        }
    }

    /// How many bytes of video memory hold eight dots.
    fn piece_bytes(&self) -> usize {
        match self.dots {
            Dots::OneBit => 1,
            Dots::TwoBits => 2,
            Dots::Planes => 4,
            Dots::Bytes => 8,
        }
    }

    /// Where a byte of a piece is: in ordinary memory, or in a plane.
    fn place(&self, column: u32, y: u32, byte: usize) -> Place {
        let byte = byte as u32;
        match self.dots {
            Dots::OneBit | Dots::TwoBits => {
                let line = CGA_MEMORY + (y & 1) * CGA_ODD_LINES + y / 2 * CGA_LINE_BYTES;
                Place::Memory(line + column * self.piece_bytes() as u32 + byte)
            }
            Dots::Planes => Place::Plane(
                byte as usize,
                (self.page_start + y * self.columns + column) as usize,
            ),
            Dots::Bytes => {
                let dot = y * BYTE_MODE_WIDTH + column * 8 + byte;
                Place::Plane((dot & 3) as usize, (dot & !3) as usize)
            }
        }
    }

    /// The bytes that hold the eight dots of a column on one line.
    fn read_piece(&self, mem: &Memory, column: u32, y: u32) -> [u8; PIECE] {
        let mut piece = [0; PIECE];
        for (byte, value) in piece.iter_mut().enumerate().take(self.piece_bytes()) {
            *value = match self.place(column, y, byte) {
                Place::Memory(address) => mem.read_u8(address),
                Place::Plane(plane, offset) => mem.video().peek(plane, offset),
            };
        }
        piece
    }

    fn write_piece(&self, mem: &mut Memory, column: u32, y: u32, piece: [u8; PIECE]) {
        for (byte, &value) in piece.iter().enumerate().take(self.piece_bytes()) {
            match self.place(column, y, byte) {
                Place::Memory(address) => mem.write_u8(address, value),
                Place::Plane(plane, offset) => mem.video_mut().poke(plane, offset, value),
            }
        }
    }

    /// The shape of a character in the font in use, a byte for each
    /// line from the top, with zeros after its last line.
    ///
    /// The font is wherever interrupt vector 43h points, so a program
    /// can supply its own. In the first color adapter's modes the
    /// second half of the characters is where vector 1Fh points, as it
    /// was on that adapter, whose ROM had only the first half.
    fn glyph(&self, mem: &Memory, character: u8) -> [u8; TALLEST] {
        let cga = matches!(self.dots, Dots::OneBit | Dots::TwoBits);
        let (vector, character) = if cga && character >= 0x80 {
            (HIGH_FONT_VECTOR, character - 0x80)
        } else {
            (FONT_VECTOR, character)
        };
        let offset = mem.read_u16(vector * 4);
        let segment = mem.read_u16(vector * 4 + 2);
        let start = offset.wrapping_add(u16::from(character) * self.height as u16);

        let mut glyph = [0; TALLEST];
        for (line, shape) in glyph.iter_mut().enumerate().take(self.height as usize) {
            *shape = mem.read_u8(physical_address(segment, start.wrapping_add(line as u16)));
        }
        glyph
    }
}

/// Where a byte of the picture is kept.
enum Place {
    /// At an address in ordinary memory.
    Memory(u32),
    /// In one of the adapter's planes, this far into it.
    Plane(usize, usize),
}

/// How a mode keeps its dots, or nothing for a text mode.
fn dots_of(mode: &Mode) -> Option<Dots> {
    match mode.kind {
        Kind::Text => None,
        Kind::CgaGraphics if mode.columns == 40 => Some(Dots::TwoBits),
        Kind::CgaGraphics => Some(Dots::OneBit),
        Kind::PlanarGraphics if mode.colors == Colors::Vga => Some(Dots::Bytes),
        Kind::PlanarGraphics => Some(Dots::Planes),
    }
}

#[cfg(test)]
mod tests {
    use crate::bios::fonts;
    use crate::bios::testing::{Machine, call, in_mode, shown};
    use crate::vga::font::{GLYPHS, SMALL_GLYPHS, squeezed};

    const BLACK: u32 = 0xFF00_0000;

    /// Sets a dot through function 0Ch.
    fn set_dot(machine: &mut Machine, x: u16, y: u16, color: u8) {
        call(machine, 0x0C00 | u16::from(color), 0, x, y);
    }

    /// Reads a dot through function 0Dh.
    fn dot(machine: &mut Machine, x: u16, y: u16) -> u8 {
        call(machine, 0x0D00, 0, x, y)[0] as u8
    }

    /// Puts the cursor of the first page at a row and column.
    fn go_to(machine: &mut Machine, row: u8, column: u8) {
        call(machine, 0x0200, 0, 0, u16::from_le_bytes([column, row]));
    }

    /// The character function 08h finds at a row and column.
    fn character_at(machine: &mut Machine, row: u8, column: u8) -> u8 {
        go_to(machine, row, column);
        call(machine, 0x0800, 0, 0, 0)[0] as u8
    }

    /// Checks that a character cell holds a shape in a color on
    /// black, by reading every dot of it.
    fn assert_cell(machine: &mut Machine, row: u16, column: u16, shape: &[u8], color: u8) {
        let height = shape.len() as u16;
        for (line, &bits) in (0..).zip(shape) {
            for across in 0..8 {
                let expected = if bits & 0x80 >> across != 0 { color } else { 0 };
                let found = dot(machine, column * 8 + across, row * height + line);
                assert_eq!(found, expected, "line {line}, dot {across}");
            }
        }
    }

    #[test]
    fn a_dot_in_four_colors_is_two_bits_on_the_odd_or_even_lines() {
        let mut machine = in_mode(0x04);

        set_dot(&mut machine, 5, 3, 2);

        // Line 3 is the second of the odd lines, and dot 5 is the
        // second of the four in the second byte.
        assert_eq!(machine.1.read_u8(0xBA000 + 80 + 1), 0x20);
        assert_eq!(dot(&mut machine, 5, 3), 2);
        assert_eq!(dot(&mut machine, 4, 3), 0);
        // On the screen every dot is two wide and two tall, and color
        // 2 of the mode's first colors is bright magenta.
        assert_eq!(shown(&mut machine, 10, 6), 0xFFFF_55FF);
        assert_eq!(shown(&mut machine, 11, 7), 0xFFFF_55FF);
        assert_eq!(shown(&mut machine, 12, 6), BLACK);
    }

    #[test]
    fn a_dot_in_two_colors_is_one_bit() {
        let mut machine = in_mode(0x06);

        set_dot(&mut machine, 9, 0, 1);
        set_dot(&mut machine, 9, 1, 1);

        assert_eq!(machine.1.read_u8(0xB8000 + 1), 0x40);
        assert_eq!(machine.1.read_u8(0xBA000 + 1), 0x40);
        assert_eq!(dot(&mut machine, 9, 1), 1);
        assert_eq!(dot(&mut machine, 8, 1), 0);
        assert_ne!(shown(&mut machine, 9, 2), BLACK);
        assert_eq!(shown(&mut machine, 10, 2), BLACK);
    }

    #[test]
    fn a_dot_in_sixteen_colors_is_a_bit_in_each_plane() {
        let mut machine = in_mode(0x0D);

        set_dot(&mut machine, 5, 3, 12);

        // Color 12 is planes 2 and 3. Line 3 starts 120 bytes in.
        let video = machine.1.video();
        assert_eq!(
            [0, 1, 2, 3].map(|plane| video.peek(plane, 120)),
            [0x00, 0x00, 0x04, 0x04]
        );
        assert_eq!(dot(&mut machine, 5, 3), 12);
        assert_eq!(shown(&mut machine, 10, 6), 0xFFFF_5555);
    }

    #[test]
    fn a_dot_leaves_the_seven_beside_it_alone() {
        let mut machine = in_mode(0x12);

        for x in 632..640 {
            set_dot(&mut machine, x, 479, 9);
        }
        set_dot(&mut machine, 635, 479, 6);
        set_dot(&mut machine, 636, 479, 0);

        let found: Vec<u8> = (632..640).map(|x| dot(&mut machine, x, 479)).collect();
        assert_eq!(found, [9, 9, 9, 6, 0, 9, 9, 9]);
        assert_eq!(shown(&mut machine, 639, 479), 0xFF55_55FF);
    }

    #[test]
    fn a_dot_in_256_colors_is_a_byte() {
        let mut machine = in_mode(0x13);

        set_dot(&mut machine, 319, 199, 0x28);

        // Dot 63,999 is in the last plane, at the last address.
        assert_eq!(machine.1.video().peek(3, 63_996), 0x28);
        assert_eq!(dot(&mut machine, 319, 199), 0x28);
        assert_eq!(shown(&mut machine, 639, 399), 0xFFFF_0000);
    }

    #[test]
    fn the_top_bit_of_a_color_combines_it_with_what_is_there() {
        for mode in [0x04, 0x06, 0x0D, 0x12] {
            let mut machine = in_mode(mode);
            set_dot(&mut machine, 20, 10, 0x01);

            // 1 and 3 make 2, or nothing where there is one bit.
            set_dot(&mut machine, 20, 10, 0x83);
            let expected = if mode == 0x06 { 0 } else { 2 };
            assert_eq!(dot(&mut machine, 20, 10), expected, "mode {mode:02X}");

            // And the same again undoes it.
            set_dot(&mut machine, 20, 10, 0x83);
            assert_eq!(dot(&mut machine, 20, 10), 1, "mode {mode:02X}");
        }
    }

    #[test]
    fn in_256_colors_the_top_bit_is_part_of_the_color() {
        let mut machine = in_mode(0x13);
        set_dot(&mut machine, 20, 10, 0x01);

        set_dot(&mut machine, 20, 10, 0x83);

        assert_eq!(dot(&mut machine, 20, 10), 0x83);
    }

    #[test]
    fn a_dot_off_the_screen_is_ignored_and_reads_as_black() {
        let mut machine = in_mode(0x13);
        let before = machine.1.clone();

        set_dot(&mut machine, 320, 0, 5);
        set_dot(&mut machine, 0, 200, 5);

        assert_eq!(machine.1, before);
        assert_eq!(dot(&mut machine, 320, 0), 0);
    }

    #[test]
    fn dots_in_a_text_mode_do_nothing() {
        let mut machine = in_mode(0x03);
        let before = machine.1.clone();

        set_dot(&mut machine, 0, 0, 5);
        let registers = call(&mut machine, 0x0D55, 0, 0, 0);

        assert_eq!(machine.1, before);
        assert_eq!(registers[0], 0x0D55);
    }

    #[test]
    fn a_dot_goes_to_the_page_asked_for() {
        let mut machine = in_mode(0x0D);

        // BH is the page, and a page of this mode is 2000h bytes.
        call(&mut machine, 0x0C0F, 0x0100, 0, 0);

        assert_eq!(machine.1.video().peek(0, 0x2000), 0x80);
        assert_eq!(machine.1.video().peek(0, 0), 0x00);
        assert_eq!(call(&mut machine, 0x0D00, 0x0100, 0, 0)[0] as u8, 15);
        assert_eq!(dot(&mut machine, 0, 0), 0);
    }

    #[test]
    fn a_character_is_drawn_from_the_font_of_the_modes_height() {
        // (mode, color, the shape of an 'A')
        let a = usize::from(b'A');
        let modes: [(u8, u8, Vec<u8>); 6] = [
            (0x04, 3, SMALL_GLYPHS[a].to_vec()),
            (0x06, 1, SMALL_GLYPHS[a].to_vec()),
            (0x0D, 9, SMALL_GLYPHS[a].to_vec()),
            (0x10, 14, squeezed(&GLYPHS[a]).to_vec()),
            (0x12, 15, GLYPHS[a].to_vec()),
            (0x13, 0x2A, SMALL_GLYPHS[a].to_vec()),
        ];
        for (mode, color, shape) in modes {
            let mut machine = in_mode(mode);
            go_to(&mut machine, 2, 3);

            call(&mut machine, 0x0941, u16::from(color), 1, 0);

            assert_cell(&mut machine, 2, 3, &shape, color);
            // Nothing is drawn in the cells beside it.
            assert_cell(&mut machine, 2, 2, &vec![0; shape.len()], color);
            assert_cell(&mut machine, 2, 4, &vec![0; shape.len()], color);
        }
    }

    #[test]
    fn a_character_shows_on_the_screen() {
        let mut machine = in_mode(0x13);

        call(&mut machine, 0x0941, 0x000C, 1, 0);

        // The top of the 'A' is two dots in the middle of the cell,
        // each drawn two wide and two tall.
        assert_eq!(SMALL_GLYPHS[usize::from(b'A')][0], 0x18);
        let row: Vec<u32> = (0..16).map(|x| shown(&mut machine, x, 0)).collect();
        for (x, &dot) in row.iter().enumerate() {
            let expected = if (6..10).contains(&x) {
                0xFFFF_5555
            } else {
                BLACK
            };
            assert_eq!(dot, expected, "dot {x}");
        }
    }

    #[test]
    fn a_character_covers_what_was_in_its_cell() {
        let mut machine = in_mode(0x12);
        call(&mut machine, 0x09DB, 0x000F, 1, 0);

        call(&mut machine, 0x0941, 0x0002, 1, 0);

        assert_cell(&mut machine, 0, 0, &GLYPHS[usize::from(b'A')], 2);
    }

    #[test]
    fn a_character_drawn_twice_with_the_top_bit_is_gone() {
        let mut machine = in_mode(0x12);
        call(&mut machine, 0x09DB, 0x0003, 1, 0);

        // Over a block of color 3, an 'A' in color 5 leaves color 6
        // where the letter is.
        call(&mut machine, 0x0941, 0x0085, 1, 0);
        assert_eq!(GLYPHS[usize::from(b'A')][2], 0x18);
        assert_eq!(dot(&mut machine, 3, 0), 3);
        assert_eq!(dot(&mut machine, 3, 2), 6);

        call(&mut machine, 0x0941, 0x0085, 1, 0);
        assert_cell(&mut machine, 0, 0, &[0xFF; 16], 3);
    }

    #[test]
    fn function_0a_takes_a_color_in_graphics() {
        let mut machine = in_mode(0x13);

        call(&mut machine, 0x0A41, 0x0021, 1, 0);

        assert_cell(&mut machine, 0, 0, &SMALL_GLYPHS[usize::from(b'A')], 0x21);
    }

    #[test]
    fn a_character_can_be_written_several_times_over() {
        let mut machine = in_mode(0x0D);
        go_to(&mut machine, 1, 38);

        call(&mut machine, 0x092A, 0x0007, 3, 0);

        // The third copy runs on to the next row.
        assert_eq!(character_at(&mut machine, 1, 38), b'*');
        assert_eq!(character_at(&mut machine, 1, 39), b'*');
        assert_eq!(character_at(&mut machine, 2, 0), b'*');
        assert_eq!(character_at(&mut machine, 2, 1), 0);
    }

    #[test]
    fn the_teletype_function_draws_in_the_color_in_bl_and_moves_along() {
        let mut machine = in_mode(0x13);

        for character in *b"Hi" {
            call(&mut machine, 0x0E00 | u16::from(character), 0x0004, 0, 0);
        }

        assert_cell(&mut machine, 0, 0, &SMALL_GLYPHS[usize::from(b'H')], 4);
        assert_cell(&mut machine, 0, 1, &SMALL_GLYPHS[usize::from(b'i')], 4);
        assert_eq!(call(&mut machine, 0x0300, 0, 0, 0)[3], 0x0002);
    }

    #[test]
    fn the_second_half_of_the_characters_comes_from_vector_1f_in_the_cga_modes() {
        let mut machine = in_mode(0x06);

        call(&mut machine, 0x09DB, 0x0001, 1, 0);
        assert_cell(&mut machine, 0, 0, &[0xFF; 8], 1);

        // A program's own shape for character 80h, kept at 2000:0000.
        let shape = [0x81, 0x42, 0x24, 0x18, 0x18, 0x24, 0x42, 0x81];
        machine.1.load(0x20000, &shape);
        fonts::set_vector(&mut machine.1, 0x1F, 0x2000, 0x0000);

        call(&mut machine, 0x0980, 0x0001, 1, 0);
        assert_cell(&mut machine, 0, 0, &shape, 1);
    }

    #[test]
    fn outside_the_cga_modes_every_character_comes_from_vector_43() {
        let mut machine = in_mode(0x13);
        // Pointing vector 1Fh somewhere else changes nothing here.
        fonts::set_vector(&mut machine.1, 0x1F, 0x2000, 0x0000);

        call(&mut machine, 0x09DB, 0x0001, 1, 0);

        assert_cell(&mut machine, 0, 0, &[0xFF; 8], 1);
    }

    #[test]
    fn a_character_is_read_back_by_its_shape() {
        for mode in [0x04, 0x06, 0x0D, 0x10, 0x12, 0x13] {
            let mut machine = in_mode(mode);
            go_to(&mut machine, 5, 7);
            call(&mut machine, 0x0951, 0x0003, 1, 0);

            assert_eq!(character_at(&mut machine, 5, 7), b'Q', "mode {mode:02X}");
            // An empty place matches the first character, whose
            // shape is empty too.
            assert_eq!(character_at(&mut machine, 5, 8), 0x00, "mode {mode:02X}");
        }
    }

    #[test]
    fn a_shape_that_is_no_character_reads_as_zero() {
        let mut machine = in_mode(0x13);
        call(&mut machine, 0x0951, 0x0003, 1, 0);
        set_dot(&mut machine, 0, 0, 3);

        assert_eq!(character_at(&mut machine, 0, 0), 0x00);
    }

    #[test]
    fn scrolling_up_moves_the_dots_and_fills_with_the_color_given() {
        let mut machine = in_mode(0x13);
        go_to(&mut machine, 1, 0);
        call(&mut machine, 0x0941, 0x0007, 1, 0);

        // Up one row, the whole screen, filling with color 5.
        call(&mut machine, 0x0601, 0x0500, 0x0000, 0x1827);

        assert_cell(&mut machine, 0, 0, &SMALL_GLYPHS[usize::from(b'A')], 7);
        assert_eq!(dot(&mut machine, 0, 8), 0);
        assert_eq!(dot(&mut machine, 0, 191), 0);
        for (x, y) in [(0, 192), (319, 192), (0, 199), (319, 199)] {
            assert_eq!(dot(&mut machine, x, y), 5, "dot {x}, {y}");
        }
    }

    #[test]
    fn scrolling_down_moves_the_dots_the_other_way() {
        let mut machine = in_mode(0x0D);
        call(&mut machine, 0x0941, 0x0007, 1, 0);

        call(&mut machine, 0x0702, 0x0000, 0x0000, 0x1827);

        assert_eq!(character_at(&mut machine, 0, 0), 0);
        assert_eq!(character_at(&mut machine, 2, 0), b'A');
    }

    #[test]
    fn a_scroll_keeps_to_its_window() {
        let mut machine = in_mode(0x04);
        for (row, column) in [(4, 4), (5, 5), (5, 9), (6, 5)] {
            go_to(&mut machine, row, column);
            call(&mut machine, 0x0958, 0x0003, 1, 0);
        }

        // Rows 4 to 6, columns 5 to 8, up one.
        call(&mut machine, 0x0601, 0x0000, 0x0405, 0x0608);

        assert_eq!(character_at(&mut machine, 4, 5), b'X');
        assert_eq!(character_at(&mut machine, 5, 5), b'X');
        assert_eq!(character_at(&mut machine, 6, 5), 0);
        // Outside the window nothing moved.
        assert_eq!(character_at(&mut machine, 4, 4), b'X');
        assert_eq!(character_at(&mut machine, 5, 9), b'X');
    }

    #[test]
    fn scrolling_no_rows_clears_the_window() {
        let mut machine = in_mode(0x12);
        call(&mut machine, 0x0941, 0x000F, 1, 0);

        call(&mut machine, 0x0600, 0x0100, 0x0000, 0x1D4F);

        for (x, y) in [(0, 0), (3, 4), (639, 479)] {
            assert_eq!(dot(&mut machine, x, y), 1, "dot {x}, {y}");
        }
    }

    #[test]
    fn the_teletype_function_scrolls_from_the_last_row_of_a_30_row_mode() {
        let mut machine = in_mode(0x12);
        go_to(&mut machine, 29, 0);
        call(&mut machine, 0x0E41, 0x000F, 0, 0);
        assert_eq!(dot(&mut machine, 3, 29 * 16 + 2), 15);

        // A line feed on the last row moves everything up one.
        call(&mut machine, 0x0E0A, 0x000F, 0, 0);

        assert_eq!(call(&mut machine, 0x0300, 0, 0, 0)[3], 0x1D01);
        assert_eq!(character_at(&mut machine, 28, 0), b'A');
        assert_eq!(character_at(&mut machine, 29, 0), 0);
    }

    #[test]
    fn a_program_can_supply_a_font_of_its_own() {
        let mut machine = in_mode(0x13);
        // A font whose every character is a checkerboard, four lines
        // tall, at 2000:0000.
        let font: Vec<u8> = [0xAA, 0x55].iter().copied().cycle().take(256 * 4).collect();
        machine.1.load(0x20000, &font);
        machine.0.regs.set_seg(crate::cpu::SegReg::ES, 0x2000);
        machine.0.regs.set16(crate::cpu::Reg16::BP, 0x0000);
        // Function 1121h: the font, four lines to a character, and
        // fifty rows of them.
        call(&mut machine, 0x1121, 0x0000, 4, 50);

        go_to(&mut machine, 49, 0);
        call(&mut machine, 0x0941, 0x0009, 1, 0);

        assert_cell(&mut machine, 49, 0, &[0xAA, 0x55, 0xAA, 0x55], 9);
    }
}
