//! The font functions: function 11h of interrupt 10h.
//!
//! The BIOS draws text in the graphics modes from a font, and it finds
//! the font through an interrupt vector, 43h. That is a vector nothing
//! is ever called through. It is only a place every program knows to
//! look, so a program can point it at a font of its own and have the
//! BIOS draw with that. Vector 1Fh is the same kind of pointer, to
//! the second half of the eight-line font, and is where the graphics
//! modes of the first color adapter look for characters 80h to FFh.
//!
//! The functions here set those two pointers, to a program's font or
//! to one of the three in the ROM, and say where the ROM's fonts are.
//! The other half of function 11h, which loads a font into the adapter
//! for the text modes and with it changes how many rows of text there
//! are, is not done: the adapter draws text from its one built-in
//! font.
//!
//! What each function takes and returns follows the interrupt 10h
//! function 11h entries in Ralf Brown's Interrupt List.

use super::{data_area, rom};
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::memory::Memory;

/// The vector that points at the font the graphics modes draw with,
/// and the one that points at the second half of the eight-line font.
pub(super) const FONT_VECTOR: u8 = 0x43;
const HIGH_FONT_VECTOR: u8 = 0x1F;

/// Function 11h of interrupt 10h. A function this does not have
/// returns with nothing changed.
pub(super) fn font_service(cpu: &mut Cpu, mem: &mut Memory) {
    let bl = cpu.regs.get8(Reg8::BL);
    let dl = cpu.regs.get8(Reg8::DL);
    let given = (cpu.regs.seg(SegReg::ES), cpu.regs.get16(Reg16::BP));

    match cpu.regs.get8(Reg8::AL) {
        0x20 => set_vector(mem, HIGH_FONT_VECTOR, given.0, given.1),
        0x21 => {
            let height = cpu.regs.get16(Reg16::CX);
            use_font(mem, given, height, bl, dl);
        }
        0x22 => use_font(mem, (rom::SEGMENT, rom::MEDIUM_FONT), 14, bl, dl),
        0x23 => use_font(mem, (rom::SEGMENT, rom::SMALL_FONT), 8, bl, dl),
        0x24 => use_font(mem, (rom::SEGMENT, rom::LARGE_FONT), 16, bl, dl),
        0x30 => {
            let font = match cpu.regs.get8(Reg8::BH) {
                0x00 => vector(mem, HIGH_FONT_VECTOR),
                0x01 => vector(mem, FONT_VECTOR),
                0x02 => (rom::SEGMENT, rom::MEDIUM_FONT),
                0x03 => (rom::SEGMENT, rom::SMALL_FONT),
                0x04 => (rom::SEGMENT, rom::SMALL_FONT_HIGH),
                0x06 => (rom::SEGMENT, rom::LARGE_FONT),
                // The characters to draw differently when nine dots
                // wide, at fourteen lines and at sixteen. There are
                // none.
                0x05 | 0x07 => (rom::SEGMENT, rom::NO_ALTERNATES),
                _ => return,
            };
            cpu.regs.set_seg(SegReg::ES, font.0);
            cpu.regs.set16(Reg16::BP, font.1);
            let height = mem.read_u16(data_area::address(data_area::CHARACTER_HEIGHT));
            cpu.regs.set16(Reg16::CX, height);
            let last_row = mem.read_u8(data_area::address(data_area::LAST_ROW));
            cpu.regs.set8(Reg8::DL, last_row);
        }
        _ => {}
    }
}

/// Points an interrupt vector at something.
pub(super) fn set_vector(mem: &mut Memory, interrupt: u8, segment: u16, offset: u16) {
    let place = u32::from(interrupt) * 4;
    mem.write_u16(place, offset);
    mem.write_u16(place + 2, segment);
}

/// What an interrupt vector points at: a segment and an offset.
fn vector(mem: &Memory, interrupt: u8) -> (u16, u16) {
    let place = u32::from(interrupt) * 4;
    (mem.read_u16(place + 2), mem.read_u16(place))
}

