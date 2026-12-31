//! The video adapter: IBM's Video Graphics Array.
//!
//! The VGA is the card that turns bytes in memory into a picture. A
//! program reaches it two ways: through the video memory, where the
//! characters or dots to show are kept, and through a few dozen
//! registers behind the ports from `3C0h` to `3DAh`, which say how that
//! memory is to be shown. This module is the registers.
//!
//! There are far more registers than ports, so most of them sit in
//! groups behind a pair of ports: a program writes the number of the
//! register it wants to one port, and then reads or writes that register
//! through the other. The groups are named for the part of the card
//! they belong to:
//!
//! - The sequencer (`3C4h`, `3C5h`), five registers that set the card's
//!   basic clocking and how memory is arranged.
//! - The CRT controller (`3D4h`, `3D5h`), twenty-five registers that
//!   set the shape of the picture in time, and where the cursor is.
//! - The graphics controller (`3CEh`, `3CFh`), nine registers that sit
//!   between the processor and video memory.
//! - The attribute controller (`3C0h`, `3C1h`), twenty-one registers
//!   that turn what is in memory into color numbers.
//! - The color table, in [`dac`], that turns color numbers into colors.
//!
//! Every register holds what is written to it and gives it back, but
//! only a few of them change what this adapter does. The rest are kept
//! so that a program that sets them and reads them back finds what it
//! expects.
//!
//! The adapter also keeps time. A picture is drawn dot by dot, line by
//! line, some seventy times a second, and a program can ask through the
//! status register whether the beam is drawing or on its way back.
//! Programs wait on that to change the screen while nothing is being
//! drawn, or simply to pace themselves.
//!
//! How long a line and a frame take follows the CRT controller's
//! timing registers and the clock the miscellaneous output register
//! chooses (see [`timing`]), so a mode with 400 lines comes seventy
//! times a second and one with 480 lines sixty. Until those registers
//! are set, the timing is that of the 80-column text mode.
//!
//! This follows the register descriptions in the FreeVGA Project's
//! "VGA/SVGA Video Programming" pages ("External Registers", "Sequencer
//! Registers", "CRT Controller Registers", "Graphics Registers",
//! "Attribute Controller Registers" and "Accessing the VGA Registers"),
//! which document the hardware of IBM's Video Graphics Array.

pub mod dac;
pub mod planes;

pub(crate) mod font;
mod render;
mod timing;

use crate::io::UNCONNECTED;
use dac::Dac;
use planes::{Access, Function};
use render::Picture;
use timing::{PER_CYCLES, Timing};

/// The attribute controller's one port for both the register number and
/// the register's new value.
const ATTRIBUTE_WRITE: u16 = 0x3C0;

/// Where the attribute controller's chosen register is read.
const ATTRIBUTE_READ: u16 = 0x3C1;

/// Written, this is the miscellaneous output register. Read, it is
/// input status register 0.
const MISC_WRITE: u16 = 0x3C2;

/// Where the sequencer's register number goes. Its data port follows.
const SEQUENCER_INDEX: u16 = 0x3C4;
const SEQUENCER_DATA: u16 = 0x3C5;

/// The first of the color table's four ports.
const DAC_BASE: u16 = 0x3C6;
const DAC_LAST: u16 = 0x3C9;

/// Where the feature control register is read.
const FEATURE_READ: u16 = 0x3CA;

/// Where the miscellaneous output register is read.
const MISC_READ: u16 = 0x3CC;

/// Where the graphics controller's register number goes. Its data port
/// follows.
const GRAPHICS_INDEX: u16 = 0x3CE;
const GRAPHICS_DATA: u16 = 0x3CF;

/// Where the CRT controller's ports start when the card is set for a
/// monochrome display, and when it is set for a color one.
const CRTC_BASE_MONOCHROME: u16 = 0x3B4;
const CRTC_BASE_COLOR: u16 = 0x3D4;

/// How far past the CRT controller's first port its data port is, and
/// the port that reads as input status register 1.
const CRTC_DATA: u16 = 1;
const STATUS: u16 = 6;

/// The bit of the miscellaneous output register that puts the CRT
/// controller and the status register at the color addresses.
const MISC_COLOR_ADDRESSES: u8 = 0x01;

/// How many registers the attribute controller has. The first sixteen
/// are its palette.
const ATTRIBUTE_REGISTERS: usize = 21;
const PALETTE_REGISTERS: usize = 16;

/// The bits of a palette register that exist.
const PALETTE_MASK: u8 = 0x3F;

/// The bits of the attribute controller's port that exist when it is
/// taking a register number: five of number, and one above them that
/// switches the palette between being set and being used.
const ATTRIBUTE_INDEX_MASK: u8 = 0x3F;
const ATTRIBUTE_NUMBER_MASK: u8 = 0x1F;

