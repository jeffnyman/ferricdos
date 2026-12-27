//! The video adapter's color table.
//!
//! Every dot a VGA puts on the screen starts as a number from 0 to 255,
//! and a chip on the card, the video DAC, turns that number into the
//! red, green and blue voltages the monitor wants. It does so by looking
//! the number up in a table of 256 colors, and a program can fill that
//! table in with whatever colors it likes. Each color is three values of
//! six bits: 0 to 63 of red, of green, and of blue.
//!
//! This follows the description of the DAC's ports in the FreeVGA
//! Project's "DAC Operation" and "Color Registers" pages, which document
//! the hardware of IBM's Video Graphics Array.

/// How many colors the table holds.
const COLORS: usize = 256;

/// The bits of a red, green or blue value that exist.
const COMPONENT_MASK: u8 = 0x3F;

/// What the state port reads after a program has asked to read colors.
const STATE_READING: u8 = 0x00;

/// What the state port reads after a program has asked to write colors.
const STATE_WRITING: u8 = 0x03;

/// The color table and the ports that fill it in.
///
/// A color goes in or comes out as three bytes on the data port, red
/// then green then blue, and after the third the table moves on to the
/// next color by itself. So a program names where to start once and then
/// sends a whole run of colors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dac {
    colors: [[u8; 3]; COLORS],
    /// A mask applied to every color number before it is looked up.
    mask: u8,
    /// The color the data port is working on.
    index: u8,
    /// Which of red, green and blue the data port gives or takes next.
    component: usize,
    /// Whether the program last asked to read colors, not write them.
    reading: bool,
}

impl Default for Dac {
    fn default() -> Self {
        Self {
            colors: [[0; 3]; COLORS],
            mask: 0,
            index: 0,
            component: 0,
            reading: false,
        }
    }
}

impl Dac {
    /// Creates a color table as it is at power-on: every color black.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one of the four ports, counted from `3C6h`.
    pub fn read(&mut self, offset: u8) -> u8 {
        match offset & 3 {
            0 => self.mask,
            1 if self.reading => STATE_READING,
            1 => STATE_WRITING,
            2 => self.index,
            _ => {
                let value = self.colors[self.index as usize][self.component];
                self.move_on();
                value
            }
        }
    }

    /// Writes one of the four ports, counted from `3C6h`.
    pub fn write(&mut self, offset: u8, value: u8) {
        match offset & 3 {
            0 => self.mask = value,
            1 => self.start_at(value, true),
            2 => self.start_at(value, false),
            _ => {
                self.colors[self.index as usize][self.component] = value & COMPONENT_MASK;
                self.move_on();
            }
        }
    }

    /// The red, green and blue, each 0 to 63, that a color number comes
    /// out as. The mask is applied to the number first.
    pub fn color(&self, number: u8) -> [u8; 3] {
        self.colors[(number & self.mask) as usize]
    }

    /// Points the data port at the red of a color.
    fn start_at(&mut self, index: u8, reading: bool) {
        self.index = index;
        self.component = 0;
        self.reading = reading;
    }

    /// Steps to the next of red, green and blue, and after blue to the
    /// next color. After the last color comes the first.
    fn move_on(&mut self) {
        self.component += 1;
        if self.component == 3 {
            self.component = 0;
            self.index = self.index.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASK: u8 = 0;
    const READ_INDEX: u8 = 1;
    const WRITE_INDEX: u8 = 2;
    const DATA: u8 = 3;

    /// A color table with the mask letting every bit through.
    fn dac() -> Dac {
        let mut dac = Dac::new();
        dac.write(MASK, 0xFF);
        dac
    }

    #[test]
    fn every_color_starts_out_black() {
        let dac = dac();
        assert_eq!(dac.color(0), [0, 0, 0]);
        assert_eq!(dac.color(255), [0, 0, 0]);
    }

    #[test]
    fn a_color_is_written_as_red_then_green_then_blue() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 7);
        dac.write(DATA, 42);
        dac.write(DATA, 21);
        dac.write(DATA, 63);

        assert_eq!(dac.color(7), [42, 21, 63]);
        assert_eq!(dac.color(6), [0, 0, 0]);
        assert_eq!(dac.color(8), [0, 0, 0]);
    }

    #[test]
    fn after_blue_the_next_color_follows() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 7);
        for value in [1, 2, 3, 4, 5, 6] {
            dac.write(DATA, value);
        }

        assert_eq!(dac.color(7), [1, 2, 3]);
        assert_eq!(dac.color(8), [4, 5, 6]);
        assert_eq!(dac.read(WRITE_INDEX), 9);
    }

    #[test]
    fn after_the_last_color_comes_the_first() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 255);
        for value in [1, 2, 3, 4, 5, 6] {
            dac.write(DATA, value);
        }

        assert_eq!(dac.color(255), [1, 2, 3]);
        assert_eq!(dac.color(0), [4, 5, 6]);
    }

    #[test]
    fn a_value_keeps_only_its_six_bits() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 0);
        dac.write(DATA, 0xFF);
        dac.write(DATA, 0x40);
        dac.write(DATA, 0x81);

        assert_eq!(dac.color(0), [0x3F, 0x00, 0x01]);
    }

    #[test]
    fn colors_are_read_back_the_way_they_were_written() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 20);
        for value in [1, 2, 3, 4, 5, 6] {
            dac.write(DATA, value);
        }

        dac.write(READ_INDEX, 20);
        let read: Vec<u8> = (0..6).map(|_| dac.read(DATA)).collect();

        assert_eq!(read, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn naming_a_color_starts_over_at_its_red() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 3);
        dac.write(DATA, 10);
        // Give up after the red and start again somewhere else.
        dac.write(WRITE_INDEX, 4);
        dac.write(DATA, 20);
        dac.write(DATA, 30);
        dac.write(DATA, 40);

        assert_eq!(dac.color(3), [10, 0, 0]);
        assert_eq!(dac.color(4), [20, 30, 40]);
    }

    #[test]
    fn the_state_port_tells_reading_from_writing() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 0);
        assert_eq!(dac.read(READ_INDEX), 0x03);

        dac.write(READ_INDEX, 0);
        assert_eq!(dac.read(READ_INDEX), 0x00);
    }

    #[test]
    fn the_mask_is_applied_before_a_color_is_looked_up() {
        let mut dac = dac();
        dac.write(WRITE_INDEX, 0x0F);
        dac.write(DATA, 9);
        dac.write(DATA, 9);
        dac.write(DATA, 9);

        dac.write(MASK, 0x0F);

        assert_eq!(dac.read(MASK), 0x0F);
        assert_eq!(dac.color(0xFF), [9, 9, 9]);
        assert_eq!(dac.color(0x1F), [9, 9, 9]);
    }
}
