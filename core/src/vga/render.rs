//! Drawing the picture.
//!
//! In text mode, video memory holds two bytes for every place on the
//! screen: the character to show, and an attribute that gives its
//! colors. The adapter turns each pair into a cell of dots, nine across
//! and sixteen down, using the shapes in its font. Eighty cells by
//! twenty-five makes a picture of 720 dots by 400 lines.
//!
//! A color takes three steps to get from the attribute to the screen.
//! The attribute's two halves are each a number from 0 to 15. The
//! attribute controller's palette turns that into a number from 0 to
//! 255, and the color table turns that into red, green and blue.
//!
//! The picture is drawn all at once, when a frame is finished, from
//! what memory and the registers hold at that moment. A real adapter
//! draws as the beam moves, so a program that changes a register
//! halfway down the screen gets two different halves. Here it would
//! not.
//!
//! This follows the FreeVGA Project's "VGA Text Mode Operation",
//! "Manipulating the Text-mode Cursor" and "Attribute Controller
//! Registers" pages, which document the hardware of IBM's Video
//! Graphics Array. On one point those pages have it backwards, and
//! this follows IBM's Technical Reference for the VGA instead: the
//! line graphics bit, when set, is what joins the box-drawing
//! characters up.

use super::Vga;
use super::font::{GLYPH_HEIGHT, GLYPHS};
use crate::memory::Memory;

/// The width of the picture in dots.
pub const WIDTH: usize = COLUMNS * CELL_WIDTH;

/// The height of the picture in lines.
pub const HEIGHT: usize = ROWS * GLYPH_HEIGHT;

/// How many characters fit across the screen, and how many rows of
/// them fit down it.
const COLUMNS: usize = 80;
const ROWS: usize = 25;

/// How many dots wide a character's cell is. The font's shapes are
/// eight wide, and the ninth dot keeps neighbors apart.
const CELL_WIDTH: usize = 9;

/// Where the color text modes' video memory starts.
const TEXT_MEMORY: u32 = 0xB8000;

/// How many characters that memory holds, as a mask: 32 KB at two bytes
/// to a character. Counting past the end comes back to the start.
const TEXT_MEMORY_MASK: usize = 0x3FFF;

/// A dot with no red, green or blue, but fully opaque.
const BLACK: u32 = 0xFF00_0000;

/// The CRT controller's registers that this reads.
const CRTC_CURSOR_START: usize = 0x0A;
const CRTC_CURSOR_END: usize = 0x0B;
const CRTC_START_ADDRESS_HIGH: usize = 0x0C;
const CRTC_START_ADDRESS_LOW: usize = 0x0D;
const CRTC_CURSOR_LOCATION_HIGH: usize = 0x0E;
const CRTC_CURSOR_LOCATION_LOW: usize = 0x0F;

/// The bit of the cursor start register that turns the cursor off, and
/// the bits of it and of the cursor end register that hold a line.
const CURSOR_DISABLED: u8 = 0x20;
const CURSOR_LINE_MASK: u8 = 0x1F;

/// The attribute controller's registers that this reads, after its
/// sixteen palette registers.
const ATTRIBUTE_MODE_CONTROL: usize = 0x10;
const ATTRIBUTE_COLOR_SELECT: usize = 0x14;

/// The bit of the mode control register that makes the ninth dot of a
/// box-drawing character repeat the eighth.
const MODE_LINE_GRAPHICS: u8 = 0x04;

/// The bit of the mode control register that makes the top bit of an
/// attribute mean blinking. Without it that bit makes the background
/// bright.
const MODE_BLINK: u8 = 0x08;

/// The bit of the mode control register that takes two bits of every
/// color number from the color select register, not from the palette.
const MODE_PALETTE_BITS_5_4: u8 = 0x80;

/// The top bit of an attribute: blinking, or a bright background.
const ATTRIBUTE_BLINK: u8 = 0x80;