/// The CRT controller's register whose top bit protects the first eight
/// registers from being written.
const CRTC_VERTICAL_RETRACE_END: usize = 0x11;
const CRTC_PROTECT: u8 = 0x80;

/// The last of the CRT controller's protected registers, and the one
/// bit of it that can be written all the same.
const CRTC_OVERFLOW: usize = 0x07;
const CRTC_OVERFLOW_UNPROTECTED: u8 = 0x10;

/// The bit of input status register 1 that is set while nothing is
/// being drawn: the beam is past the end of a line or below the last
/// line of the picture.
const STATUS_DISPLAY_DISABLED: u8 = 0x01;

/// The bit of input status register 1 that is set during the vertical
/// retrace, while the beam goes back to the top of the screen.
const STATUS_VERTICAL_RETRACE: u8 = 0x08;

/// The registers that say how the processor reaches video memory:
/// two of the sequencer's and all nine of the graphics controller's.
const SEQUENCER_CLOCKING_MODE: usize = 1;
const SEQUENCER_MAP_MASK: usize = 2;
const SEQUENCER_MEMORY_MODE: usize = 4;
const GRAPHICS_SET_RESET: usize = 0;
const GRAPHICS_ENABLE_SET_RESET: usize = 1;
const GRAPHICS_COLOR_COMPARE: usize = 2;
const GRAPHICS_DATA_ROTATE: usize = 3;
const GRAPHICS_READ_MAP_SELECT: usize = 4;
const GRAPHICS_MODE_REGISTER: usize = 5;
const GRAPHICS_MISCELLANEOUS: usize = 6;
const GRAPHICS_COLOR_DONT_CARE: usize = 7;
const GRAPHICS_BIT_MASK: usize = 8;

/// In the sequencer's memory mode register: the low two bits of an
/// address choose the plane.
const CHAIN_4: u8 = 0x08;

/// In the graphics controller's mode register: reads compare colors.
const READ_MODE_1: u8 = 0x08;

/// In the graphics controller's miscellaneous register: the adapter
/// is in a graphics mode. The two bits above it say where video
/// memory appears, and these are the two values that put it at
/// `A0000h`.
const GRAPHICS_MODE: u8 = 0x01;
const MAP_A0000_128K: u8 = 0;
const MAP_A0000_64K: u8 = 1;

/// A group of registers behind a pair of ports: one port chooses a
/// register by number and the other reads or writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Indexed<const N: usize> {
    index: u8,
    values: [u8; N],
}

impl<const N: usize> Default for Indexed<N> {
    fn default() -> Self {
        Self {
            index: 0,
            values: [0; N],
        }
    }
}

impl<const N: usize> Indexed<N> {
    /// The chosen register's value. A number with no register behind it
    /// reads as zero.
    fn read(&self) -> u8 {
        self.values
            .get(self.index as usize)
            .copied()
            .unwrap_or_default()
    }

    /// Sets the chosen register, and says whether there was one. A
    /// number with no register behind it takes the value nowhere.
    fn write(&mut self, value: u8) -> bool {
        match self.values.get_mut(self.index as usize) {
            Some(register) => {
                *register = value;
                true
            }
            None => false,
        }
    }
}

/// One VGA: its registers, as a program sees them through the ports,
/// and its place in the frame it is drawing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Vga {
    misc_output: u8,
    feature_control: u8,
    sequencer: Indexed<5>,
    crtc: Indexed<25>,
    graphics: Indexed<9>,
    attribute: Indexed<ATTRIBUTE_REGISTERS>,
    /// Whether the attribute controller's port will take its next byte
    /// as a register's value. Otherwise it takes it as a register number.
    attribute_expects_value: bool,
    dac: Dac,
    /// Whether a register that [`access`](Self::access) is made from
    /// has been written since it was last taken.
    access_changed: bool,
    /// How far into the frame the beam is, in dots. The frame starts at
    /// the first dot of the first line shown.
    dot: u64,
    /// What is left over of the cycles that have gone by after taking
    /// whole dots out of them, in units of 1/52,500 of a dot.
    part_dot: u64,
    /// The shape of a frame in time, as the registers have it. It is
    /// worked out again whenever one of them is written.
    timing: Timing,
    /// How many vertical retraces have started since power-on.
    frames: u64,
    /// The picture as it was last drawn.
    picture: Picture,
}