/// Makes a font the one the graphics modes draw with, and notes how
/// tall its characters are and how many rows of them the screen
/// holds.
///
/// The program says how many rows there are: 14, 25 or 43 by name, or
/// any number it likes.
fn use_font(mem: &mut Memory, (segment, offset): (u16, u16), height: u16, rows: u8, other: u8) {
    set_vector(mem, FONT_VECTOR, segment, offset);
    mem.write_u16(data_area::address(data_area::CHARACTER_HEIGHT), height);
    let rows = match rows {
        0x01 => 14,
        0x02 => 25,
        0x03 => 43,
        _ => other,
    };
    mem.write_u8(
        data_area::address(data_area::LAST_ROW),
        rows.saturating_sub(1),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios::testing::{Machine, call, in_mode, set_up};
    use crate::vga::font::{GLYPHS, SMALL_GLYPHS, squeezed};

    /// Asks function 1130h where a font is, and returns the segment
    /// and offset it answers with.
    fn where_is(machine: &mut Machine, which: u8) -> (u16, u16) {
        call(machine, 0x1130, u16::from(which) << 8, 0, 0);
        (
            machine.0.regs.seg(SegReg::ES),
            machine.0.regs.get16(Reg16::BP),
        )
    }

    /// The bytes of a character in a font at a segment and offset.
    fn shape(machine: &Machine, font: (u16, u16), character: u8, height: u16) -> Vec<u8> {
        let start = font.1 + u16::from(character) * height;
        (0..height)
            .map(|line| {
                let address = crate::memory::physical_address(font.0, start + line);
                machine.1.read_u8(address)
            })
            .collect()
    }

    #[test]
    fn at_power_on_vector_1f_points_at_the_second_half_of_the_small_font() {
        let machine = set_up();

        let font = vector(&machine.1, 0x1F);

        assert_eq!(font.0, 0xF000);
        assert_eq!(shape(&machine, font, 0xDB - 0x80, 8), [0xFF; 8]);
    }

    #[test]
    fn setting_a_mode_points_vector_43_at_the_font_of_its_height() {
        let a = usize::from(b'A');
        let fonts: [(u8, Vec<u8>); 5] = [
            (0x03, GLYPHS[a].to_vec()),
            (0x06, SMALL_GLYPHS[a].to_vec()),
            (0x10, squeezed(&GLYPHS[a]).to_vec()),
            (0x12, GLYPHS[a].to_vec()),
            (0x13, SMALL_GLYPHS[a].to_vec()),
        ];
        for (mode, expected) in fonts {
            let machine = in_mode(mode);

            let font = vector(&machine.1, 0x43);

            let height = expected.len() as u16;
            assert_eq!(
                shape(&machine, font, b'A', height),
                expected,
                "mode {mode:02X}"
            );
        }
    }

    #[test]
    fn function_1130_says_where_the_fonts_in_the_rom_are() {
        let mut machine = in_mode(0x12);
        let a = usize::from(b'A');

        let medium = where_is(&mut machine, 0x02);
        assert_eq!(shape(&machine, medium, b'A', 14), squeezed(&GLYPHS[a]));
        let small = where_is(&mut machine, 0x03);
        assert_eq!(shape(&machine, small, b'A', 8), SMALL_GLYPHS[a]);
        assert_eq!(shape(&machine, small, 0xDB, 8), [0xFF; 8]);
        let high = where_is(&mut machine, 0x04);
        assert_eq!(shape(&machine, high, 0xDB - 0x80, 8), [0xFF; 8]);
        let large = where_is(&mut machine, 0x06);
        assert_eq!(shape(&machine, large, b'A', 16), GLYPHS[a]);
    }

    #[test]
    fn function_1130_also_gives_the_height_and_last_row_in_use() {
        let mut machine = in_mode(0x12);

        let [_, _, cx, dx] = call(&mut machine, 0x1130, 0x0600, 0, 0xFFFF);

        assert_eq!(cx, 16);
        assert_eq!(dx, 0xFF1D);
    }

    #[test]
    fn function_1130_reads_the_two_vectors() {
        let mut machine = in_mode(0x13);
        set_vector(&mut machine.1, 0x1F, 0x1234, 0x5678);

        assert_eq!(where_is(&mut machine, 0x00), (0x1234, 0x5678));
        assert_eq!(where_is(&mut machine, 0x01), vector(&machine.1, 0x43));
    }

    #[test]
    fn the_lists_of_alternate_characters_are_empty() {
        let mut machine = in_mode(0x03);

        for which in [0x05, 0x07] {
            let list = where_is(&mut machine, which);
            assert_eq!(shape(&machine, list, 0, 1), [0x00]);
        }
    }

    #[test]
    fn a_font_number_that_is_not_one_changes_nothing() {
        let mut machine = in_mode(0x03);
        machine.0.regs.set_seg(SegReg::ES, 0x1111);
        machine.0.regs.set16(Reg16::BP, 0x2222);

        let registers = call(&mut machine, 0x1130, 0x0800, 0x3333, 0x4444);

        assert_eq!(registers, [0x1130, 0x0800, 0x3333, 0x4444]);
        assert_eq!(machine.0.regs.seg(SegReg::ES), 0x1111);
        assert_eq!(machine.0.regs.get16(Reg16::BP), 0x2222);
    }

    #[test]
    fn function_1120_sets_vector_1f() {
        let mut machine = in_mode(0x06);
        machine.0.regs.set_seg(SegReg::ES, 0x2000);
        machine.0.regs.set16(Reg16::BP, 0x0100);

        call(&mut machine, 0x1120, 0, 0, 0);

        assert_eq!(vector(&machine.1, 0x1F), (0x2000, 0x0100));
    }

    #[test]
    fn function_1121_sets_vector_43_and_the_height_and_rows() {
        let mut machine = in_mode(0x12);
        machine.0.regs.set_seg(SegReg::ES, 0x2000);
        machine.0.regs.set16(Reg16::BP, 0x0100);

        // Ten lines to a character, and the row count in DL.
        call(&mut machine, 0x1121, 0x0000, 10, 48);

        assert_eq!(vector(&machine.1, 0x43), (0x2000, 0x0100));
        assert_eq!(machine.1.read_u16(0x00485), 10);
        assert_eq!(machine.1.read_u8(0x00484), 47);
    }

    #[test]
    fn the_rom_fonts_can_be_chosen_by_name() {
        let a = usize::from(b'A');
        let choices: [(u16, Vec<u8>); 3] = [
            (0x1122, squeezed(&GLYPHS[a]).to_vec()),
            (0x1123, SMALL_GLYPHS[a].to_vec()),
            (0x1124, GLYPHS[a].to_vec()),
        ];
        for (function, expected) in choices {
            let mut machine = in_mode(0x12);

            // BL 3 names 43 rows.
            call(&mut machine, function, 0x0003, 0, 0);

            let height = expected.len() as u16;
            let font = vector(&machine.1, 0x43);
            assert_eq!(shape(&machine, font, b'A', height), expected);
            assert_eq!(machine.1.read_u16(0x00485), height);
            assert_eq!(machine.1.read_u8(0x00484), 42);
        }
    }

    #[test]
    fn the_named_row_counts_are_14_25_and_43() {
        for (name, last_row) in [(1, 13), (2, 24), (3, 42)] {
            let mut machine = in_mode(0x12);

            call(&mut machine, 0x1123, name, 0, 0);

            assert_eq!(machine.1.read_u8(0x00484), last_row);
        }
    }

    #[test]
    fn text_is_drawn_smaller_once_a_smaller_font_is_chosen() {
        let mut machine = in_mode(0x12);
        // The eight-line font, and sixty rows of it.
        call(&mut machine, 0x1123, 0x0000, 0, 60);

        // An 'A' on row 59 is at the very bottom of the 480 lines.
        call(&mut machine, 0x0200, 0, 0, 0x3B00);
        call(&mut machine, 0x0941, 0x000F, 1, 0);

        let top = SMALL_GLYPHS[usize::from(b'A')][0];
        let found: Vec<u8> = (0..8)
            .map(|x| call(&mut machine, 0x0D00, 0, x, 59 * 8)[0] as u8)
            .collect();
        let expected: Vec<u8> = (0..8)
            .map(|x| if top & 0x80 >> x != 0 { 15 } else { 0 })
            .collect();
        assert_eq!(found, expected);
    }
}