/// The characters whose ninth dot can repeat their eighth, so that
/// horizontal lines join from one cell to the next.
const LINE_GRAPHICS: std::ops::RangeInclusive<u8> = 0xC0..=0xDF;

/// How many frames the cursor is shown for, and then hidden for.
const CURSOR_BLINK_FRAMES: u64 = 16;

/// How many frames a blinking character is shown for, and then hidden
/// for.
const CHARACTER_BLINK_FRAMES: u64 = 32;

/// The picture the adapter has drawn: [`WIDTH`] by [`HEIGHT`] dots, row
/// after row from the top left.
///
/// Each dot is a `u32` holding `0xAARRGGBB`, with the alpha always
/// `FFh`. In memory on a little-endian machine that is a blue byte, a
/// green, a red and an alpha, the layout usually called BGRA.
///
/// The one exception is before the first frame has been drawn, when
/// every dot is zero. Zeroed memory costs next to nothing to ask for,
/// and a machine is made far more often than its picture is looked at:
/// the processor's tests make thousands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Picture(Vec<u32>);

impl Default for Picture {
    /// A picture with nothing drawn in it yet.
    fn default() -> Self {
        Self(vec![0; WIDTH * HEIGHT])
    }
}

impl Picture {
    pub(super) fn dots(&self) -> &[u32] {
        &self.0
    }
}

impl Vga {
    /// Draws the picture from the text in video memory.
    ///
    /// The emulator calls this each time a frame is finished.
    pub fn render(&mut self, mem: &Memory) {
        let colors = self.colors();
        let mode = self.attribute.values[ATTRIBUTE_MODE_CONTROL];
        let blink = mode & MODE_BLINK != 0;
        let line_graphics = mode & MODE_LINE_GRAPHICS != 0;
        let blinked_out = (self.frames / CHARACTER_BLINK_FRAMES) % 2 == 1;
        let cursor = self.cursor();

        let start = usize::from(u16::from_be_bytes([
            self.crtc.values[CRTC_START_ADDRESS_HIGH],
            self.crtc.values[CRTC_START_ADDRESS_LOW],
        ]));

        for row in 0..ROWS {
            for column in 0..COLUMNS {
                let place = (start + row * COLUMNS + column) & TEXT_MEMORY_MASK;
                let address = TEXT_MEMORY + (place as u32) * 2;
                let character = mem.read_u8(address);
                let attribute = mem.read_u8(address + 1);

                let mut foreground = attribute & 0x0F;
                let mut background = attribute >> 4;
                if blink {
                    background &= 0x07;
                    if attribute & ATTRIBUTE_BLINK != 0 && blinked_out {
                        foreground = background;
                    }
                }
                let foreground = colors[foreground as usize];
                let background = colors[background as usize];

                let glyph = &GLYPHS[character as usize];
                let joins = line_graphics && LINE_GRAPHICS.contains(&character);
                let cursor_lines = match &cursor {
                    Some((at, lines)) if *at == place => lines.clone(),
                    _ => 0..0,
                };

                for (line, &shape) in glyph.iter().enumerate() {
                    // Nine dots: the shape's eight, then a ninth that
                    // is background unless this character joins up.
                    let mut dots = u16::from(shape) << 1;
                    if joins {
                        dots |= u16::from(shape & 1);
                    }
                    // The cursor is a solid bar across the whole cell.
                    if cursor_lines.contains(&line) {
                        dots = 0x1FF;
                    }

                    let left = (row * GLYPH_HEIGHT + line) * WIDTH + column * CELL_WIDTH;
                    for (across, dot) in self.picture.0[left..left + CELL_WIDTH]
                        .iter_mut()
                        .enumerate()
                    {
                        let lit = dots & (0x100 >> across) != 0;
                        *dot = if lit { foreground } else { background };
                    }
                }
            }
        }
    }