impl Vga {
    /// Creates a VGA as it is at power-on, with every register zero.
    ///
    /// A real card's registers hold nothing in particular until the BIOS
    /// sets a video mode.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one of the adapter's ports.
    ///
    /// A port the adapter does not answer on reads as unconnected. That
    /// includes the CRT controller's ports at whichever of the two
    /// addresses it is not set to.
    pub fn read(&mut self, port: u16) -> u8 {
        match port {
            ATTRIBUTE_WRITE => self.attribute.index,
            ATTRIBUTE_READ => self.read_attribute(),
            // Input status register 0 reports a sense line used to tell
            // what display is plugged in. Nothing here drives it.
            MISC_WRITE => 0,
            SEQUENCER_INDEX => self.sequencer.index,
            SEQUENCER_DATA => self.sequencer.read(),
            DAC_BASE..=DAC_LAST => self.dac.read((port - DAC_BASE) as u8),
            FEATURE_READ => self.feature_control,
            MISC_READ => self.misc_output,
            GRAPHICS_INDEX => self.graphics.index,
            GRAPHICS_DATA => self.graphics.read(),
            _ => match port.checked_sub(self.crtc_base()) {
                Some(0) => self.crtc.index,
                Some(CRTC_DATA) => self.crtc.read(),
                Some(STATUS) => self.read_status(),
                _ => UNCONNECTED,
            },
        }
    }

    /// Writes one of the adapter's ports.
    pub fn write(&mut self, port: u16, value: u8) {
        match port {
            ATTRIBUTE_WRITE => self.write_attribute(value),
            MISC_WRITE => {
                self.misc_output = value;
                self.retime();
            }
            SEQUENCER_INDEX => self.sequencer.index = value,
            SEQUENCER_DATA => {
                self.access_changed |= self.sequencer.write(value);
                self.retime();
            }
            DAC_BASE..=DAC_LAST => self.dac.write((port - DAC_BASE) as u8, value),
            GRAPHICS_INDEX => self.graphics.index = value,
            GRAPHICS_DATA => self.access_changed |= self.graphics.write(value),
            _ => match port.checked_sub(self.crtc_base()) {
                Some(0) => self.crtc.index = value,
                Some(CRTC_DATA) => self.write_crtc(value),
                // The port that reads as the status register writes the
                // feature control register.
                Some(STATUS) => self.feature_control = value,
                _ => {}
            },
        }
    }

    /// Lets time pass: `cycles` cycles of the processor's clock.
    ///
    /// The beam moves on by the dots that fit in that time, and what is
    /// left over is kept for the next call.
    pub fn advance(&mut self, cycles: u64) {
        let frame = self.timing.frame();
        let retrace_start = self.timing.retrace_start * self.timing.line;
        let total = self.part_dot + cycles * self.timing.dots;
        self.part_dot = total % PER_CYCLES;
        let end = self.dot + total / PER_CYCLES;

        // A frame is counted each time the beam reaches the start of
        // the vertical retrace. Measured from one such start, that is
        // each time a whole frame's worth of dots has gone by.
        let since_retrace = |dot: u64| (dot + frame - retrace_start) / frame;
        self.frames += since_retrace(end) - since_retrace(self.dot);
        self.dot = end % frame;
    }

    /// Works the timing out again after a register it comes from has
    /// been written.
    ///
    /// The beam keeps its place if the new frame is long enough to
    /// have such a place, and otherwise wraps around into it. A real
    /// monitor takes a moment to find the picture again after a change
    /// like this, and a program does not look at the beam meanwhile.
    fn retime(&mut self) {
        self.timing = Timing::from_registers(
            self.misc_output,
            self.sequencer.values[SEQUENCER_CLOCKING_MODE],
            &self.crtc.values,
        );
        self.dot %= self.timing.frame();
    }

    /// How many frames have been finished since power-on.
    ///
    /// A frame is finished when the vertical retrace starts: everything
    /// to be shown has been drawn, and the beam is about to go back to
    /// the top.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// How the processor's reads and writes reach video memory, as
    /// the sequencer's and the graphics controller's registers have
    /// it. The memory itself is not in the adapter; see [`planes`].
    pub fn access(&self) -> Access {
        let sequencer = &self.sequencer.values;
        let graphics = &self.graphics.values;
        let memory_map = graphics[GRAPHICS_MISCELLANEOUS] >> 2 & 0b11;
        Access {
            planar: graphics[GRAPHICS_MISCELLANEOUS] & GRAPHICS_MODE != 0
                && matches!(memory_map, MAP_A0000_128K | MAP_A0000_64K),
            wide: memory_map == MAP_A0000_128K,
            chain_4: sequencer[SEQUENCER_MEMORY_MODE] & CHAIN_4 != 0,
            plane_mask: sequencer[SEQUENCER_MAP_MASK] & 0b1111,
            write_mode: graphics[GRAPHICS_MODE_REGISTER] & 0b11,
            read_compares: graphics[GRAPHICS_MODE_REGISTER] & READ_MODE_1 != 0,
            read_plane: graphics[GRAPHICS_READ_MAP_SELECT] & 0b11,
            set_reset: graphics[GRAPHICS_SET_RESET] & 0b1111,
            enable_set_reset: graphics[GRAPHICS_ENABLE_SET_RESET] & 0b1111,
            color_compare: graphics[GRAPHICS_COLOR_COMPARE] & 0b1111,
            color_dont_care: graphics[GRAPHICS_COLOR_DONT_CARE] & 0b1111,
            rotate: graphics[GRAPHICS_DATA_ROTATE] & 0b111,
            function: match graphics[GRAPHICS_DATA_ROTATE] >> 3 & 0b11 {
                0 => Function::Replace,
                1 => Function::And,
                2 => Function::Or,
                _ => Function::Xor,
            },
            bit_mask: graphics[GRAPHICS_BIT_MASK],
        }
    }

