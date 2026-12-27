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
//! This follows the register descriptions in the FreeVGA Project's
//! "VGA/SVGA Video Programming" pages ("External Registers", "Sequencer
//! Registers", "CRT Controller Registers", "Graphics Registers",
//! "Attribute Controller Registers" and "Accessing the VGA Registers"),
//! which document the hardware of IBM's Video Graphics Array.

pub mod dac;

use crate::io::UNCONNECTED;
use dac::Dac;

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

    /// Sets the chosen register. A number with no register behind it
    /// takes the value nowhere.
    fn write(&mut self, value: u8) {
        if let Some(register) = self.values.get_mut(self.index as usize) {
            *register = value;
        }
    }
}

/// One VGA: its registers, as a program sees them through the ports.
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
            MISC_WRITE => self.misc_output = value,
            SEQUENCER_INDEX => self.sequencer.index = value,
            SEQUENCER_DATA => self.sequencer.write(value),
            DAC_BASE..=DAC_LAST => self.dac.write((port - DAC_BASE) as u8, value),
            GRAPHICS_INDEX => self.graphics.index = value,
            GRAPHICS_DATA => self.graphics.write(value),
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
            return;
        }
        self.crtc.write(value);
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

    /// Reads input status register 1.
    ///
    /// Reading it has a side effect that programs depend on: whatever
    /// the attribute controller's port was expecting, it now expects a
    /// register number. A program cannot ask which turn it is, so this
    /// is how it makes sure.
    fn read_status(&mut self) -> u8 {
        self.attribute_expects_value = false;
        0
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
}