    /// The picture as it was last drawn. See [`WIDTH`] and [`HEIGHT`]
    /// for its size.
    ///
    /// Each dot is a `u32` holding `0xAARRGGBB`, row after row from the
    /// top left. The alpha is always `FFh`, except that before the
    /// first frame has been drawn every dot is zero.
    pub fn framebuffer(&self) -> &[u32] {
        self.picture.dots()
    }

    /// The sixteen colors an attribute can name, as dots.
    fn colors(&self) -> [u32; 16] {
        let mode = self.attribute.values[ATTRIBUTE_MODE_CONTROL];
        let select = self.attribute.values[ATTRIBUTE_COLOR_SELECT];

        std::array::from_fn(|number| {
            // The palette gives six bits of the color number. The top
            // two always come from the color select register, and the
            // next two can be made to.
            let palette = self.attribute.values[number];
            let low = if mode & MODE_PALETTE_BITS_5_4 != 0 {
                (palette & 0x0F) | ((select & 0x03) << 4)
            } else {
                palette
            };
            let [red, green, blue] = self.dac.color(low | ((select & 0x0C) << 4));
            BLACK | widen(red) << 16 | widen(green) << 8 | widen(blue)
        })
    }

    /// Where the cursor is, counted in characters from the start of
    /// video memory, and which lines of its cell it covers. `None` when
    /// there is no cursor to draw.
    fn cursor(&self) -> Option<(usize, std::ops::Range<usize>)> {
        let start = self.crtc.values[CRTC_CURSOR_START];
        let first = usize::from(start & CURSOR_LINE_MASK);
        let last = usize::from(self.crtc.values[CRTC_CURSOR_END] & CURSOR_LINE_MASK);

        // A cursor that ends above where it starts is not drawn at all.
        let hidden = start & CURSOR_DISABLED != 0
            || first > last
            || (self.frames / CURSOR_BLINK_FRAMES) % 2 == 1;
        if hidden {
            return None;
        }

        let place = usize::from(u16::from_be_bytes([
            self.crtc.values[CRTC_CURSOR_LOCATION_HIGH],
            self.crtc.values[CRTC_CURSOR_LOCATION_LOW],
        ]));
        Some((place, first..last + 1))
    }
}

