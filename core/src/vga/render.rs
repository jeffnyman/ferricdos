//! Drawing the picture.
//!
//! The picture is whatever the adapter would send down the cable to
//! the monitor: so many dots across and so many lines down, as the
//! registers have it. It is not always the size a program thinks of.
//! A program in the 320 by 200 mode is sending 640 dots by 400 lines,
//! with every dot of its own drawn twice across and twice down,
//! because that is how the VGA makes that mode fit a monitor that
//! wants 400 lines. Stretching the result to the shape of a screen,
//! four units wide by three high, is left to whoever shows it.
//!
//! **The size.** The CRT controller counts in characters across and
//! in lines down, and two of its registers say where the picture
//! ends: Horizontal Display End and Vertical Display End, the second
//! with its two top bits in the Overflow register. The sequencer's
//! Clocking Mode register says whether a character is eight dots wide
//! or nine, and whether the dot clock is halved, which makes every
//! dot twice as wide. Before any of these are set there is no size to
//! speak of, and the picture is the 720 by 400 of the usual text
//! mode, all black.
//!
//! **Text.** Video memory holds two bytes for every place on the
//! screen: the character to show, and an attribute that gives its
//! colors. The adapter turns each pair into a cell of dots using the
//! shapes in its font. A cell is as many lines high as the Maximum
//! Scan Line register says. Eighty cells of nine dots by twenty-five
//! of sixteen lines makes 720 by 400.
//!
//! A text color takes three steps to get from the attribute to the
//! screen. The attribute's two halves are each a number from 0 to 15.
//! The attribute controller's palette turns that into a number from 0
//! to 255, and the color table turns that into red, green and blue.
//!
//! **256 colors.** In the mode the graphics controller calls 256-color
//! shift mode, a dot of the program's is one byte, and that byte goes
//! straight to the color table. The bytes are in the four planes in
//! turn: the first dot of a row in the first plane, the second in the
//! second, and after the fourth the next byte of each. A dot takes
//! two ticks of the dot clock to send, so it is two dots wide in the
//! picture, and the Maximum Scan Line register has each row sent
//! twice.
//!
//! Which bytes of the planes a row starts at is the CRT controller's
//! business. It counts up from the Start Address, a row at a time by
//! twice the Offset register, and then the count is used as it is, or
//! doubled, or multiplied by four (byte, word and doubleword mode).
//! The BIOS's mode 13h uses doubleword mode, which goes with the
//! chain-4 arrangement in [`planes`](super::planes), where each plane
//! uses one byte in four. A program that turns both off has "Mode X",
//! and the same drawing code serves.
//!
//! **Sixteen colors.** In the EGA's modes a dot is four bits, one in
//! each plane, and a byte of each plane is eight dots with the
//! leftmost in the top bit. The four bits make a number from 0 to 15,
//! the Color Plane Enable register can switch any of the four off,
//! and then the number goes through the palette and the color table
//! as a text color does. The modes with two colors are these with
//! one plane in use.
//!
//! **The CGA's modes.** The older adapter had 16 KB of memory at
//! `B8000h` and two graphics modes: 640 dots across in two colors,
//! and 320 in four with two bits to a dot. Its memory held the even
//! lines of the picture in its first half and the odd lines in its
//! second. The VGA shows the same memory the same way, with three
//! pieces of its own machinery:
//!
//! - The CRT controller's Mode Control register can swap the address
//!   bit worth 2000h for the lowest bit of the line number, which
//!   sends every other line to the second half of memory.
//! - With odd and even addresses chained, a byte at an even address
//!   is in the first plane and the next byte is in the second.
//! - In the graphics controller's *shift interleave* mode, dots are
//!   two bits each, taken four from the first plane's byte and then
//!   four from the second's.
//!
//! Each of those is done here as the registers ask for it, with one
//! shortcut. While video memory is mapped at `B8000h` it is ordinary
//! memory in this machine and not the planes (see
//! [`planes`](super::planes)), so in those modes the bytes are read
//! from there, as the first plane or as the first two.
//!
//! The picture is drawn all at once, when a frame is finished, from
//! what memory and the registers hold at that moment. A real adapter
//! draws as the beam moves, so a program that changes a register
//! halfway down the screen gets two different halves. Here it would
//! not.
//!
//! This follows the FreeVGA Project's "VGA Text Mode Operation",
//! "Manipulating the Text-mode Cursor", "CRT Controller Registers",
//! "Sequencer Registers", "Graphics Controller Registers" and
//! "Attribute Controller Registers" pages, which document the
//! hardware of IBM's Video Graphics Array. On one point those pages
//! have it backwards, and this follows IBM's Technical Reference for
//! the VGA instead: the line graphics bit, when set, is what joins
//! the box-drawing characters up.
//!
//! **Panning.** The Start Address moves the picture eight dots at a
//! time, which is a jerk and not a scroll. The attribute controller's
//! Horizontal Pixel Panning register covers the steps in between: it
//! holds a number of ticks of the dot clock, 0 to 7, and the picture
//! is sent that much further along, so that it sits that many dots to
//! the left. A game that scrolls smoothly counts this register up to
//! 7 and then moves the Start Address on by one and goes back to 0.
//! In the 256-color modes a dot takes two ticks, so the values that
//! move the picture by whole dots are 0, 2, 4 and 6.
//!
//! The register is read when the frame is drawn, with the Start
//! Address. A real adapter takes a new value from the next line on,
//! so a program that changes it partway down the screen would split
//! the picture there, and this would not show that.
//!
//! Left out: the Line Compare register, which splits the screen in
//! two; panning in text modes, where the numbers mean something else
//! when characters are nine dots wide; and the Preset Row Scan
//! register, which does for rows of text what panning does for
//! columns.

use super::Vga;
use super::font::GLYPHS;
use crate::memory::Memory;

/// The size of the picture before the registers say anything: that of
/// 80 columns by 25 rows of text.
const DEFAULT_WIDTH: usize = 720;
const DEFAULT_HEIGHT: usize = 400;

/// How much of video memory text can be in, counted in characters, as
/// a mask: 32 KB at two bytes to a character. Counting past the end
/// comes back to the start.
const TEXT_MEMORY_MASK: usize = 0x3FFF;

/// How much memory a plane has, as a mask.
const PLANE_MASK: usize = 0xFFFF;

/// A dot with no red, green or blue, but fully opaque.
const BLACK: u32 = 0xFF00_0000;

/// The sequencer's Clocking Mode register, and its bits that say a
/// character is eight dots wide and not nine, and that the dot clock
/// is halved.
const SEQUENCER_CLOCKING_MODE: usize = 0x01;
const CLOCKING_8_DOTS: u8 = 0x01;
const CLOCKING_HALF_DOT_CLOCK: u8 = 0x08;

