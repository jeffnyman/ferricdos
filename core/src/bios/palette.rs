//! The color functions: functions 0Bh and 10h of interrupt 10h.
//!
//! A color on a VGA goes through two tables on its way to the screen.
//! What is in video memory is a small number, at most sixteen
//! different ones outside mode 13h. The attribute controller's
//! palette turns each of those into a number from 0 to 63, and the
//! color table turns that into amounts of red, green and blue. A
//! program changes colors by changing either table. These functions
//! are the BIOS's way of doing that, for programs that would sooner
//! not write the ports themselves, and they work through the same
//! ports a program would use.
//!
//! Function 0Bh is older than both tables. On the first color adapter
//! it chose the background color and one of two sets of three colors
//! for the four-color graphics modes. Here it does the same thing by
//! setting the palette.
//!
//! What each function takes and returns follows the interrupt 10h
//! entries for functions 0Bh and 10h in Ralf Brown's Interrupt List.
//! The registers follow the FreeVGA Project's "Attribute Controller
//! Registers" and "DAC Operation" pages.
//!
//! Three things here are choices of mine where those are silent:
//!
//! - Which palette values function 0Bh uses for the first color
//!   adapter's colors. They are the ones that give the colors IBM's
//!   Color Graphics Adapter reference names: green, red and brown, or
//!   cyan, magenta and white, each plain or bright.
//! - Function 0Bh changes nothing but the border in mode 6, where on
//!   the first color adapter it chose the color of the dots.
//! - Function 101Bh, which turns colors to grays, rounds to the
//!   nearest shade.

use super::data_area;
use super::video::{self, CGA_MONITOR_PALETTE, Colors, EGA_PALETTE, Kind};
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::io::{IoBus, Ports};
use crate::memory::{Memory, physical_address};

/// The attribute controller's port, the port its registers are read
/// through, and the status port, which when read makes the controller
/// take the next byte as a register number.
const ATTRIBUTE: u16 = 0x3C0;
const ATTRIBUTE_READ: u16 = 0x3C1;
const STATUS: u16 = 0x3DA;

/// Added to a register number to keep the palette in use while the
/// register is reached.
const PALETTE_IN_USE: u8 = 0x20;

/// The attribute controller's registers past the palette.
const MODE_CONTROL: u8 = 0x10;
const OVERSCAN: u8 = 0x11;
const COLOR_SELECT: u8 = 0x14;
const LAST_REGISTER: u8 = COLOR_SELECT;

/// In the mode control register: the top bit of a text attribute
/// makes the character blink, and the color table is used as sixteen
/// groups of sixteen colors and not four of 64.
const BLINK: u8 = 0x08;
const SIXTEEN_GROUPS: u8 = 0x80;

/// The color table's ports: the mask, where to start reading, where
/// to start writing, and the data.
const DAC_MASK: u16 = 0x3C6;
const DAC_READ_INDEX: u16 = 0x3C7;
const DAC_WRITE_INDEX: u16 = 0x3C8;
const DAC_DATA: u16 = 0x3C9;

/// In the data area's copy of the first color adapter's mode
/// register: the top bit of an attribute blinks.
const MODE_COPY_BLINK: u8 = 0x20;

/// In its copy of that adapter's color register: the background or
/// border color, whether the three colors are the bright ones, and
/// which set of three they are.
const COLOR_COPY_BACKGROUND: u8 = 0x0F;
const COLOR_COPY_BRIGHT: u8 = 0x10;
const COLOR_COPY_SET: u8 = 0x20;

/// Function 0Bh of interrupt 10h: the colors of the first color
/// adapter.
///
/// With `which` 0, `value` is the color of the border, which in the
/// four-color modes is the background color as well, and one more bit
/// that makes the other three colors bright. With `which` 1, `value`
/// chooses which three colors they are.
pub(super) fn set_cga_colors(mem: &mut Memory, ports: &mut Ports, which: u8, value: u8) {
    let place = data_area::address(data_area::COLOR_REGISTER_COPY);
    let old = mem.read_u8(place);
    let new = match which {
        0 => old & COLOR_COPY_SET | value & (COLOR_COPY_BACKGROUND | COLOR_COPY_BRIGHT),
        1 => old & !COLOR_COPY_SET | if value & 1 != 0 { COLOR_COPY_SET } else { 0 },
        _ => return,
    };
    mem.write_u8(place, new);

    // The palette's numbers for the sixteen colors differ with the
    // colors the mode loaded.
    let mode = video::current_mode(mem);
    let background = usize::from(new & COLOR_COPY_BACKGROUND);
    let background = match mode.colors {
        Colors::Ega => EGA_PALETTE[background],
        Colors::CgaMonitor => CGA_MONITOR_PALETTE[background],
        Colors::Vga => background as u8,
    };
    write_attribute(ports, OVERSCAN, background);

    if mode.kind == Kind::CgaGraphics && mode.columns == 40 {
        let set = if new & COLOR_COPY_SET != 0 {
            [3, 5, 7]
        } else {
            [2, 4, 6]
        };
        let bright = usize::from(new & COLOR_COPY_BRIGHT != 0) * 8;
        write_attribute(ports, 0, background);
        for (number, color) in (1..).zip(set) {
            write_attribute(ports, number, CGA_MONITOR_PALETTE[color + bright]);
        }
    }
}