/// Stretches a six-bit amount of red, green or blue to eight bits, so
/// that the most there can be of six bits is the most there can be of
/// eight.
fn widen(amount: u8) -> u32 {
    u32::from(amount << 2 | amount >> 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLUE: u32 = 0xFF00_00AA;
    const GRAY: u32 = 0xFFAA_AAAA;
    const WHITE: u32 = 0xFFFF_FFFF;
    const DARK_GRAY: u32 = 0xFF55_5555;

    /// Writes one of the attribute controller's registers.
    fn write_attribute(vga: &mut Vga, number: u8, value: u8) {
        vga.read(0x3DA);
        vga.write(0x3C0, number);
        vga.write(0x3C0, value);
    }

    /// Writes one of the CRT controller's registers.
    fn write_crtc(vga: &mut Vga, number: u8, value: u8) {
        vga.write(0x3D4, number);
        vga.write(0x3D5, value);
    }

    /// A VGA with its colors set up the plain way: color number n of
    /// the sixteen is the nth entry of the color table, and the table
    /// holds the PC's sixteen text colors. Blinking and line graphics
    /// are on, as the BIOS sets them, and the cursor is off.
    fn vga() -> Vga {
        let mut vga = Vga::new();
        vga.write(0x3C2, 0x01);
        vga.write(0x3C6, 0xFF);
        vga.write(0x3C8, 0x00);
        for number in 0..16u8 {
            // One bit each for blue, green and red, and one that
            // brightens all three.
            let bright = if number & 8 != 0 { 0x15 } else { 0x00 };
            for bit in [4, 2, 1] {
                let on = if number & bit != 0 { 0x2A } else { 0x00 };
                vga.write(0x3C9, on + bright);
            }
            write_attribute(&mut vga, number, number);
        }
        write_attribute(&mut vga, 0x10, 0x0C);
        write_crtc(&mut vga, 0x0A, 0x20);
        vga
    }

    /// Puts a character and its attribute at a row and column of the
    /// screen.
    fn put(mem: &mut Memory, row: usize, column: usize, character: u8, attribute: u8) {
        let address = 0xB8000 + ((row * 80 + column) * 2) as u32;
        mem.write_u8(address, character);
        mem.write_u8(address + 1, attribute);
    }

    /// The dots of one line of one cell.
    fn cell_line(vga: &Vga, row: usize, column: usize, line: usize) -> &[u32] {
        let left = (row * 16 + line) * WIDTH + column * 9;
        &vga.framebuffer()[left..left + 9]
    }

    /// One line of a cell as a string: `#` for a dot in the given
    /// color and `.` for anything else.
    fn drawn(vga: &Vga, row: usize, column: usize, line: usize, color: u32) -> String {
        cell_line(vga, row, column, line)
            .iter()
            .map(|&dot| if dot == color { '#' } else { '.' })
            .collect()
    }

    #[test]
    fn the_picture_is_720_dots_by_400_lines_and_starts_out_all_zero() {
        let vga = Vga::new();

        assert_eq!((WIDTH, HEIGHT), (720, 400));
        assert_eq!(vga.framebuffer().len(), 720 * 400);
        assert!(vga.framebuffer().iter().all(|&dot| dot == 0));
    }

    #[test]
    fn a_character_is_drawn_in_its_foreground_on_its_background() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // A gray A on blue.
        put(&mut mem, 0, 0, b'A', 0x17);

        vga.render(&mem);

        // The top of the A, and its crossbar.
        assert_eq!(drawn(&vga, 0, 0, 2, GRAY), "...##....");
        assert_eq!(drawn(&vga, 0, 0, 7, GRAY), ".######..");
        assert_eq!(drawn(&vga, 0, 0, 7, BLUE), "#......##");
        // The lines above and below the letter are all background.
        assert_eq!(drawn(&vga, 0, 0, 0, BLUE), "#########");
        assert_eq!(drawn(&vga, 0, 0, 15, BLUE), "#########");
    }

    #[test]
    fn each_character_is_drawn_in_its_own_cell() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 1, 0xDB, 0x07);
        put(&mut mem, 1, 0, 0xDB, 0x0F);
        put(&mut mem, 24, 79, 0xDB, 0x01);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 0, GRAY), ".........");
        assert_eq!(drawn(&vga, 0, 1, 0, GRAY), "#########");
        assert_eq!(drawn(&vga, 0, 2, 0, GRAY), ".........");
        assert_eq!(drawn(&vga, 1, 0, 0, WHITE), "#########");
        assert_eq!(drawn(&vga, 24, 79, 15, BLUE), "#########");
        // The last dot of the picture is the last dot of the last cell.
        assert_eq!(vga.framebuffer()[720 * 400 - 1], BLUE);
    }

    #[test]
    fn the_ninth_dot_is_background_for_most_characters() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // The characters on either side of the box-drawing ones: a
        // vertical line with a branch, and the first Greek letter.
        put(&mut mem, 0, 0, 0xBF, 0x07);
        put(&mut mem, 0, 1, 0xE0, 0x07);

        vga.render(&mem);

        for line in 0..16 {
            assert_eq!(&drawn(&vga, 0, 0, line, GRAY)[8..], ".");
            assert_eq!(&drawn(&vga, 0, 1, line, GRAY)[8..], ".");
        }
    }

    #[test]
    fn the_ninth_dot_of_a_box_drawing_character_repeats_the_eighth() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // A horizontal line, and a corner that stops short of the edge.
        put(&mut mem, 0, 0, 0xC4, 0x07);
        put(&mut mem, 0, 1, 0xBF, 0x07);
        put(&mut mem, 0, 2, 0xDF, 0x07);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 7, GRAY), "#########");
        assert_eq!(drawn(&vga, 0, 0, 6, GRAY), ".........");
        // BFh is just below the range, so it does not reach across.
        assert_eq!(&drawn(&vga, 0, 1, 7, GRAY)[8..], ".");
        assert_eq!(drawn(&vga, 0, 2, 0, GRAY), "#########");
    }

    #[test]
    fn without_line_graphics_the_ninth_dot_is_always_background() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, 0xC4, 0x07);
        write_attribute(&mut vga, 0x10, 0x08);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 7, GRAY), "########.");
    }

    #[test]
    fn the_top_bit_of_an_attribute_makes_a_character_blink() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // A blinking white block on blue.
        put(&mut mem, 0, 0, 0xDB, 0x9F);

        vga.render(&mem);
        assert_eq!(drawn(&vga, 0, 0, 0, WHITE), "#########");

        // Shown for 32 frames, then gone for 32.
        vga.frames = 31;
        vga.render(&mem);
        assert_eq!(drawn(&vga, 0, 0, 0, WHITE), "#########");

        vga.frames = 32;
        vga.render(&mem);
        assert_eq!(drawn(&vga, 0, 0, 0, BLUE), "#########");

        vga.frames = 64;
        vga.render(&mem);
        assert_eq!(drawn(&vga, 0, 0, 0, WHITE), "#########");
    }

    #[test]
    fn with_blinking_off_the_top_bit_makes_the_background_bright() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, b' ', 0x8F);
        write_attribute(&mut vga, 0x10, 0x04);
        vga.frames = 32;

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 0, DARK_GRAY), "#########");
    }

    #[test]
    fn a_color_goes_through_the_palette_and_then_the_color_table() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, 0xDB, 0x06);
        // Point color 6 at entry 14h of the table, as the BIOS does to
        // make brown, and put a color there.
        write_attribute(&mut vga, 0x06, 0x14);
        vga.write(0x3C8, 0x14);
        vga.write(0x3C9, 0x2A);
        vga.write(0x3C9, 0x15);
        vga.write(0x3C9, 0x00);

        vga.render(&mem);

        assert_eq!(cell_line(&vga, 0, 0, 0)[0], 0xFFAA_5500);
    }

    #[test]
    fn the_color_select_register_gives_the_top_bits_of_a_color_number() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, 0xDB, 0x01);
        // Entry 41h and entry 71h of the table.
        for (entry, red) in [(0x41, 0x3F), (0x71, 0x10)] {
            vga.write(0x3C8, entry);
            vga.write(0x3C9, red);
            vga.write(0x3C9, 0x00);
            vga.write(0x3C9, 0x00);
        }

        // The top two bits always come from the color select register.
        write_attribute(&mut vga, 0x14, 0x07);
        vga.render(&mem);
        assert_eq!(cell_line(&vga, 0, 0, 0)[0], 0xFFFF_0000);

        // The next two come from it only when the mode says so.
        write_attribute(&mut vga, 0x10, 0x8C);
        vga.render(&mem);
        assert_eq!(cell_line(&vga, 0, 0, 0)[0], 0xFF41_0000);
    }

    #[test]
    fn six_bits_of_color_are_stretched_to_eight() {
        assert_eq!(widen(0x00), 0x00);
        assert_eq!(widen(0x15), 0x55);
        assert_eq!(widen(0x2A), 0xAA);
        assert_eq!(widen(0x3F), 0xFF);
    }

    #[test]
    fn the_cursor_is_a_bar_in_the_foreground_color() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 1, 2, b' ', 0x17);
        // Lines 13 and 14, at row 1, column 2.
        write_crtc(&mut vga, 0x0A, 13);
        write_crtc(&mut vga, 0x0B, 14);
        write_crtc(&mut vga, 0x0E, 0x00);
        write_crtc(&mut vga, 0x0F, 82);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 1, 2, 12, GRAY), ".........");
        assert_eq!(drawn(&vga, 1, 2, 13, GRAY), "#########");
        assert_eq!(drawn(&vga, 1, 2, 14, GRAY), "#########");
        assert_eq!(drawn(&vga, 1, 2, 15, GRAY), ".........");
        // And nowhere else.
        assert_eq!(drawn(&vga, 1, 1, 13, BLUE), ".........");
    }

    #[test]
    fn the_cursor_blinks_twice_as_fast_as_characters_do() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, b' ', 0x07);
        write_crtc(&mut vga, 0x0A, 13);
        write_crtc(&mut vga, 0x0B, 14);

        vga.frames = 15;
        vga.render(&mem);
        assert_eq!(drawn(&vga, 0, 0, 13, GRAY), "#########");

        vga.frames = 16;
        vga.render(&mem);
        assert_eq!(drawn(&vga, 0, 0, 13, GRAY), ".........");

        vga.frames = 32;
        vga.render(&mem);
        assert_eq!(drawn(&vga, 0, 0, 13, GRAY), "#########");
    }

    #[test]
    fn the_cursor_can_be_turned_off() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, b' ', 0x07);
        write_crtc(&mut vga, 0x0A, 0x20 | 13);
        write_crtc(&mut vga, 0x0B, 14);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 13, GRAY), ".........");
    }

    #[test]
    fn a_cursor_that_ends_above_where_it_starts_is_not_drawn() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, b' ', 0x07);
        write_crtc(&mut vga, 0x0A, 14);
        write_crtc(&mut vga, 0x0B, 13);

        vga.render(&mem);

        for line in 0..16 {
            assert_eq!(drawn(&vga, 0, 0, line, GRAY), ".........");
        }
    }

    #[test]
    fn a_cursor_can_fill_its_whole_cell() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, b' ', 0x07);
        write_crtc(&mut vga, 0x0A, 0);
        write_crtc(&mut vga, 0x0B, 31);

        vga.render(&mem);

        for line in 0..16 {
            assert_eq!(drawn(&vga, 0, 0, line, GRAY), "#########");
        }
    }

    #[test]
    fn the_start_address_says_which_character_is_at_the_top_left() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // The second page of text starts 2,000 characters in.
        mem.write_u8(0xB8000 + 4000, 0xDB);
        mem.write_u8(0xB8000 + 4001, 0x07);
        mem.write_u8(0xB8000 + 4003, 0x07);
        write_crtc(&mut vga, 0x0C, 0x07);
        write_crtc(&mut vga, 0x0D, 0xD0);
        // The cursor's place is counted from the start of memory too.
        write_crtc(&mut vga, 0x0A, 13);
        write_crtc(&mut vga, 0x0B, 14);
        write_crtc(&mut vga, 0x0E, 0x07);
        write_crtc(&mut vga, 0x0F, 0xD1);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 0, GRAY), "#########");
        assert_eq!(drawn(&vga, 0, 1, 13, GRAY), "#########");
    }

    #[test]
    fn text_past_the_end_of_video_memory_comes_from_its_start() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // The last character of the 32 KB, and the first.
        mem.write_u8(0xBFFFE, 0xDB);
        mem.write_u8(0xBFFFF, 0x07);
        mem.write_u8(0xB8000, 0xDB);
        mem.write_u8(0xB8001, 0x0F);
        write_crtc(&mut vga, 0x0C, 0x3F);
        write_crtc(&mut vga, 0x0D, 0xFF);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 0, GRAY), "#########");
        assert_eq!(drawn(&vga, 0, 1, 0, WHITE), "#########");
    }

    #[test]
    fn with_no_registers_set_the_picture_is_black() {
        let mut vga = Vga::new();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, 0xDB, 0x0F);

        vga.render(&mem);

        assert!(vga.framebuffer().iter().all(|&dot| dot == 0xFF00_0000));
    }
}