/// The graphics controller's Mode register, with its bits for dots
/// of two bits and for 256 colors.
const GRAPHICS_MODE: usize = 0x05;
const MODE_SHIFT_INTERLEAVE: u8 = 0x20;
const MODE_256_COLORS: u8 = 0x40;

/// The graphics controller's Miscellaneous register, with its bits
/// for graphics and for chaining odd addresses to even. The two bits
/// above those say where video memory appears.
const GRAPHICS_MISCELLANEOUS: usize = 0x06;
const MISCELLANEOUS_GRAPHICS: u8 = 0x01;
const MISCELLANEOUS_CHAIN_ODD_EVEN: u8 = 0x02;

/// How much memory there is at `B0000h` or `B8000h`, as a mask.
const SMALL_WINDOW_MASK: usize = 0x7FFF;

/// The CRT controller's registers that this reads.
const CRTC_HORIZONTAL_DISPLAY_END: usize = 0x01;
const CRTC_OVERFLOW: usize = 0x07;
const CRTC_MAXIMUM_SCAN_LINE: usize = 0x09;
const CRTC_CURSOR_START: usize = 0x0A;
const CRTC_CURSOR_END: usize = 0x0B;
const CRTC_START_ADDRESS_HIGH: usize = 0x0C;
const CRTC_START_ADDRESS_LOW: usize = 0x0D;
const CRTC_CURSOR_LOCATION_HIGH: usize = 0x0E;
const CRTC_CURSOR_LOCATION_LOW: usize = 0x0F;
const CRTC_VERTICAL_DISPLAY_END: usize = 0x12;
const CRTC_OFFSET: usize = 0x13;
const CRTC_UNDERLINE_LOCATION: usize = 0x14;
const CRTC_MODE_CONTROL: usize = 0x17;

/// The bits of the Overflow register that are bits 8 and 9 of the
/// Vertical Display End.
const OVERFLOW_DISPLAY_END_8: u8 = 0x02;
const OVERFLOW_DISPLAY_END_9: u8 = 0x40;

/// In the Maximum Scan Line register: the bits that hold the number
/// of the last line of a row, and the bit that has every line sent
/// twice.
const SCAN_LINE_MASK: u8 = 0x1F;
const SCAN_DOUBLING: u8 = 0x80;

/// In the Underline Location register: the count is multiplied by
/// four to make an address. In the Mode Control register: the count
/// is used as it is. With neither, it is doubled.
const DOUBLEWORD_MODE: u8 = 0x40;
const BYTE_MODE: u8 = 0x40;

/// In the Mode Control register: when these are off, the address bits
/// worth 2000h and 4000h come from the two lowest bits of the number
/// of the line within its row.
const ADDRESS_13_FROM_COUNT: u8 = 0x01;
const ADDRESS_14_FROM_COUNT: u8 = 0x02;

/// The bit of the cursor start register that turns the cursor off, and
/// the bits of it and of the cursor end register that hold a line.
const CURSOR_DISABLED: u8 = 0x20;
const CURSOR_LINE_MASK: u8 = 0x1F;

/// The attribute controller's registers that this reads, after its
/// sixteen palette registers.
const ATTRIBUTE_MODE_CONTROL: usize = 0x10;
const ATTRIBUTE_COLOR_PLANE_ENABLE: usize = 0x12;
const ATTRIBUTE_PIXEL_PANNING: usize = 0x13;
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

/// The bits of the Horizontal Pixel Panning register that count
/// ticks of the dot clock when a step of the count is eight dots.
const PANNING_MASK: u8 = 0x07;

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

/// The picture the adapter has drawn: so many dots by so many lines,
/// row after row from the top left.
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
pub(super) struct Picture {
    dots: Vec<u32>,
    width: usize,
    height: usize,
}

impl Default for Picture {
    /// A picture with nothing drawn in it yet.
    fn default() -> Self {
        Self {
            dots: vec![0; DEFAULT_WIDTH * DEFAULT_HEIGHT],
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        }
    }
}

impl Picture {
    /// Makes the picture a size, if it is not that size already. A
    /// picture that changes size starts again all black.
    fn resize(&mut self, width: usize, height: usize) {
        if (self.width, self.height) != (width, height) {
            self.dots = vec![BLACK; width * height];
            self.width = width;
            self.height = height;
        }
    }
}

/// How the dots the adapter sends are laid out: the size of the
/// picture, and how the lines and dots of it repeat.
struct Raster {
    width: usize,
    height: usize,
    /// How many dots wide a character is, before any stretching:
    /// eight or nine.
    cell_width: usize,
    /// How many times each dot is sent: twice with the dot clock
    /// halved.
    stretch: usize,
    /// How many lines of the picture make a row of text, or a row of
    /// a program's dots in graphics.
    row_lines: usize,
    /// How many times each of those lines is sent.
    line_repeat: usize,
}

impl Vga {
    /// Draws the picture from what is in video memory.
    ///
    /// The emulator calls this each time a frame is finished.
    pub fn render(&mut self, mem: &Memory) {
        let raster = self.raster();
        self.picture.resize(raster.width, raster.height);

        let graphics = self.graphics.values[GRAPHICS_MISCELLANEOUS] & MISCELLANEOUS_GRAPHICS != 0;
        let colors_256 = self.graphics.values[GRAPHICS_MODE] & MODE_256_COLORS != 0;
        match (graphics, colors_256) {
            (false, _) => self.draw_text(mem, &raster),
            (true, true) => self.draw_256_colors(mem, &raster),
            (true, false) => self.draw_16_colors(mem, &raster),
        }
    }

    /// The picture as it was last drawn, [`frame_size`](Self::frame_size)
    /// dots.
    ///
    /// Each dot is a `u32` holding `0xAARRGGBB`, row after row from the
    /// top left. The alpha is always `FFh`, except that before the
    /// first frame has been drawn every dot is zero.
    pub fn framebuffer(&self) -> &[u32] {
        &self.picture.dots
    }

    /// The width and height, in dots, of the picture as it was last
    /// drawn.
    ///
    /// This follows the registers, but only when a frame is drawn, so
    /// that it always describes what [`framebuffer`](Self::framebuffer)
    /// returns.
    pub fn frame_size(&self) -> (usize, usize) {
        (self.picture.width, self.picture.height)
    }