    /// The same, if a program has written to the sequencer or the
    /// graphics controller since this was last asked, and nothing if
    /// not. The machine asks after every step, and nearly always the
    /// answer is that nothing has changed.
    pub fn take_access(&mut self) -> Option<Access> {
        std::mem::take(&mut self.access_changed).then(|| self.access())
    }

    /// The color table.
    pub fn dac(&self) -> &Dac {
        &self.dac
    }

    /// Where the CRT controller's ports start.
    ///
    /// They move with one bit of the miscellaneous output register, so
    /// that the card can stand in for either of IBM's older adapters:
    /// `3B4h` for the monochrome one, `3D4h` for the color one. The
    /// status register moves with them.
    fn crtc_base(&self) -> u16 {
        if self.misc_output & MISC_COLOR_ADDRESSES != 0 {
            CRTC_BASE_COLOR
        } else {
            CRTC_BASE_MONOCHROME
        }
    }

    /// Writes the CRT controller's chosen register.
    ///
    /// The first eight registers set the timing of the picture, and
    /// wrong values there could damage a monitor of the day. So one bit
    /// locks them, all but a single bit of the last.
    fn write_crtc(&mut self, value: u8) {
        let number = self.crtc.index as usize;
        let protected = self.crtc.values[CRTC_VERTICAL_RETRACE_END] & CRTC_PROTECT != 0;

        if protected && number < CRTC_OVERFLOW {
            return;
        }
        if protected && number == CRTC_OVERFLOW {
            let kept = self.crtc.values[CRTC_OVERFLOW] & !CRTC_OVERFLOW_UNPROTECTED;
            self.crtc.write(kept | value & CRTC_OVERFLOW_UNPROTECTED);
        } else {
            self.crtc.write(value);
        }
        self.retime();
    }

    /// Reads the attribute controller's chosen register.
    fn read_attribute(&self) -> u8 {
        let number = self.attribute.index & ATTRIBUTE_NUMBER_MASK;
        self.attribute
            .values
            .get(number as usize)
            .copied()
            .unwrap_or_default()
    }

    /// Writes the attribute controller's one port.
    ///
    /// It has no second port to write through, so it takes turns: the
    /// first byte is a register number, the next is that register's
    /// value, the one after is a register number again.
    fn write_attribute(&mut self, value: u8) {
        if self.attribute_expects_value {
            let number = (self.attribute.index & ATTRIBUTE_NUMBER_MASK) as usize;
            if let Some(register) = self.attribute.values.get_mut(number) {
                *register = if number < PALETTE_REGISTERS {
                    value & PALETTE_MASK
                } else {
                    value
                };
            }
        } else {
            self.attribute.index = value & ATTRIBUTE_INDEX_MASK;
        }
        self.attribute_expects_value = !self.attribute_expects_value;
    }

