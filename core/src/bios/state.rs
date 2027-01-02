//! What the adapter can do and what state it is in: functions 1Bh
//! and 12h (`BL` = 10h) of interrupt 10h.
//!
//! These are the questions a program asks to find out what it is
//! running on. Function 12h with 10h in `BL` came with the EGA and
//! says how much video memory there is. Function 1Bh came with the
//! VGA. It fills a 64-byte table with nearly everything the BIOS
//! knows about the screen, and the table starts with the address of
//! a second one, in the ROM, that says what this BIOS can do at all.
//! A program that gets an answer from 1Bh knows it has a VGA, and
//! some ask for no other reason.
//!
//! The registers and both tables follow the entries for these
//! functions in Ralf Brown's Interrupt List. Nearly all of the first
//! table is copied from the BIOS data area, where the values already
//! are.
//!
//! The table of what the BIOS can do says what this one does, and
//! not what IBM's did. It lists the modes that can be set here,
//! leaves out loading fonts for text modes and the other functions
//! that are not written, and claims one set of characters where a
//! VGA has eight.

use super::data_area;
use super::rom;
use super::video;
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::memory::{Memory, physical_address};

/// How many bytes function 1Bh fills in.
const STATE_SIZE: u16 = 64;

/// The display combination code for a VGA with a color display.
pub(super) const VGA_WITH_COLOR_DISPLAY: u8 = 0x08;

/// How much video memory there is, as both functions say it: 256 KB.
const MEMORY_256K: u8 = 0x03;

/// The bit of the CGA's mode register, as the data area keeps it,
/// that turns blinking on, and the bit of the state's flags that
/// reports it.
const MODE_REGISTER_BLINK: u8 = 0x20;
const FLAG_BLINKING: u8 = 0x20;

/// The bit of the display status that says the display is in color.
const COLOR_DISPLAY: u8 = 0x04;

/// What the EGA's four switches would be set to: this adapter is the
/// main one, showing 80 columns in color, and there is no other.
const SWITCHES: u8 = 0x09;

/// What this BIOS can do, in the layout function 1Bh points a
/// program at.
pub(super) const FUNCTIONALITY: [u8; 16] = [
    // The modes that can be set: 00h to 06h, 0Dh and 0Eh, 10h to 13h.
    0x7F, 0x60, 0x0F, 0, 0, 0, 0,    // Text can be 200, 350 or 400 lines tall.
    0x07, // One set of characters for text, and one in use at a time.
    1, 1,
    // The functions there are: summing to gray, the EGA's palette,
    // the color table, paging through the color table, choosing
    // between blinking and bright backgrounds, and the display
    // combination code.
    0xE2, 0x0C, 0, 0, // Nothing is taken from a program's own save table.
    0, 0,
];

/// Function 1Bh: fills the table at `ES:DI` with the state of the
/// screen, and answers 1Bh in `AL` to say the function exists. Only
/// the kind of table asked for with zero in `BX` is known.
pub(super) fn report_state(cpu: &mut Cpu, mem: &mut Memory) {
    if cpu.regs.get16(Reg16::BX) != 0 {
        return;
    }
    let segment = cpu.regs.seg(SegReg::ES);
    let start = cpu.regs.get16(Reg16::DI);
    let mode = video::current_mode(mem);

    let mut state = [0u8; STATE_SIZE as usize];
    state[0x00..0x02].copy_from_slice(&rom::FUNCTIONALITY.to_le_bytes());
    state[0x02..0x04].copy_from_slice(&rom::SEGMENT.to_le_bytes());
    // The mode, the columns, the size and start of the page, the
    // eight cursors, the cursor's shape, the page, the adapter's
    // port and the two CGA registers are 30 bytes in a row in the
    // data area, in the same order.
    for (offset, byte) in state[0x04..0x22].iter_mut().enumerate() {
        *byte = mem.read_u8(data_area::address(data_area::VIDEO_MODE + offset as u16));
    }
    state[0x22] = mem.read_u8(data_area::address(data_area::LAST_ROW));
    state[0x23] = mem.read_u8(data_area::address(data_area::CHARACTER_HEIGHT));
    state[0x24] = mem.read_u8(data_area::address(data_area::CHARACTER_HEIGHT + 1));
    state[0x25] = VGA_WITH_COLOR_DISPLAY;
    let colors = colors(state[0x04]);
    state[0x27..0x29].copy_from_slice(&colors.to_le_bytes());
    state[0x29] = mode.pages;
    state[0x2A] = match (u16::from(mode.last_row) + 1) * u16::from(mode.character_height) {
        200 => 0,
        350 => 1,
        400 => 2,
        _ => 3,
    };
    if state[0x20] & MODE_REGISTER_BLINK != 0 {
        state[0x2D] = FLAG_BLINKING;
    }
    state[0x31] = MEMORY_256K;
    state[0x33] = COLOR_DISPLAY;

    for (offset, byte) in state.into_iter().enumerate() {
        let place = start.wrapping_add(offset as u16);
        mem.write_u8(physical_address(segment, place), byte);
    }
    cpu.regs.set8(Reg8::AL, 0x1B);
}

/// Function 12h with 10h in `BL`: a color adapter with 256 KB, with
/// nothing on its feature connector.
pub(super) fn report_memory(cpu: &mut Cpu) {
    cpu.regs.set8(Reg8::BH, 0x00);
    cpu.regs.set8(Reg8::BL, MEMORY_256K);
    cpu.regs.set8(Reg8::CH, 0x00);
    cpu.regs.set8(Reg8::CL, SWITCHES);
}