    /// Works out the size and layout of the picture from the registers.
    fn raster(&self) -> Raster {
        let clocking = self.sequencer.values[SEQUENCER_CLOCKING_MODE];
        let cell_width = if clocking & CLOCKING_8_DOTS != 0 {
            8
        } else {
            9
        };
        let stretch = if clocking & CLOCKING_HALF_DOT_CLOCK != 0 {
            2
        } else {
            1
        };
        let scan_line = self.crtc.values[CRTC_MAXIMUM_SCAN_LINE];
        let row_lines = usize::from(scan_line & SCAN_LINE_MASK) + 1;
        let line_repeat = if scan_line & SCAN_DOUBLING != 0 { 2 } else { 1 };

        // Both ends are the number of the last one shown, so there is
        // one more than they say.
        let across = usize::from(self.crtc.values[CRTC_HORIZONTAL_DISPLAY_END]);
        let overflow = self.crtc.values[CRTC_OVERFLOW];
        let mut down = usize::from(self.crtc.values[CRTC_VERTICAL_DISPLAY_END]);
        if overflow & OVERFLOW_DISPLAY_END_8 != 0 {
            down |= 0x100;
        }
        if overflow & OVERFLOW_DISPLAY_END_9 != 0 {
            down |= 0x200;
        }

        let (width, height) = if across == 0 || down == 0 {
            (DEFAULT_WIDTH, DEFAULT_HEIGHT)
        } else {
            ((across + 1) * cell_width * stretch, down + 1)
        };
        Raster {
            width,
            height,
            cell_width,
            stretch,
            row_lines,
            line_repeat,
        }
    }

    /// Where the CRT controller starts counting from at the top left
    /// of the picture, and how far the count moves on for each row.
    fn counting(&self) -> (usize, usize) {
        let start = usize::from(u16::from_be_bytes([
            self.crtc.values[CRTC_START_ADDRESS_HIGH],
            self.crtc.values[CRTC_START_ADDRESS_LOW],
        ]));
        (start, usize::from(self.crtc.values[CRTC_OFFSET]) * 2)
    }

    /// How many places left the count is shifted to make an address:
    /// none in byte mode, one in word mode, two in doubleword mode.
    fn address_shift(&self) -> usize {
        if self.crtc.values[CRTC_UNDERLINE_LOCATION] & DOUBLEWORD_MODE != 0 {
            2
        } else if self.crtc.values[CRTC_MODE_CONTROL] & BYTE_MODE != 0 {
            0
        } else {
            1
        }
    }

    /// Draws graphics with up to sixteen colors: the EGA's modes, and
    /// the CGA's.
    fn draw_16_colors(&mut self, mem: &Memory, raster: &Raster) {
        let colors = self.colors();
        let enabled = self.attribute.values[ATTRIBUTE_COLOR_PLANE_ENABLE] & 0x0F;
        let interleaved = self.graphics.values[GRAPHICS_MODE] & MODE_SHIFT_INTERLEAVE != 0;
        let miscellaneous = self.graphics.values[GRAPHICS_MISCELLANEOUS];
        let chained = miscellaneous & MISCELLANEOUS_CHAIN_ODD_EVEN != 0;
        // With video memory at A0000h the dots are in the planes.
        // Anywhere else they are in ordinary memory.
        let ordinary_memory: Option<u32> = match miscellaneous >> 2 & 0b11 {
            0 | 1 => None,
            2 => Some(0xB0000),
            _ => Some(0xB8000),
        };
        let video = mem.video();
        let planes = [0, 1, 2, 3].map(|plane| video.plane(plane));

        let control = self.crtc.values[CRTC_MODE_CONTROL];
        let (start, pitch) = self.counting();
        let shift = self.address_shift();
        let &Raster {
            width,
            cell_width,
            stretch,
            row_lines,
            line_repeat,
            ..
        } = raster;
        // A line is worked out one step of the count longer than the
        // picture is wide, and the picture is the part of it that
        // starts as many ticks in as the panning says.
        let panning = self.panning() * stretch;
        let mut sent = vec![0; width + cell_width * stretch];

        for (y, dots) in self.picture.dots.chunks_exact_mut(width).enumerate() {
            let scan = y / line_repeat;
            let (row, line) = (scan / row_lines, scan % row_lines);

            // One step of the count is eight dots.
            for (column, cell) in sent.chunks_exact_mut(cell_width * stretch).enumerate() {
                let mut address = (start + row * pitch + column) << shift;
                if control & ADDRESS_13_FROM_COUNT == 0 {
                    address = address & !0x2000 | (line & 1) << 13;
                }
                if control & ADDRESS_14_FROM_COUNT == 0 {
                    address = address & !0x4000 | (line >> 1 & 1) << 14;
                }

                // The byte of each plane at that address.
                let bytes: [u8; 4] = match ordinary_memory {
                    // A plane no program has written to yet has
                    // nothing in it, and reads as zeros.
                    None => {
                        planes.map(|plane| plane.get(address & PLANE_MASK).copied().unwrap_or(0))
                    }
                    Some(base) => {
                        let at = |ahead: usize| {
                            mem.read_u8(base + ((address + ahead) & SMALL_WINDOW_MASK) as u32)
                        };
                        [at(0), if chained { at(1) } else { 0 }, 0, 0]
                    }
                };

                for (across, dot) in cell.iter_mut().enumerate() {
                    let number = match across / stretch {
                        // Two bits to a dot: four dots from the first
                        // and third planes, then four from the others.
                        dot @ 0..8 if interleaved => {
                            let (low, high) = if dot < 4 {
                                (bytes[0], bytes[2])
                            } else {
                                (bytes[1], bytes[3])
                            };
                            let place = 6 - 2 * (dot % 4);
                            (low >> place & 0b11) | (high >> place & 0b11) << 2
                        }
                        // A bit from each plane.
                        dot @ 0..8 => (0..4).fold(0, |number, plane| {
                            number | (bytes[plane] >> (7 - dot) & 1) << plane
                        }),
                        // A ninth dot, if characters are nine wide,
                        // has nothing to show.
                        _ => 0,
                    };
                    *dot = colors[(number & enabled) as usize];
                }
            }
            dots.copy_from_slice(&sent[panning..panning + width]);
        }
    }

    /// How many ticks of the dot clock the picture is moved to the
    /// left by.
    fn panning(&self) -> usize {
        usize::from(self.attribute.values[ATTRIBUTE_PIXEL_PANNING] & PANNING_MASK)
    }