/// Function 10h of interrupt 10h: the palette and the color table. A
/// function this does not have returns with nothing changed.
pub(super) fn palette_service(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let bh = cpu.regs.get8(Reg8::BH);
    let bl = cpu.regs.get8(Reg8::BL);
    let bx = cpu.regs.get16(Reg16::BX);
    let cx = cpu.regs.get16(Reg16::CX);
    let table = (cpu.regs.seg(SegReg::ES), cpu.regs.get16(Reg16::DX));
    let at = |offset: u16| physical_address(table.0, table.1.wrapping_add(offset));

    match cpu.regs.get8(Reg8::AL) {
        0x00 if bl <= LAST_REGISTER => write_attribute(ports, bl, bh),
        0x01 => write_attribute(ports, OVERSCAN, bh),
        // The sixteen palette registers and then the border.
        0x02 => {
            for number in 0..16 {
                write_attribute(ports, number, mem.read_u8(at(u16::from(number))));
            }
            write_attribute(ports, OVERSCAN, mem.read_u8(at(16)));
        }
        0x03 => {
            let blink = bl & 1 != 0;
            let mode = read_attribute(ports, MODE_CONTROL);
            write_attribute(ports, MODE_CONTROL, with(mode, BLINK, blink));
            let copy = data_area::address(data_area::MODE_REGISTER_COPY);
            mem.write_u8(copy, with(mem.read_u8(copy), MODE_COPY_BLINK, blink));
        }
        0x07 if bl <= LAST_REGISTER => cpu.regs.set8(Reg8::BH, read_attribute(ports, bl)),
        0x08 => cpu.regs.set8(Reg8::BH, read_attribute(ports, OVERSCAN)),
        0x09 => {
            for number in 0..16 {
                mem.write_u8(at(u16::from(number)), read_attribute(ports, number));
            }
            mem.write_u8(at(16), read_attribute(ports, OVERSCAN));
        }
        0x10 => {
            let color = [
                cpu.regs.get8(Reg8::DH),
                cpu.regs.get8(Reg8::CH),
                cpu.regs.get8(Reg8::CL),
            ];
            write_color(ports, bx as u8, color);
        }
        0x12 => {
            for step in 0..cx {
                let color = [0, 1, 2].map(|part| mem.read_u8(at(step.wrapping_mul(3) + part)));
                write_color(ports, bx.wrapping_add(step) as u8, color);
            }
        }
        // How the color table is divided up, and which part of it is
        // in use.
        0x13 => match bl {
            0 => {
                let mode = read_attribute(ports, MODE_CONTROL);
                write_attribute(ports, MODE_CONTROL, with(mode, SIXTEEN_GROUPS, bh & 1 != 0));
            }
            1 => {
                let sixteen = read_attribute(ports, MODE_CONTROL) & SIXTEEN_GROUPS != 0;
                let select = if sixteen { bh & 0x0F } else { (bh & 0x03) << 2 };
                write_attribute(ports, COLOR_SELECT, select);
            }
            _ => {}
        },
        0x15 => {
            let [red, green, blue] = read_color(ports, bl);
            cpu.regs.set8(Reg8::DH, red);
            cpu.regs.set8(Reg8::CH, green);
            cpu.regs.set8(Reg8::CL, blue);
        }
        0x17 => {
            for step in 0..cx {
                let color = read_color(ports, bx.wrapping_add(step) as u8);
                for (part, amount) in (0..).zip(color) {
                    mem.write_u8(at(step.wrapping_mul(3) + part), amount);
                }
            }
        }
        0x18 => ports.write_u8(DAC_MASK, bl),
        0x19 => cpu.regs.set8(Reg8::BL, ports.read_u8(DAC_MASK)),
        0x1A => {
            let sixteen = read_attribute(ports, MODE_CONTROL) & SIXTEEN_GROUPS != 0;
            let select = read_attribute(ports, COLOR_SELECT);
            cpu.regs.set8(Reg8::BL, u8::from(sixteen));
            let group = if sixteen {
                select & 0x0F
            } else {
                select >> 2 & 0x03
            };
            cpu.regs.set8(Reg8::BH, group);
        }
        // Turns colors into the grays that are as bright to the eye:
        // 30 parts red, 59 green and 11 blue.
        0x1B => {
            for step in 0..cx {
                let entry = bx.wrapping_add(step) as u8;
                let [red, green, blue] = read_color(ports, entry).map(u32::from);
                let gray = ((red * 30 + green * 59 + blue * 11 + 50) / 100) as u8;
                write_color(ports, entry, [gray; 3]);
            }
        }
        _ => {}
    }
}