/// How many colors a mode can show at once.
fn colors(mode: u8) -> u16 {
    match mode {
        0x04 | 0x05 => 4,
        0x06 | 0x11 => 2,
        0x13 => 256,
        _ => 16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios::testing::{Machine, call, in_mode};

    /// Asks for the state at 2000:0100 and returns it with what came
    /// back in `AL`.
    fn state(machine: &mut Machine) -> (u8, Vec<u8>) {
        machine.0.regs.set_seg(SegReg::ES, 0x2000);
        machine.0.regs.set16(Reg16::DI, 0x0100);
        let [ax, ..] = call(machine, 0x1B00, 0, 0, 0);
        let table = (0..64).map(|i| machine.1.read_u8(0x20100 + i)).collect();
        (ax as u8, table)
    }

    fn word(table: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes([table[offset], table[offset + 1]])
    }

    #[test]
    fn the_state_of_the_text_screen_is_reported() {
        let mut machine = in_mode(0x03);
        // Put the cursor of page 0 at row 5, column 9.
        call(&mut machine, 0x0200, 0, 0, 0x0509);
        let (al, table) = state(&mut machine);

        assert_eq!(al, 0x1B);
        assert_eq!(table[0x04], 0x03);
        assert_eq!(word(&table, 0x05), 80);
        assert_eq!(word(&table, 0x07), 4096);
        assert_eq!(word(&table, 0x09), 0);
        assert_eq!(word(&table, 0x0B), 0x0509);
        assert_eq!(word(&table, 0x0D), 0);
        assert_eq!(word(&table, 0x1B), 0x0607);
        assert_eq!(table[0x1D], 0);
        assert_eq!(word(&table, 0x1E), 0x3D4);
        assert_eq!(table[0x22], 24);
        assert_eq!(word(&table, 0x23), 16);
        assert_eq!(table[0x25], 0x08);
        assert_eq!(table[0x26], 0x00);
        assert_eq!(word(&table, 0x27), 16);
        assert_eq!(table[0x29], 8);
        assert_eq!(table[0x2A], 2);
        assert_eq!(table[0x2D], 0x20);
        assert_eq!(table[0x31], 3);
        assert_eq!(table[0x33], 0x04);
        assert!(table[0x34..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn the_state_changes_with_the_mode() {
        for (mode, colors, pages, lines, columns) in [
            (0x04, 4, 1, 0, 40),
            (0x06, 2, 1, 0, 80),
            (0x0D, 16, 8, 0, 40),
            (0x10, 16, 2, 1, 80),
            (0x12, 16, 1, 3, 80),
            (0x13, 256, 1, 0, 40),
        ] {
            let mut machine = in_mode(mode);
            let (_, table) = state(&mut machine);
            assert_eq!(table[0x04], mode);
            assert_eq!(word(&table, 0x05), columns, "mode {mode:02X}h");
            assert_eq!(word(&table, 0x27), colors, "mode {mode:02X}h");
            assert_eq!(table[0x29], pages, "mode {mode:02X}h");
            assert_eq!(table[0x2A], lines, "mode {mode:02X}h");
        }
    }

    #[test]
    fn the_state_says_whether_text_blinks() {
        let mut machine = in_mode(0x03);
        // Function 10h, 03h: bright backgrounds and no blinking.
        call(&mut machine, 0x1003, 0, 0, 0);
        assert_eq!(state(&mut machine).1[0x2D], 0x00);
        call(&mut machine, 0x1003, 1, 0, 0);
        assert_eq!(state(&mut machine).1[0x2D], 0x20);
    }

    #[test]
    fn the_state_points_at_what_the_bios_can_do() {
        let mut machine = in_mode(0x03);
        let (_, table) = state(&mut machine);
        assert_eq!(word(&table, 0x02), 0xF000);
        let place = physical_address(0xF000, word(&table, 0x00));
        let found: Vec<u8> = (0..16).map(|i| machine.1.read_u8(place + i)).collect();
        assert_eq!(found, FUNCTIONALITY);
    }

    #[test]
    fn every_mode_the_table_claims_can_be_set() {
        for number in 0..0x14u8 {
            let claimed = FUNCTIONALITY[usize::from(number / 8)] >> (number % 8) & 1 != 0;
            let mut machine = in_mode(0x03);
            call(&mut machine, u16::from(number), 0, 0, 0);
            let [ax, ..] = call(&mut machine, 0x0F00, 0, 0, 0);
            assert_eq!(ax as u8 == number, claimed, "mode {number:02X}h");
        }
    }

    #[test]
    fn another_kind_of_state_is_not_reported() {
        let mut machine = in_mode(0x03);
        machine.0.regs.set_seg(SegReg::ES, 0x2000);
        machine.0.regs.set16(Reg16::DI, 0x0100);
        let [ax, ..] = call(&mut machine, 0x1B00, 1, 0, 0);
        assert_eq!(ax, 0x1B00);
        assert!((0..64).all(|i| machine.1.read_u8(0x20100 + i) == 0));
    }

    #[test]
    fn the_adapter_says_how_much_memory_it_has() {
        let mut machine = in_mode(0x03);
        // A program that is looking for an EGA puts FFh in BH and
        // sees whether it changes.
        let [ax, bx, cx, _] = call(&mut machine, 0x1200, 0xFF10, 0xFFFF, 0);
        assert_eq!(ax, 0x1200);
        assert_eq!(bx, 0x0003);
        assert_eq!(cx, 0x0009);
    }

    #[test]
    fn other_alternate_functions_change_nothing() {
        let mut machine = in_mode(0x03);
        assert_eq!(
            call(&mut machine, 0x1200, 0xFF20, 0xFFFF, 7),
            [0x1200, 0xFF20, 0xFFFF, 7]
        );
    }
}