    /// Reads input status register 1, which says where the beam is.
    ///
    /// Reading it also has a side effect that programs depend on: whatever
    /// the attribute controller's port was expecting, it now expects a
    /// register number. A program cannot ask which turn it is, so this
    /// is how it makes sure.
    fn read_status(&mut self) -> u8 {
        self.attribute_expects_value = false;

        let line = self.dot / self.timing.line;
        let across = self.dot % self.timing.line;
        let mut status = 0;
        if line >= self.timing.shown_lines || across >= self.timing.shown {
            status |= STATUS_DISPLAY_DISABLED;
        }
        if self.timing.in_retrace(line) {
            status |= STATUS_VERTICAL_RETRACE;
        }
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A VGA set to answer at the color addresses, as it is in every
    /// color video mode.
    fn vga() -> Vga {
        let mut vga = Vga::new();
        vga.write(0x3C2, 0x01);
        vga
    }

    #[test]
    fn the_miscellaneous_output_register_is_written_at_3c2_and_read_at_3cc() {
        let mut vga = Vga::new();
        vga.write(0x3C2, 0x67);

        assert_eq!(vga.read(0x3CC), 0x67);
        // Reading where it was written gives a different register.
        assert_eq!(vga.read(0x3C2), 0x00);
    }

    #[test]
    fn a_sequencer_register_is_chosen_by_number_and_then_read_or_written() {
        let mut vga = vga();
        vga.write(0x3C4, 0x02);
        vga.write(0x3C5, 0x0F);
        vga.write(0x3C4, 0x04);
        vga.write(0x3C5, 0x06);

        assert_eq!(vga.read(0x3C4), 0x04);
        assert_eq!(vga.read(0x3C5), 0x06);
        vga.write(0x3C4, 0x02);
        assert_eq!(vga.read(0x3C5), 0x0F);
    }

    #[test]
    fn the_graphics_controller_is_at_3ce_and_3cf() {
        let mut vga = vga();
        vga.write(0x3CE, 0x08);
        vga.write(0x3CF, 0xFF);
        vga.write(0x3CE, 0x05);
        vga.write(0x3CF, 0x10);

        assert_eq!(vga.read(0x3CE), 0x05);
        assert_eq!(vga.read(0x3CF), 0x10);
        vga.write(0x3CE, 0x08);
        assert_eq!(vga.read(0x3CF), 0xFF);
    }

    #[test]
    fn a_register_number_with_nothing_behind_it_reads_zero_and_takes_nothing() {
        let mut vga = vga();
        let before = vga.clone();

        // The sequencer has five registers, numbered from zero.
        vga.write(0x3C4, 0x05);
        vga.write(0x3C5, 0xAA);

        assert_eq!(vga.read(0x3C5), 0x00);
        vga.write(0x3C4, 0x00);
        assert_eq!(vga, before);
    }

    #[test]
    fn the_crt_controller_is_at_3d4_when_set_for_color() {
        let mut vga = vga();
        vga.write(0x3D4, 0x0E);
        vga.write(0x3D5, 0x12);
        vga.write(0x3D4, 0x0F);
        vga.write(0x3D5, 0x34);

        assert_eq!(vga.read(0x3D4), 0x0F);
        assert_eq!(vga.read(0x3D5), 0x34);
        vga.write(0x3D4, 0x0E);
        assert_eq!(vga.read(0x3D5), 0x12);

        // Nothing answers at the monochrome addresses.
        assert_eq!(vga.read(0x3B4), 0xFF);
        assert_eq!(vga.read(0x3B5), 0xFF);
        assert_eq!(vga.read(0x3BA), 0xFF);
    }

    #[test]
    fn the_crt_controller_is_at_3b4_when_set_for_monochrome() {
        let mut vga = Vga::new();
        vga.write(0x3B4, 0x0A);
        vga.write(0x3B5, 0x0D);

        assert_eq!(vga.read(0x3B4), 0x0A);
        assert_eq!(vga.read(0x3B5), 0x0D);
        assert_eq!(vga.read(0x3D4), 0xFF);
        assert_eq!(vga.read(0x3D5), 0xFF);
        assert_eq!(vga.read(0x3DA), 0xFF);

        // Changing over moves the same registers to the other address.
        vga.write(0x3C2, 0x01);
        assert_eq!(vga.read(0x3D4), 0x0A);
        assert_eq!(vga.read(0x3D5), 0x0D);
    }

    #[test]
    fn writes_to_the_wrong_crt_controller_address_go_nowhere() {
        let mut vga = vga();
        let before = vga.clone();

        vga.write(0x3B4, 0x0A);
        vga.write(0x3B5, 0x0D);
        vga.write(0x3BA, 0x01);

        assert_eq!(vga, before);
    }

    /// Writes one of the CRT controller's registers.
    fn write_crtc(vga: &mut Vga, number: u8, value: u8) {
        vga.write(0x3D4, number);
        vga.write(0x3D5, value);
    }

    /// Reads one of the CRT controller's registers.
    fn read_crtc(vga: &mut Vga, number: u8) -> u8 {
        vga.write(0x3D4, number);
        vga.read(0x3D5)
    }

    #[test]
    fn the_protect_bit_locks_the_first_seven_timing_registers() {
        let mut vga = vga();
        for number in 0..=7 {
            write_crtc(&mut vga, number, 0x40 + number);
        }
        write_crtc(&mut vga, 0x11, 0x80);

        for number in 0..=6 {
            write_crtc(&mut vga, number, 0xFF);
            assert_eq!(read_crtc(&mut vga, number), 0x40 + number);
        }
        // The registers after them are not locked.
        write_crtc(&mut vga, 0x08, 0xFF);
        assert_eq!(read_crtc(&mut vga, 0x08), 0xFF);
    }

    #[test]
    fn one_bit_of_the_overflow_register_gets_past_the_protect_bit() {
        let mut vga = vga();
        write_crtc(&mut vga, 0x07, 0x0F);
        write_crtc(&mut vga, 0x11, 0x80);

        write_crtc(&mut vga, 0x07, 0xF0);
        assert_eq!(read_crtc(&mut vga, 0x07), 0x1F);

        write_crtc(&mut vga, 0x07, 0x00);
        assert_eq!(read_crtc(&mut vga, 0x07), 0x0F);
    }

    #[test]
    fn clearing_the_protect_bit_unlocks_the_timing_registers() {
        let mut vga = vga();
        write_crtc(&mut vga, 0x11, 0x80);
        write_crtc(&mut vga, 0x00, 0x5F);
        assert_eq!(read_crtc(&mut vga, 0x00), 0x00);

        write_crtc(&mut vga, 0x11, 0x00);
        write_crtc(&mut vga, 0x00, 0x5F);
        assert_eq!(read_crtc(&mut vga, 0x00), 0x5F);
    }

    #[test]
    fn the_attribute_controller_takes_a_number_and_then_a_value_on_one_port() {
        let mut vga = vga();
        vga.write(0x3C0, 0x10);
        vga.write(0x3C0, 0x0C);
        vga.write(0x3C0, 0x14);
        vga.write(0x3C0, 0x05);

        assert_eq!(vga.read(0x3C0), 0x14);
        assert_eq!(vga.read(0x3C1), 0x05);
        vga.write(0x3C0, 0x10);
        assert_eq!(vga.read(0x3C1), 0x0C);
    }

    #[test]
    fn reading_the_status_register_makes_the_attribute_controller_expect_a_number() {
        let mut vga = vga();
        // One byte in, the controller is waiting for a value.
        vga.write(0x3C0, 0x11);

        vga.read(0x3DA);
        vga.write(0x3C0, 0x12);
        vga.write(0x3C0, 0x0F);

        assert_eq!(vga.read(0x3C1), 0x0F);
        vga.read(0x3DA);
        vga.write(0x3C0, 0x11);
        assert_eq!(vga.read(0x3C1), 0x00);
    }

    #[test]
    fn a_palette_register_keeps_six_bits() {
        let mut vga = vga();
        vga.write(0x3C0, 0x06);
        vga.write(0x3C0, 0xD4);

        assert_eq!(vga.read(0x3C1), 0x14);
    }

    #[test]
    fn the_bit_above_the_attribute_register_number_is_kept_but_does_not_choose() {
        let mut vga = vga();
        vga.write(0x3C0, 0x02);
        vga.write(0x3C0, 0x2A);

        // The same register, with the palette switched back to being
        // used.
        vga.write(0x3C0, 0x22);

        assert_eq!(vga.read(0x3C0), 0x22);
        assert_eq!(vga.read(0x3C1), 0x2A);
    }

    #[test]
    fn an_attribute_register_number_with_nothing_behind_it_reads_zero() {
        let mut vga = vga();
        vga.write(0x3C0, 0x15);
        vga.write(0x3C0, 0xAA);

        assert_eq!(vga.read(0x3C1), 0x00);
    }

    #[test]
    fn the_color_table_is_at_3c6_to_3c9() {
        let mut vga = vga();
        vga.write(0x3C6, 0xFF);
        vga.write(0x3C8, 0x07);
        vga.write(0x3C9, 42);
        vga.write(0x3C9, 42);
        vga.write(0x3C9, 42);

        assert_eq!(vga.dac().color(7), [42, 42, 42]);
        assert_eq!(vga.read(0x3C6), 0xFF);
        assert_eq!(vga.read(0x3C8), 0x08);

        vga.write(0x3C7, 0x07);
        assert_eq!(vga.read(0x3C7), 0x00);
        assert_eq!(vga.read(0x3C9), 42);
    }

    #[test]
    fn the_feature_control_register_is_written_at_3da_and_read_at_3ca() {
        let mut vga = vga();
        vga.write(0x3DA, 0x03);

        assert_eq!(vga.read(0x3CA), 0x03);
    }

    /// A VGA whose beam is at the given line, the given number of dots
    /// across.
    fn beam_at(line: u64, across: u64) -> Vga {
        let mut vga = vga();
        vga.dot = line * vga.timing.line + across;
        vga
    }

    #[test]
    fn the_status_register_says_when_a_line_is_being_drawn() {
        assert_eq!(beam_at(0, 0).read(0x3DA), 0x00);
        assert_eq!(beam_at(0, 719).read(0x3DA), 0x00);
        // Off the right edge, until the next line starts.
        assert_eq!(beam_at(0, 720).read(0x3DA), 0x01);
        assert_eq!(beam_at(0, 899).read(0x3DA), 0x01);
        assert_eq!(beam_at(1, 0).read(0x3DA), 0x00);
    }

    #[test]
    fn nothing_is_drawn_below_the_last_line_of_the_picture() {
        assert_eq!(beam_at(399, 0).read(0x3DA), 0x00);
        assert_eq!(beam_at(400, 0).read(0x3DA), 0x01);
        assert_eq!(beam_at(448, 0).read(0x3DA), 0x01);
    }

    #[test]
    fn the_status_register_says_when_the_vertical_retrace_is_on() {
        assert_eq!(beam_at(411, 899).read(0x3DA), 0x01);
        assert_eq!(beam_at(412, 0).read(0x3DA), 0x09);
        assert_eq!(beam_at(413, 899).read(0x3DA), 0x09);
        assert_eq!(beam_at(414, 0).read(0x3DA), 0x01);
    }

    #[test]
    fn the_beam_moves_a_little_under_six_dots_a_cycle() {
        let mut vga = vga();
        vga.advance(1);
        assert_eq!(vga.dot, 5);

        // The parts of a dot left over add up.
        vga.advance(1);
        assert_eq!(vga.dot, 11);

        vga.advance(26_248);
        assert_eq!(vga.dot, 155_771);
        assert_eq!(vga.part_dot, 0);
    }

    #[test]
    fn a_frame_is_counted_when_the_vertical_retrace_starts() {
        let mut vga = beam_at(411, 899);
        assert_eq!(vga.frames(), 0);

        vga.advance(1);

        assert_eq!(vga.frames(), 1);
        assert_eq!(vga.read(0x3DA), 0x09);

        // And not again until the beam comes back around to it.
        vga.advance(68_000);
        assert_eq!(vga.frames(), 1);
        vga.advance(100);
        assert_eq!(vga.frames(), 2);
    }

    #[test]
    fn after_the_last_line_the_next_frame_starts() {
        let mut vga = beam_at(448, 899);
        assert_eq!(vga.read(0x3DA), 0x01);

        vga.advance(1);

        // The beam is drawing the top line again.
        assert_eq!(vga.dot, 4);
        assert_eq!(vga.read(0x3DA), 0x00);
    }

    #[test]
    fn there_are_a_little_over_seventy_frames_a_second() {
        let mut vga = vga();
        // One second of the processor's 4.77 MHz clock, a small step at
        // a time, the way the emulator lets time pass.
        let mut cycles = 0;
        while cycles < 4_772_727 {
            vga.advance(12);
            cycles += 12;
        }

        assert_eq!(vga.frames(), 70);
    }

    #[test]
    fn many_frames_going_by_at_once_are_all_counted() {
        let mut vga = vga();
        // Ten seconds in one call.
        vga.advance(47_727_270);

        assert_eq!(vga.frames(), 700);
    }

    /// A VGA with its timing registers set as the BIOS sets them for
    /// 640 by 480 in sixteen colors.
    fn with_480_lines() -> Vga {
        let mut vga = vga();
        vga.write(0x3C2, 0xE3);
        vga.write(0x3C4, 0x01);
        vga.write(0x3C5, 0x01);
        for (number, value) in [
            (0x00, 0x5F),
            (0x01, 0x4F),
            (0x06, 0x0B),
            (0x07, 0x3E),
            (0x10, 0xEA),
            (0x11, 0x8C),
            (0x12, 0xDF),
        ] {
            write_crtc(&mut vga, number, value);
        }
        vga
    }

    #[test]
    fn a_480_line_mode_has_sixty_frames_a_second() {
        let mut vga = with_480_lines();
        let mut cycles = 0;
        while cycles < 4_772_727 {
            vga.advance(12);
            cycles += 12;
        }

        assert_eq!(vga.frames(), 60);
    }

    #[test]
    fn the_status_register_follows_the_timing_registers() {
        let mut vga = with_480_lines();
        let mut at = |line: u64, across: u64| {
            vga.dot = line * 800 + across;
            vga.read(0x3DA)
        };

        assert_eq!(at(0, 639), 0x00);
        assert_eq!(at(0, 640), 0x01);
        assert_eq!(at(479, 0), 0x00);
        assert_eq!(at(480, 0), 0x01);
        assert_eq!(at(490, 0), 0x09);
        assert_eq!(at(491, 799), 0x09);
        assert_eq!(at(492, 0), 0x01);
        assert_eq!(at(524, 799), 0x01);
    }

    #[test]
    fn a_shorter_frame_brings_the_beam_back_inside_it() {
        // Deep in a 525-line frame, the program asks for one of 449
        // lines.
        let mut vga = with_480_lines();
        vga.dot = 500 * 800;

        write_crtc(&mut vga, 0x11, 0x0C);
        write_crtc(&mut vga, 0x10, 0x9C);
        write_crtc(&mut vga, 0x06, 0xBF);
        write_crtc(&mut vga, 0x07, 0x1F);

        assert_eq!(vga.dot, 51 * 800);
        vga.advance(100_000);
        assert_eq!(vga.frames(), 1);
    }

    #[test]
    fn time_passing_changes_no_register() {
        let mut vga = vga();
        vga.write(0x3D4, 0x0A);
        vga.write(0x3D5, 0x0D);

        vga.advance(100_000);

        assert_eq!(vga.read(0x3D4), 0x0A);
        assert_eq!(vga.read(0x3D5), 0x0D);
        assert_eq!(vga.read(0x3CC), 0x01);
    }

    #[test]
    fn ports_the_adapter_does_not_use_read_as_unconnected() {
        let mut vga = vga();
        let before = vga.clone();

        for port in [0x3B0, 0x3C3, 0x3CB, 0x3CD, 0x3D0, 0x3D6, 0x3D9, 0x3DB] {
            vga.write(port, 0x55);
            assert_eq!(vga.read(port), 0xFF, "port {port:03X}h");
        }
        assert_eq!(vga, before);
    }

    // --- How memory is reached ---------------------------------------------

    fn set(vga: &mut Vga, index_port: u16, register: u8, value: u8) {
        vga.write(index_port, register);
        vga.write(index_port + 1, value);
    }

    #[test]
    fn at_power_on_the_planes_are_not_in_use() {
        let vga = Vga::new();
        // With every register zero, the window would be the wide one.
        assert_eq!(
            vga.access(),
            Access {
                wide: true,
                ..Access::default()
            }
        );
        assert!(!vga.access().planar);
    }

    #[test]
    fn the_planes_are_in_use_in_a_graphics_mode_mapped_at_a0000() {
        let mut vga = Vga::new();
        // Graphics, 64 KB at A0000h: what the sixteen-color modes set.
        set(&mut vga, GRAPHICS_INDEX, 6, 0x05);
        assert!(vga.access().planar);
        assert!(!vga.access().wide);
        // Graphics, 128 KB at A0000h.
        set(&mut vga, GRAPHICS_INDEX, 6, 0x01);
        assert!(vga.access().planar);
        assert!(vga.access().wide);
        // Text at B8000h, and the CGA's graphics modes there.
        set(&mut vga, GRAPHICS_INDEX, 6, 0x0E);
        assert!(!vga.access().planar);
        set(&mut vga, GRAPHICS_INDEX, 6, 0x0F);
        assert!(!vga.access().planar);
        // Text mapped at A0000h is still text.
        set(&mut vga, GRAPHICS_INDEX, 6, 0x04);
        assert!(!vga.access().planar);
    }

    #[test]
    fn the_registers_are_read_into_their_fields() {
        let mut vga = Vga::new();
        set(&mut vga, SEQUENCER_INDEX, 2, 0xF5);
        set(&mut vga, SEQUENCER_INDEX, 4, 0x0E);
        set(&mut vga, GRAPHICS_INDEX, 0, 0xFA);
        set(&mut vga, GRAPHICS_INDEX, 1, 0xF3);
        set(&mut vga, GRAPHICS_INDEX, 2, 0xF9);
        set(&mut vga, GRAPHICS_INDEX, 3, 0b0001_0101);
        set(&mut vga, GRAPHICS_INDEX, 4, 0xFE);
        set(&mut vga, GRAPHICS_INDEX, 5, 0b0100_1010);
        set(&mut vga, GRAPHICS_INDEX, 7, 0xF7);
        set(&mut vga, GRAPHICS_INDEX, 8, 0x3C);
        assert_eq!(
            vga.access(),
            Access {
                planar: false,
                wide: true,
                chain_4: true,
                plane_mask: 0x5,
                write_mode: 2,
                read_compares: true,
                read_plane: 2,
                set_reset: 0xA,
                enable_set_reset: 0x3,
                color_compare: 0x9,
                color_dont_care: 0x7,
                rotate: 5,
                function: Function::Or,
                bit_mask: 0x3C,
            }
        );
    }

    #[test]
    fn the_four_functions_have_their_numbers() {
        let mut vga = Vga::new();
        let expected = [
            Function::Replace,
            Function::And,
            Function::Or,
            Function::Xor,
        ];
        for (number, function) in expected.into_iter().enumerate() {
            set(&mut vga, GRAPHICS_INDEX, 3, (number as u8) << 3);
            assert_eq!(vga.access().function, function);
        }
    }

    #[test]
    fn the_settings_are_handed_over_once_after_a_change() {
        let mut vga = Vga::new();
        assert_eq!(vga.take_access(), None);
        set(&mut vga, GRAPHICS_INDEX, 8, 0xFF);
        assert_eq!(vga.take_access().map(|access| access.bit_mask), Some(0xFF));
        assert_eq!(vga.take_access(), None);
        set(&mut vga, SEQUENCER_INDEX, 2, 0x0F);
        assert!(vga.take_access().is_some());
        // Choosing a register is not changing one, and neither is
        // writing to another part of the card.
        vga.write(GRAPHICS_INDEX, 3);
        vga.write(SEQUENCER_INDEX, 1);
        vga.write(MISC_WRITE, 0x67);
        assert_eq!(vga.take_access(), None);
    }
}