/// A byte with one of its bits set or cleared.
fn with(byte: u8, bit: u8, set: bool) -> u8 {
    if set { byte | bit } else { byte & !bit }
}

/// Reads one of the attribute controller's registers.
fn read_attribute(ports: &mut Ports, number: u8) -> u8 {
    ports.read_u8(STATUS);
    ports.write_u8(ATTRIBUTE, number | PALETTE_IN_USE);
    let value = ports.read_u8(ATTRIBUTE_READ);
    ports.read_u8(STATUS);
    value
}

/// Writes one of the attribute controller's registers, and leaves the
/// controller with the palette in use and expecting a register
/// number.
fn write_attribute(ports: &mut Ports, number: u8, value: u8) {
    ports.read_u8(STATUS);
    ports.write_u8(ATTRIBUTE, number);
    ports.write_u8(ATTRIBUTE, value);
    ports.write_u8(ATTRIBUTE, PALETTE_IN_USE);
    ports.read_u8(STATUS);
}

/// The red, green and blue of an entry of the color table.
fn read_color(ports: &mut Ports, entry: u8) -> [u8; 3] {
    ports.write_u8(DAC_READ_INDEX, entry);
    [0; 3].map(|_| ports.read_u8(DAC_DATA))
}

/// Sets an entry of the color table.
fn write_color(ports: &mut Ports, entry: u8, color: [u8; 3]) {
    ports.write_u8(DAC_WRITE_INDEX, entry);
    for amount in color {
        ports.write_u8(DAC_DATA, amount);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios::testing::{Machine, call, in_mode, shown};

    /// Points ES at a segment, for the functions that take a table at
    /// ES:DX.
    fn set_es(machine: &mut Machine, segment: u16) {
        machine.0.regs.set_seg(SegReg::ES, segment);
    }

    /// The sixteen palette registers, read through the ports.
    fn palette(machine: &mut Machine) -> Vec<u8> {
        (0..16)
            .map(|number| read_attribute(&mut machine.2, number))
            .collect()
    }

    #[test]
    fn a_palette_register_is_set_and_read_back() {
        let mut machine = in_mode(0x12);

        // Color 1 becomes entry 3Fh of the color table, bright white.
        call(&mut machine, 0x1000, 0x3F01, 0, 0);

        assert_eq!(call(&mut machine, 0x1007, 0x0001, 0, 0)[1], 0x3F01);
        call(&mut machine, 0x0C01, 0, 0, 0);
        assert_eq!(shown(&mut machine, 0, 0), 0xFFFF_FFFF);
    }

    #[test]
    fn the_border_color_is_set_and_read_back() {
        let mut machine = in_mode(0x03);

        call(&mut machine, 0x1001, 0x2A00, 0, 0);

        assert_eq!(call(&mut machine, 0x1008, 0, 0, 0)[1], 0x2A00);
        assert_eq!(read_attribute(&mut machine.2, OVERSCAN), 0x2A);
    }

    #[test]
    fn the_whole_palette_is_set_and_read_from_a_table() {
        let mut machine = in_mode(0x12);
        let table: Vec<u8> = (0..17).map(|n| 0x3F - n).collect();
        machine.1.load(0x20010, &table);
        set_es(&mut machine, 0x2000);

        call(&mut machine, 0x1002, 0, 0, 0x0010);

        assert_eq!(palette(&mut machine), table[..16]);
        assert_eq!(read_attribute(&mut machine.2, OVERSCAN), table[16]);

        // And back out, to somewhere else.
        call(&mut machine, 0x1009, 0, 0, 0x0100);
        let read: Vec<u8> = (0..17).map(|n| machine.1.read_u8(0x20100 + n)).collect();
        assert_eq!(read, table);
    }

    #[test]
    fn the_palette_stays_in_use_after_a_register_is_read_or_written() {
        let mut machine = in_mode(0x03);

        call(&mut machine, 0x1000, 0x0105, 0, 0);
        call(&mut machine, 0x1007, 0x0005, 0, 0);

        // The bit that keeps the palette in use is in the controller's
        // register number.
        assert_eq!(
            machine.2.read_u8(ATTRIBUTE) & PALETTE_IN_USE,
            PALETTE_IN_USE
        );
    }

    #[test]
    fn blinking_is_turned_off_and_on() {
        let mut machine = in_mode(0x03);
        assert_eq!(read_attribute(&mut machine.2, MODE_CONTROL) & BLINK, BLINK);

        call(&mut machine, 0x1003, 0x0000, 0, 0);
        assert_eq!(read_attribute(&mut machine.2, MODE_CONTROL) & BLINK, 0);
        assert_eq!(machine.1.read_u8(0x00465) & 0x20, 0);

        call(&mut machine, 0x1003, 0x0001, 0, 0);
        assert_eq!(read_attribute(&mut machine.2, MODE_CONTROL) & BLINK, BLINK);
        assert_eq!(machine.1.read_u8(0x00465) & 0x20, 0x20);
    }

    #[test]
    fn an_entry_of_the_color_table_is_set_and_read_back() {
        let mut machine = in_mode(0x13);
        call(&mut machine, 0x0C01, 0, 0, 0);

        // Entry 1 becomes 3Fh of red, 20h of green and none of blue.
        call(&mut machine, 0x1010, 0x0001, 0x2000, 0x3F00);

        let [_, _, cx, dx] = call(&mut machine, 0x1015, 0x0001, 0, 0);
        assert_eq!((dx >> 8, cx), (0x3F, 0x2000));
        assert_eq!(shown(&mut machine, 0, 0), 0xFFFF_8200);
    }

    #[test]
    fn a_run_of_the_color_table_is_set_and_read_from_a_table() {
        let mut machine = in_mode(0x13);
        let table = [0x01, 0x02, 0x03, 0x11, 0x12, 0x13, 0x21, 0x22, 0x23];
        machine.1.load(0x20000, &table);
        set_es(&mut machine, 0x2000);

        // Three entries from 40h.
        call(&mut machine, 0x1012, 0x0040, 3, 0x0000);

        assert_eq!(read_color(&mut machine.2, 0x40), [0x01, 0x02, 0x03]);
        assert_eq!(read_color(&mut machine.2, 0x42), [0x21, 0x22, 0x23]);
        // The entry after them is as the mode left it.
        assert_ne!(read_color(&mut machine.2, 0x43), [0x00; 3]);

        call(&mut machine, 0x1017, 0x0040, 3, 0x0100);
        let read: Vec<u8> = (0..9).map(|n| machine.1.read_u8(0x20100 + n)).collect();
        assert_eq!(read, table);
    }

    #[test]
    fn the_color_table_can_be_used_in_groups_of_64_or_of_16() {
        let mut machine = in_mode(0x12);

        // Groups of 64, and the third of the four.
        call(&mut machine, 0x1013, 0x0000, 0, 0);
        call(&mut machine, 0x1013, 0x0201, 0, 0);
        assert_eq!(read_attribute(&mut machine.2, COLOR_SELECT), 0x08);
        assert_eq!(call(&mut machine, 0x101A, 0, 0, 0)[1], 0x0200);

        // Groups of sixteen, and the eleventh of them.
        call(&mut machine, 0x1013, 0x0100, 0, 0);
        call(&mut machine, 0x1013, 0x0A01, 0, 0);
        assert_eq!(
            read_attribute(&mut machine.2, MODE_CONTROL) & SIXTEEN_GROUPS,
            SIXTEEN_GROUPS
        );
        assert_eq!(read_attribute(&mut machine.2, COLOR_SELECT), 0x0A);
        assert_eq!(call(&mut machine, 0x101A, 0, 0, 0)[1], 0x0A01);
    }

    #[test]
    fn a_group_of_the_color_table_changes_what_is_on_the_screen() {
        let mut machine = in_mode(0x12);
        call(&mut machine, 0x0C01, 0, 0, 0);
        // Color 1 is entry 1. In the second group of 64 that is entry
        // 41h, which is made pure green here.
        call(&mut machine, 0x1010, 0x0041, 0x3F00, 0x0000);
        assert_ne!(shown(&mut machine, 0, 0), 0xFF00_FF00);

        call(&mut machine, 0x1013, 0x0101, 0, 0);

        assert_eq!(shown(&mut machine, 0, 0), 0xFF00_FF00);
    }

    #[test]
    fn the_color_tables_mask_is_set_and_read_back() {
        let mut machine = in_mode(0x13);

        call(&mut machine, 0x1018, 0x000F, 0, 0);

        assert_eq!(call(&mut machine, 0x1019, 0, 0, 0)[1], 0x000F);
    }

    #[test]
    fn colors_are_turned_to_grays_of_the_same_brightness() {
        let mut machine = in_mode(0x13);
        write_color(&mut machine.2, 0x40, [0x3F, 0x00, 0x00]);
        write_color(&mut machine.2, 0x41, [0x00, 0x3F, 0x00]);
        write_color(&mut machine.2, 0x42, [0x00, 0x00, 0x3F]);
        write_color(&mut machine.2, 0x43, [0x3F, 0x3F, 0x3F]);
        write_color(&mut machine.2, 0x44, [0x3F, 0x00, 0x00]);

        call(&mut machine, 0x101B, 0x0040, 4, 0);

        // 30, 59 and 11 hundredths of 63, to the nearest.
        assert_eq!(read_color(&mut machine.2, 0x40), [19; 3]);
        assert_eq!(read_color(&mut machine.2, 0x41), [37; 3]);
        assert_eq!(read_color(&mut machine.2, 0x42), [7; 3]);
        assert_eq!(read_color(&mut machine.2, 0x43), [63; 3]);
        // The one past the count is left alone.
        assert_eq!(read_color(&mut machine.2, 0x44), [0x3F, 0x00, 0x00]);
    }

    #[test]
    fn the_four_color_modes_start_with_the_bright_cyan_magenta_and_white() {
        let mut machine = in_mode(0x04);

        assert_eq!(palette(&mut machine)[..4], [0x00, 0x13, 0x15, 0x17]);
        assert_eq!(machine.1.read_u8(0x00466), 0x30);
    }

    #[test]
    fn function_0b_chooses_between_the_two_sets_of_three_colors() {
        let mut machine = in_mode(0x04);

        // Green, red and brown, still bright.
        call(&mut machine, 0x0B00, 0x0100, 0, 0);
        assert_eq!(palette(&mut machine)[..4], [0x00, 0x12, 0x14, 0x16]);
        assert_eq!(machine.1.read_u8(0x00466), 0x10);

        call(&mut machine, 0x0B00, 0x0101, 0, 0);
        assert_eq!(palette(&mut machine)[..4], [0x00, 0x13, 0x15, 0x17]);
        assert_eq!(machine.1.read_u8(0x00466), 0x30);
    }

    #[test]
    fn function_0b_sets_the_background_and_the_brightness() {
        let mut machine = in_mode(0x04);
        call(&mut machine, 0x0C02, 0, 0, 0);

        // A blue background, and the three colors not bright.
        call(&mut machine, 0x0B00, 0x0001, 0, 0);

        assert_eq!(palette(&mut machine)[..4], [0x01, 0x03, 0x05, 0x07]);
        assert_eq!(read_attribute(&mut machine.2, OVERSCAN), 0x01);
        assert_eq!(machine.1.read_u8(0x00466), 0x21);
        // The dot of color 2 is plain magenta now, on blue.
        assert_eq!(shown(&mut machine, 0, 0), 0xFFAA_00AA);
        assert_eq!(shown(&mut machine, 2, 0), 0xFF00_00AA);
    }

    #[test]
    fn a_bright_background_is_sixteen_entries_up() {
        let mut machine = in_mode(0x04);

        // Yellow, color 14, with the three colors bright.
        call(&mut machine, 0x0B00, 0x001E, 0, 0);

        assert_eq!(palette(&mut machine)[..4], [0x16, 0x13, 0x15, 0x17]);
    }

    #[test]
    fn in_text_function_0b_sets_only_the_border() {
        let mut machine = in_mode(0x03);
        let before = palette(&mut machine);

        // Brown, which among the EGA's colors is entry 14h.
        call(&mut machine, 0x0B00, 0x0006, 0, 0);

        assert_eq!(palette(&mut machine), before);
        assert_eq!(read_attribute(&mut machine.2, OVERSCAN), 0x14);
    }
}