    /// Draws text.
    fn draw_text(&mut self, mem: &Memory, raster: &Raster) {
        let colors = self.colors();
        let mode = self.attribute.values[ATTRIBUTE_MODE_CONTROL];
        let blink = mode & MODE_BLINK != 0;
        let line_graphics = mode & MODE_LINE_GRAPHICS != 0;
        let blinked_out = (self.frames / CHARACTER_BLINK_FRAMES) % 2 == 1;
        let cursor = self.cursor();

        // Where text is depends on where video memory has been put.
        let memory = match self.graphics.values[GRAPHICS_MISCELLANEOUS] >> 2 & 0b11 {
            0 | 1 => 0xA0000,
            2 => 0xB0000,
            _ => 0xB8000,
        };
        let (start, pitch) = self.counting();
        let &Raster {
            width,
            cell_width,
            stretch,
            row_lines,
            line_repeat,
            ..
        } = raster;
        let columns = width / (cell_width * stretch);

        for (y, dots) in self.picture.dots.chunks_exact_mut(width).enumerate() {
            let scan = y / line_repeat;
            let (row, line) = (scan / row_lines, scan % row_lines);

            for column in 0..columns {
                let place = (start + row * pitch + column) & TEXT_MEMORY_MASK;
                let address = memory + (place as u32) * 2;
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

                // The font has sixteen lines. A taller cell is empty
                // below them, and a shorter one cuts them off.
                let shape = GLYPHS[character as usize].get(line).copied().unwrap_or(0);
                // The shape's eight dots, and in a cell of nine a
                // ninth that is background unless this character
                // joins up with the next.
                let mut shape = u16::from(shape);
                if cell_width == 9 {
                    shape <<= 1;
                    if line_graphics && LINE_GRAPHICS.contains(&character) {
                        shape |= shape >> 1 & 1;
                    }
                }
                // The cursor is a solid bar across the whole cell.
                if matches!(&cursor, Some((at, lines)) if *at == place && lines.contains(&line)) {
                    shape = 0x1FF;
                }

                let left = column * cell_width * stretch;
                let cell = &mut dots[left..left + cell_width * stretch];
                for (across, dot) in cell.iter_mut().enumerate() {
                    let lit = shape & (1 << (cell_width - 1 - across / stretch)) != 0;
                    *dot = if lit { foreground } else { background };
                }
            }
        }
    }

    /// Draws 256-color graphics.
    fn draw_256_colors(&mut self, mem: &Memory, raster: &Raster) {
        let video = mem.video();
        let planes = [0, 1, 2, 3].map(|plane| video.plane(plane));
        let colors: [u32; 256] = std::array::from_fn(|number| dot(self.dac.color(number as u8)));

        let (start, pitch) = self.counting();
        let shift = self.address_shift();
        // A byte takes two ticks of the dot clock to send.
        let dot_width = 2 * raster.stretch;
        let row_lines = raster.row_lines * raster.line_repeat;
        // As with sixteen colors: a line is worked out one step of
        // the count longer than the picture, and the panning says
        // where in it the picture starts.
        let panning = self.panning() * raster.stretch;
        let mut sent = vec![0; raster.width + 4 * dot_width];

        for (y, dots) in self.picture.dots.chunks_exact_mut(raster.width).enumerate() {
            let count = start + (y / row_lines) * pitch;
            for (across, pair) in sent.chunks_mut(dot_width).enumerate() {
                // Four dots to each step of the count, one from each
                // plane.
                let offset = ((count + across / 4) << shift) & PLANE_MASK;
                // A plane no program has written to yet has nothing
                // in it, and reads as zeros.
                let number = planes[across & 3].get(offset).copied().unwrap_or(0);
                pair.fill(colors[number as usize]);
            }
            dots.copy_from_slice(&sent[panning..panning + raster.width]);
        }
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
            dot(self.dac.color(low | ((select & 0x0C) << 4)))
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

/// A dot of the picture from the color table's red, green and blue.
fn dot([red, green, blue]: [u8; 3]) -> u32 {
    BLACK | widen(red) << 16 | widen(green) << 8 | widen(blue)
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

    /// The width of the text picture these tests draw.
    const WIDTH: usize = 720;

    /// Writes one of the sequencer's registers.
    fn write_sequencer(vga: &mut Vga, number: u8, value: u8) {
        vga.write(0x3C4, number);
        vga.write(0x3C5, value);
    }

    /// Writes one of the graphics controller's registers.
    fn write_graphics(vga: &mut Vga, number: u8, value: u8) {
        vga.write(0x3CE, number);
        vga.write(0x3CF, value);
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
        // The shape of 80 by 25 text: 80 characters of nine dots, 400
        // lines, sixteen to a row, with memory at B8000h.
        write_crtc(&mut vga, 0x01, 0x4F);
        write_crtc(&mut vga, 0x07, 0x1F);
        write_crtc(&mut vga, 0x09, 0x4F);
        write_crtc(&mut vga, 0x12, 0x8F);
        write_crtc(&mut vga, 0x13, 0x28);
        write_graphics(&mut vga, 0x06, 0x0E);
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

        assert_eq!(vga.frame_size(), (720, 400));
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

    // --- The size of the picture -------------------------------------------

    #[test]
    fn the_size_is_reported_as_of_the_last_frame_drawn() {
        let mut vga = vga();
        let mem = Memory::new();
        // Eight dots to a character makes 640 across.
        write_sequencer(&mut vga, 0x01, 0x01);
        assert_eq!(vga.frame_size(), (720, 400));

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 400));
        assert_eq!(vga.framebuffer().len(), 640 * 400);
    }

    #[test]
    fn the_height_is_the_vertical_display_end_with_its_two_top_bits() {
        let mut vga = vga();
        let mem = Memory::new();
        let cases = [
            // (overflow, display end, lines)
            (0x1F, 0x5D, 350),
            (0x3E, 0xDF, 480),
            (0x1D, 0xC7, 200),
            (0x5D, 0x57, 600),
        ];
        for (overflow, end, lines) in cases {
            write_crtc(&mut vga, 0x07, overflow);
            write_crtc(&mut vga, 0x12, end);
            vga.render(&mem);
            assert_eq!(vga.frame_size(), (720, lines));
        }
    }

    #[test]
    fn half_the_dot_clock_makes_half_as_many_characters_fill_the_width() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // Forty columns: 40 characters, and 40 to a row in memory.
        write_sequencer(&mut vga, 0x01, 0x08);
        write_crtc(&mut vga, 0x01, 0x27);
        write_crtc(&mut vga, 0x13, 0x14);
        // A full block in the second column of the second row.
        mem.write_u8(0xB8000 + (40 + 1) * 2, 0xDB);
        mem.write_u8(0xB8000 + (40 + 1) * 2 + 1, 0x0F);

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (720, 400));
        // The cell is eighteen dots wide, from 18 to 36.
        let line = &vga.framebuffer()[16 * 720..17 * 720];
        assert!(line[..18].iter().all(|&dot| dot == BLACK));
        assert!(line[18..36].iter().all(|&dot| dot == WHITE));
        assert!(line[36..].iter().all(|&dot| dot == BLACK));
    }

    #[test]
    fn a_picture_that_changes_size_starts_again_black() {
        let mut vga = vga();
        let mut mem = Memory::new();
        put(&mut mem, 0, 0, 0xDB, 0x0F);
        vga.render(&mem);
        assert_eq!(vga.framebuffer()[0], WHITE);

        // Graphics, with nothing drawn in them, at another size.
        write_sequencer(&mut vga, 0x01, 0x01);
        write_graphics(&mut vga, 0x06, 0x05);
        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 400));
        assert!(vga.framebuffer().iter().all(|&dot| dot == BLACK));
    }

    // --- Other shapes of text ----------------------------------------------

    #[test]
    fn a_character_eight_dots_wide_has_no_ninth_dot() {
        let mut vga = vga();
        let mut mem = Memory::new();
        write_sequencer(&mut vga, 0x01, 0x01);
        put(&mut mem, 0, 0, 0xDB, 0x0F);
        put(&mut mem, 0, 1, 0xDB, 0x09);

        vga.render(&mem);

        let line = &vga.framebuffer()[..640];
        assert!(line[..8].iter().all(|&dot| dot == WHITE));
        assert!(line[8..16].iter().all(|&dot| dot != WHITE && dot != BLACK));
        assert_eq!(line[16], BLACK);
    }

    #[test]
    fn the_maximum_scan_line_sets_how_tall_a_row_is() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // Eight lines to a row: fifty rows, each showing the top half
        // of its characters.
        write_crtc(&mut vga, 0x09, 0x47);
        put(&mut mem, 0, 0, 0xDB, 0x0F);
        put(&mut mem, 1, 0, 0xDB, 0x01);
        put(&mut mem, 49, 0, 0xDB, 0x0F);

        vga.render(&mem);

        let first_dot_of_line = |line: usize| vga.framebuffer()[line * 720];
        assert_eq!(first_dot_of_line(7), WHITE);
        assert_eq!(first_dot_of_line(8), BLUE);
        assert_eq!(first_dot_of_line(15), BLUE);
        assert_eq!(first_dot_of_line(16), BLACK);
        assert_eq!(first_dot_of_line(399), WHITE);
    }

    #[test]
    fn a_row_taller_than_the_font_is_empty_at_the_bottom() {
        let mut vga = vga();
        let mut mem = Memory::new();
        write_crtc(&mut vga, 0x09, 0x53);
        put(&mut mem, 0, 0, 0xDB, 0x0F);
        put(&mut mem, 1, 0, 0xDB, 0x0F);

        vga.render(&mem);

        let first_dot_of_line = |line: usize| vga.framebuffer()[line * 720];
        assert_eq!(first_dot_of_line(15), WHITE);
        assert_eq!(first_dot_of_line(16), BLACK);
        assert_eq!(first_dot_of_line(19), BLACK);
        assert_eq!(first_dot_of_line(20), WHITE);
    }

    #[test]
    fn scan_doubling_sends_every_line_of_text_twice() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // Eight lines to a row, each sent twice: 25 rows again.
        write_crtc(&mut vga, 0x09, 0xC7);
        // The top half of this character is lit and the bottom is not.
        put(&mut mem, 0, 0, 0xDF, 0x0F);
        put(&mut mem, 1, 0, 0xDB, 0x01);

        vga.render(&mem);

        let first_dot_of_line = |line: usize| vga.framebuffer()[line * 720];
        let lit: Vec<bool> = (0..16)
            .map(|line| first_dot_of_line(line) == WHITE)
            .collect();
        let font: Vec<bool> = (0..16)
            .map(|line| GLYPHS[0xDF][line / 2] & 0x80 != 0)
            .collect();
        assert_eq!(lit, font);
        assert_eq!(first_dot_of_line(16), BLUE);
    }

    #[test]
    fn text_is_read_from_wherever_video_memory_is_mapped() {
        let mut vga = vga();
        let mut mem = Memory::new();
        // The monochrome adapter's place.
        write_graphics(&mut vga, 0x06, 0x0A);
        mem.write_u8(0xB0000, 0xDB);
        mem.write_u8(0xB0001, 0x0F);
        put(&mut mem, 0, 1, 0xDB, 0x0F);

        vga.render(&mem);

        assert_eq!(drawn(&vga, 0, 0, 0, WHITE), "#########");
        assert_eq!(drawn(&vga, 0, 1, 0, WHITE), ".........");
    }

    // --- 256 colors --------------------------------------------------------

    const RED: u32 = 0xFFAA_0000;

    /// An adapter and its memory set up as the BIOS's mode 13h has
    /// them: 320 by 200 in 256 colors, a byte to a dot.
    fn mode_13h() -> (Vga, Memory) {
        let mut vga = vga();
        write_sequencer(&mut vga, 0x01, 0x01);
        write_sequencer(&mut vga, 0x02, 0x0F);
        write_sequencer(&mut vga, 0x04, 0x0E);
        write_graphics(&mut vga, 0x05, 0x40);
        write_graphics(&mut vga, 0x06, 0x05);
        write_graphics(&mut vga, 0x08, 0xFF);
        write_crtc(&mut vga, 0x09, 0x41);
        write_crtc(&mut vga, 0x14, 0x40);
        write_crtc(&mut vga, 0x17, 0xA3);
        let mut mem = Memory::new();
        mem.set_video_access(vga.access());
        (vga, mem)
    }

    /// Sets the dot at a column and row of a 320 by 200 screen.
    fn plot(mem: &mut Memory, x: usize, y: usize, color: u8) {
        mem.write_u8(0xA0000 + (y * 320 + x) as u32, color);
    }

    /// The dot of the picture at a place.
    fn dot_at(vga: &Vga, x: usize, y: usize) -> u32 {
        vga.framebuffer()[y * vga.frame_size().0 + x]
    }

    #[test]
    fn a_256_color_screen_no_program_has_written_to_is_black() {
        let (mut vga, mem) = mode_13h();

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 400));
        assert!(vga.framebuffer().iter().all(|&dot| dot == BLACK));
    }

    #[test]
    fn each_dot_of_320_by_200_is_drawn_twice_across_and_twice_down() {
        let (mut vga, mut mem) = mode_13h();
        plot(&mut mem, 0, 0, 1);
        plot(&mut mem, 5, 3, 4);
        plot(&mut mem, 319, 199, 15);

        vga.render(&mem);

        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_eq!(dot_at(&vga, x, y), BLUE);
        }
        assert_eq!(dot_at(&vga, 2, 0), BLACK);
        assert_eq!(dot_at(&vga, 0, 2), BLACK);

        for (x, y) in [(10, 6), (11, 6), (10, 7), (11, 7)] {
            assert_eq!(dot_at(&vga, x, y), RED);
        }
        for (x, y) in [(9, 6), (12, 6), (10, 5), (10, 8)] {
            assert_eq!(dot_at(&vga, x, y), BLACK);
        }

        assert_eq!(dot_at(&vga, 639, 399), WHITE);
        assert_eq!(dot_at(&vga, 638, 398), WHITE);
        assert_eq!(dot_at(&vga, 637, 399), BLACK);
    }

    #[test]
    fn a_whole_row_of_dots_comes_out_in_order() {
        let (mut vga, mut mem) = mode_13h();
        for x in 0..320 {
            plot(&mut mem, x, 100, (x % 16) as u8);
        }
        let colors = vga.colors();

        vga.render(&mem);

        for x in 0..320 {
            assert_eq!(dot_at(&vga, x * 2, 200), colors[x % 16], "dot {x}");
        }
    }

    #[test]
    fn panning_moves_256_colors_left_by_half_a_dot_for_each_tick() {
        let (mut vga, mut mem) = mode_13h();
        plot(&mut mem, 3, 0, 4);
        plot(&mut mem, 320, 0, 1);

        // Two ticks are one dot of 320, which is two of the picture's.
        write_attribute(&mut vga, 0x13, 2);
        vga.render(&mem);
        assert_eq!(dot_at(&vga, 4, 0), RED);
        assert_eq!(dot_at(&vga, 5, 0), RED);
        assert_eq!(dot_at(&vga, 3, 0), BLACK);
        assert_eq!(dot_at(&vga, 6, 0), BLACK);
        // What was just past the right edge has come into view.
        assert_eq!(dot_at(&vga, 638, 0), BLUE);
        assert_eq!(dot_at(&vga, 639, 0), BLUE);
        // The next row starts where it always did in memory, so its
        // first dot has gone off the left.
        assert_eq!(dot_at(&vga, 638, 2), BLACK);

        write_attribute(&mut vga, 0x13, 6);
        vga.render(&mem);
        assert_eq!(dot_at(&vga, 0, 0), RED);
        assert_eq!(dot_at(&vga, 1, 0), RED);
        assert_eq!(dot_at(&vga, 2, 0), BLACK);

        // An odd number of ticks is half a dot.
        write_attribute(&mut vga, 0x13, 1);
        vga.render(&mem);
        assert_eq!(dot_at(&vga, 5, 0), RED);
        assert_eq!(dot_at(&vga, 6, 0), RED);
        assert_eq!(dot_at(&vga, 4, 0), BLACK);
        assert_eq!(dot_at(&vga, 7, 0), BLACK);
    }

    #[test]
    fn a_dot_is_a_number_in_the_color_table_and_not_in_the_palette() {
        let (mut vga, mut mem) = mode_13h();
        // Entry 200 of the color table.
        vga.write(0x3C8, 200);
        for amount in [0x3F, 0x00, 0x3F] {
            vga.write(0x3C9, amount);
        }
        // The palette would turn 6 into 14h, as it does for text.
        write_attribute(&mut vga, 6, 0x14);
        plot(&mut mem, 0, 0, 200);
        plot(&mut mem, 1, 0, 6);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 0, 0), 0xFFFF_00FF);
        // Entry 6 was left as dark yellow by the helper.
        assert_eq!(dot_at(&vga, 2, 0), 0xFFAA_AA00);
    }

    #[test]
    fn the_color_table_mask_applies_to_256_colors() {
        let (mut vga, mut mem) = mode_13h();
        vga.write(0x3C6, 0x0F);
        plot(&mut mem, 0, 0, 0x31);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 0, 0), BLUE);
    }

    #[test]
    fn the_start_address_scrolls_256_colors() {
        let (mut vga, mut mem) = mode_13h();
        plot(&mut mem, 0, 1, 1);
        // One row down is 80 steps of the count.
        write_crtc(&mut vga, 0x0C, 0x00);
        write_crtc(&mut vga, 0x0D, 80);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 0, 0), BLUE);
    }

    #[test]
    fn with_chain_4_off_the_planes_are_drawn_as_they_are() {
        let (mut vga, mut mem) = mode_13h();
        // "Mode X": no chain 4, and the count used as it is.
        write_sequencer(&mut vga, 0x04, 0x06);
        write_crtc(&mut vga, 0x14, 0x00);
        write_crtc(&mut vga, 0x17, 0xE3);

        // Dot 6 of row 2 is the second byte of that row in plane 2,
        // and a row is 80 bytes of each plane.
        write_sequencer(&mut vga, 0x02, 0x04);
        mem.set_video_access(vga.access());
        mem.write_u8(0xA0000 + 2 * 80 + 1, 4);
        // Dot 319 of row 199 is the last byte of the last row in
        // plane 3.
        write_sequencer(&mut vga, 0x02, 0x08);
        mem.set_video_access(vga.access());
        mem.write_u8(0xA0000 + 199 * 80 + 79, 1);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 12, 4), RED);
        assert_eq!(dot_at(&vga, 13, 5), RED);
        assert_eq!(dot_at(&vga, 10, 4), BLACK);
        assert_eq!(dot_at(&vga, 14, 4), BLACK);
        assert_eq!(dot_at(&vga, 638, 398), BLUE);
        let lit = vga
            .framebuffer()
            .iter()
            .filter(|&&dot| dot != BLACK)
            .count();
        assert_eq!(lit, 8);
    }

    #[test]
    fn with_chain_4_off_there_is_room_for_240_rows() {
        let (mut vga, mut mem) = mode_13h();
        write_sequencer(&mut vga, 0x04, 0x06);
        write_crtc(&mut vga, 0x14, 0x00);
        write_crtc(&mut vga, 0x17, 0xE3);
        // 480 lines.
        write_crtc(&mut vga, 0x07, 0x3E);
        write_crtc(&mut vga, 0x12, 0xDF);
        write_sequencer(&mut vga, 0x02, 0x01);
        mem.set_video_access(vga.access());
        mem.write_u8(0xA0000 + 239 * 80, 15);

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 480));
        assert_eq!(dot_at(&vga, 0, 478), WHITE);
        assert_eq!(dot_at(&vga, 1, 479), WHITE);
        assert_eq!(dot_at(&vga, 0, 477), BLACK);
    }

    // --- Sixteen colors ----------------------------------------------------

    /// An adapter and its memory set up as the BIOS's mode 0Dh has
    /// them: 320 by 200 in sixteen colors.
    fn mode_0dh() -> (Vga, Memory) {
        let mut vga = vga();
        write_sequencer(&mut vga, 0x01, 0x09);
        write_sequencer(&mut vga, 0x02, 0x0F);
        write_sequencer(&mut vga, 0x04, 0x06);
        write_graphics(&mut vga, 0x05, 0x00);
        write_graphics(&mut vga, 0x06, 0x05);
        write_graphics(&mut vga, 0x08, 0xFF);
        write_crtc(&mut vga, 0x01, 0x27);
        write_crtc(&mut vga, 0x09, 0xC0);
        write_crtc(&mut vga, 0x13, 0x14);
        write_crtc(&mut vga, 0x14, 0x00);
        write_crtc(&mut vga, 0x17, 0xE3);
        write_attribute(&mut vga, 0x12, 0x0F);
        let mut mem = Memory::new();
        mem.set_video_access(vga.access());
        (vga, mem)
    }

    /// The same, with 640 dots across and every line its own row:
    /// mode 12h if there are 480 lines of it.
    fn mode_12h() -> (Vga, Memory) {
        let (mut vga, mem) = mode_0dh();
        write_sequencer(&mut vga, 0x01, 0x01);
        write_crtc(&mut vga, 0x01, 0x4F);
        write_crtc(&mut vga, 0x07, 0x3E);
        write_crtc(&mut vga, 0x09, 0x40);
        write_crtc(&mut vga, 0x12, 0xDF);
        write_crtc(&mut vga, 0x13, 0x28);
        (vga, mem)
    }

    /// Writes a byte to some of the planes.
    fn write_planes(vga: &mut Vga, mem: &mut Memory, planes: u8, offset: u32, value: u8) {
        write_sequencer(vga, 0x02, planes);
        mem.set_video_access(vga.access());
        mem.write_u8(0xA0000 + offset, value);
    }

    #[test]
    fn a_dot_of_sixteen_colors_is_a_bit_from_each_plane() {
        let (mut vga, mut mem) = mode_12h();
        // The leftmost dot in color 1, the next in 4, the last of the
        // eight in 15.
        write_planes(&mut vga, &mut mem, 0b0001, 0, 0b1000_0001);
        write_planes(&mut vga, &mut mem, 0b0010, 0, 0b0000_0001);
        write_planes(&mut vga, &mut mem, 0b0100, 0, 0b0100_0001);
        write_planes(&mut vga, &mut mem, 0b1000, 0, 0b0000_0001);

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 480));
        assert_eq!(dot_at(&vga, 0, 0), BLUE);
        assert_eq!(dot_at(&vga, 1, 0), RED);
        assert_eq!(dot_at(&vga, 2, 0), BLACK);
        assert_eq!(dot_at(&vga, 7, 0), WHITE);
        assert_eq!(dot_at(&vga, 8, 0), BLACK);
        assert_eq!(dot_at(&vga, 0, 1), BLACK);
    }

    #[test]
    fn panning_moves_sixteen_colors_left_a_dot_at_a_time() {
        let (mut vga, mut mem) = mode_12h();
        // Dot 5 of the first row in red, and the first dot past the
        // right edge, which is the first of the next row, in white.
        write_planes(&mut vga, &mut mem, 0b0100, 0, 0b0000_0100);
        write_planes(&mut vga, &mut mem, 0b1111, 80, 0b1000_0000);

        for panning in 0..8 {
            write_attribute(&mut vga, 0x13, panning);
            vga.render(&mem);

            let lit: Vec<(usize, u32)> = (0..640)
                .map(|x| (x, dot_at(&vga, x, 0)))
                .filter(|&(_, dot)| dot != BLACK)
                .collect();
            let panning = usize::from(panning);
            let mut expected = Vec::new();
            if panning <= 5 {
                expected.push((5 - panning, RED));
            }
            if panning >= 1 {
                expected.push((640 - panning, WHITE));
            }
            assert_eq!(lit, expected, "panning {panning}");
        }
    }

    #[test]
    fn panning_with_the_start_address_scrolls_without_a_jump() {
        let (mut vga, mut mem) = mode_12h();
        // One red dot, 20 dots in.
        write_planes(&mut vga, &mut mem, 0b0100, 2, 0b0000_1000);
        let place = |vga: &Vga| (0..640).find(|&x| dot_at(vga, x, 0) == RED);

        // Seven steps of panning, then the start address moves on by
        // one and the panning goes back to none: the dot moves left
        // by one every time.
        for step in 0..16 {
            write_crtc(&mut vga, 0x0D, step / 8);
            write_attribute(&mut vga, 0x13, step % 8);
            vga.render(&mem);
            assert_eq!(place(&vga), Some(20 - usize::from(step)), "step {step}");
        }
    }

    #[test]
    fn panning_in_320_dots_moves_a_doubled_dot_at_a_time() {
        let (mut vga, mut mem) = mode_0dh();
        write_planes(&mut vga, &mut mem, 0b0100, 0, 0b0001_0000);
        write_attribute(&mut vga, 0x13, 3);

        vga.render(&mem);

        // Dot 3 of 320 has moved to dot 0, which is two dots of the
        // picture and two lines.
        assert_eq!(dot_at(&vga, 0, 0), RED);
        assert_eq!(dot_at(&vga, 1, 1), RED);
        assert_eq!(dot_at(&vga, 2, 0), BLACK);
    }

    #[test]
    fn only_the_low_three_bits_of_the_panning_count() {
        let (mut vga, mut mem) = mode_12h();
        write_planes(&mut vga, &mut mem, 0b0100, 0, 0b0000_0100);
        write_attribute(&mut vga, 0x13, 0x0A);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 3, 0), RED);
    }

    #[test]
    fn rows_of_sixteen_colors_are_as_far_apart_as_the_offset_says() {
        let (mut vga, mut mem) = mode_12h();
        // The last byte of the last row: 80 bytes to a row.
        write_planes(&mut vga, &mut mem, 0b1111, 479 * 80 + 79, 0x01);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 639, 479), WHITE);
        let lit = vga
            .framebuffer()
            .iter()
            .filter(|&&dot| dot != BLACK)
            .count();
        assert_eq!(lit, 1);
    }

    #[test]
    fn dots_of_320_by_200_in_sixteen_colors_are_doubled_each_way() {
        let (mut vga, mut mem) = mode_0dh();
        // Dot 9 of row 3: 40 bytes to a row.
        write_planes(&mut vga, &mut mem, 0b0100, 3 * 40 + 1, 0b0100_0000);

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 400));
        for (x, y) in [(18, 6), (19, 6), (18, 7), (19, 7)] {
            assert_eq!(dot_at(&vga, x, y), RED);
        }
        let lit = vga
            .framebuffer()
            .iter()
            .filter(|&&dot| dot != BLACK)
            .count();
        assert_eq!(lit, 4);
    }

    #[test]
    fn sixteen_colors_go_through_the_palette() {
        let (mut vga, mut mem) = mode_12h();
        write_planes(&mut vga, &mut mem, 0b0001, 0, 0x80);
        // Color 1 is to be what color 4 was.
        write_attribute(&mut vga, 1, 4);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 0, 0), RED);
    }

    #[test]
    fn a_plane_that_is_not_enabled_adds_nothing_to_the_color() {
        let (mut vga, mut mem) = mode_12h();
        write_planes(&mut vga, &mut mem, 0b1111, 0, 0x80);
        write_attribute(&mut vga, 0x12, 0b0001);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 0, 0), BLUE);
    }

    #[test]
    fn the_start_address_scrolls_sixteen_colors() {
        let (mut vga, mut mem) = mode_12h();
        write_planes(&mut vga, &mut mem, 0b1111, 2 * 80 + 1, 0x80);
        write_crtc(&mut vga, 0x0C, 0x00);
        write_crtc(&mut vga, 0x0D, 81);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 0, 1), WHITE);
    }

    // --- The CGA's modes ---------------------------------------------------

    /// An adapter set up as the BIOS's mode 06h has it: 640 by 200
    /// in two colors, in the CGA's memory.
    fn mode_06h() -> (Vga, Memory) {
        let mut vga = vga();
        write_sequencer(&mut vga, 0x01, 0x01);
        write_sequencer(&mut vga, 0x02, 0x01);
        write_sequencer(&mut vga, 0x04, 0x06);
        write_graphics(&mut vga, 0x05, 0x00);
        write_graphics(&mut vga, 0x06, 0x0D);
        write_crtc(&mut vga, 0x09, 0xC1);
        write_crtc(&mut vga, 0x14, 0x00);
        write_crtc(&mut vga, 0x17, 0xC2);
        write_attribute(&mut vga, 0x12, 0x01);
        // The one color that is not black, white.
        write_attribute(&mut vga, 1, 15);
        let mut mem = Memory::new();
        mem.set_video_access(vga.access());
        (vga, mem)
    }

    /// An adapter set up as the BIOS's mode 04h has it: 320 by 200
    /// in four colors, in the CGA's memory.
    fn mode_04h() -> (Vga, Memory) {
        let mut vga = vga();
        write_sequencer(&mut vga, 0x01, 0x09);
        write_sequencer(&mut vga, 0x02, 0x03);
        write_sequencer(&mut vga, 0x04, 0x02);
        write_graphics(&mut vga, 0x05, 0x30);
        write_graphics(&mut vga, 0x06, 0x0F);
        write_crtc(&mut vga, 0x01, 0x27);
        write_crtc(&mut vga, 0x09, 0xC1);
        write_crtc(&mut vga, 0x13, 0x14);
        write_crtc(&mut vga, 0x14, 0x00);
        write_crtc(&mut vga, 0x17, 0xA2);
        write_attribute(&mut vga, 0x12, 0x03);
        let mut mem = Memory::new();
        mem.set_video_access(vga.access());
        (vga, mem)
    }

    #[test]
    fn the_cgas_modes_are_drawn_from_ordinary_memory() {
        let (mut vga, mut mem) = mode_06h();
        assert!(!vga.access().planar);
        mem.write_u8(0xB8000, 0b1010_0001);

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 400));
        let line: Vec<bool> = (0..9).map(|x| dot_at(&vga, x, 0) == WHITE).collect();
        assert_eq!(
            line,
            [true, false, true, false, false, false, false, true, false]
        );
        // Each of the 200 rows is sent twice.
        assert_eq!(dot_at(&vga, 0, 1), WHITE);
        assert_eq!(dot_at(&vga, 0, 2), BLACK);
        assert!(mem.video().plane(0).is_empty());
    }

    #[test]
    fn the_odd_rows_of_the_cgas_modes_are_in_the_second_half_of_memory() {
        let (mut vga, mut mem) = mode_06h();
        // Row 1 starts at 2000h, row 2 is the second row of the first
        // half, and row 199 is the last row of the second half.
        mem.write_u8(0xB8000 + 0x2000, 0x80);
        mem.write_u8(0xB8000 + 80, 0x40);
        mem.write_u8(0xB8000 + 0x2000 + 99 * 80 + 79, 0x01);

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 0, 2), WHITE);
        assert_eq!(dot_at(&vga, 0, 3), WHITE);
        assert_eq!(dot_at(&vga, 1, 4), WHITE);
        assert_eq!(dot_at(&vga, 1, 5), WHITE);
        assert_eq!(dot_at(&vga, 639, 398), WHITE);
        assert_eq!(dot_at(&vga, 639, 399), WHITE);
        let lit = vga
            .framebuffer()
            .iter()
            .filter(|&&dot| dot != BLACK)
            .count();
        assert_eq!(lit, 6);
    }

    #[test]
    fn four_colors_are_two_bits_to_a_dot() {
        let (mut vga, mut mem) = mode_04h();
        // Four dots to a byte: colors 1, 2, 3 and 0, and then in the
        // next byte 3, 0, 0 and 1.
        mem.write_u8(0xB8000, 0b01_10_11_00);
        mem.write_u8(0xB8001, 0b11_00_00_01);
        let colors = vga.colors();

        vga.render(&mem);

        assert_eq!(vga.frame_size(), (640, 400));
        let expected = [1, 2, 3, 0, 3, 0, 0, 1, 0];
        for (dot, number) in expected.into_iter().enumerate() {
            // Each dot is two across and two down.
            for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                assert_eq!(dot_at(&vga, dot * 2 + x, y), colors[number], "dot {dot}");
            }
        }
    }

    #[test]
    fn rows_of_four_colors_are_80_bytes_and_alternate_halves() {
        let (mut vga, mut mem) = mode_04h();
        // The last dot of row 0, the first of row 1, the first of
        // row 2 and the last of row 199.
        mem.write_u8(0xB8000 + 79, 0b00_00_00_01);
        mem.write_u8(0xB8000 + 0x2000, 0b10_00_00_00);
        mem.write_u8(0xB8000 + 80, 0b11_00_00_00);
        mem.write_u8(0xB8000 + 0x2000 + 99 * 80 + 79, 0b00_00_00_10);
        let colors = vga.colors();

        vga.render(&mem);

        assert_eq!(dot_at(&vga, 638, 0), colors[1]);
        assert_eq!(dot_at(&vga, 0, 2), colors[2]);
        assert_eq!(dot_at(&vga, 0, 4), colors[3]);
        assert_eq!(dot_at(&vga, 639, 399), colors[2]);
        let lit = vga
            .framebuffer()
            .iter()
            .filter(|&&dot| dot != BLACK)
            .count();
        assert_eq!(lit, 16);
    }
}
