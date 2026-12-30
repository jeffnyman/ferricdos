//! DOS's entry points in the ROM.
//!
//! A real DOS is a program loaded from disk into low memory, and its
//! interrupt vectors point there. This one is Rust code, reached the
//! way the BIOS services are: each interrupt DOS owns has a real entry
//! point in the ROM, the vector points at it, and the emulator runs
//! the Rust service when the processor arrives. Keeping the entry
//! points in ROM means a program cannot write over them.
//!
//! They sit at `F000:D000`, below the BIOS's own routines, in space
//! that held BASIC on an IBM PC. Nothing depends on these addresses. A
//! program finds DOS through the interrupt vectors and nowhere else.

use crate::bios;
use crate::memory::{Memory, physical_address};

/// Where the processor waits when no program is running: the entry
/// point where DOS looks for a program to start, then a halt until an
/// interrupt has come and gone, then back to look again.
pub(super) const IDLE: u16 = 0xD000;

/// The routine for interrupt 20h, which ends a program.
pub(super) const TERMINATE: u16 = 0xD010;

/// The routine for interrupt 21h, which is nearly all of DOS. It
/// begins by enabling interrupts.
pub(super) const FUNCTIONS: u16 = 0xD020;

/// The entry point of the DOS functions, after that.
pub(super) const FUNCTIONS_ENTRY: u16 = FUNCTIONS + 1;

/// Where a function sends the processor to wait for a key: a halt,
/// and then a jump back to the entry point to look again.
pub(super) const FUNCTIONS_WAIT: u16 = FUNCTIONS + 3;

/// A routine that returns at once, for the interrupts DOS owns and
/// does nothing with yet.
pub(super) const RETURN: u16 = 0xD030;

/// Where a function sends the processor when Ctrl-C has been typed:
/// interrupt 23h, so that the program's own routine for it runs, then
/// an entry point where DOS sees what the routine decided, then a
/// jump back to the start of the function that was interrupted.
pub(super) const BREAK: u16 = 0xD040;

/// The entry point after interrupt 23h has returned.
pub(super) const BREAK_RETURNED: u16 = BREAK + 2;

/// The routine interrupt 23h leads to unless a program replaces it,
/// which ends the program.
pub(super) const BREAK_DEFAULT: u16 = 0xD050;

/// The routine for interrupt 29h, which prints a character.
pub(super) const FAST_OUTPUT: u16 = 0xD060;

const NOP: u8 = 0x90;
const IRET: u8 = 0xCF;
const STI: u8 = 0xFB;
const HLT: u8 = 0xF4;
const JMP_SHORT: u8 = 0xEB;
const INT: u8 = 0xCD;

/// The first and last interrupts that belong to DOS.
///
/// DOS's own interrupts are 20h to 2Fh. The sixteen after them are
/// set aside for it too, and MS-DOS points every one it has no use
/// for at a routine that returns at once. That matters to programs
/// that call one of them without looking first. Interrupt 33h is the
/// mouse driver's, and a program that asks whether there is a mouse
/// by calling it gets its registers back unchanged, which means no.
/// Left at zero, the vector would send the processor to the bottom of
/// memory.
///
/// I took the range from how MS-DOS 4.0 sets itself up. Ralf Brown's
/// list notes that the mouse vector may be zero or may point at an
/// `IRET`, depending on the version of DOS. MS-DOS also puts a jump
/// to its old CP/M-style entry at 30h, which is not here.
const FIRST_INTERRUPT: u8 = 0x20;
const LAST_INTERRUPT: u8 = 0x3F;

/// Writes DOS's entry points into the ROM.
pub(crate) fn install(mem: &mut Memory) {
    // The entry point, then: enable interrupts, halt, and jump back to
    // the entry point.
    put(mem, IDLE, &[NOP, STI, HLT, JMP_SHORT, 0xFB]);
    put(mem, TERMINATE, &[NOP, IRET]);
    // A function can be asked to wait for a key, and a key can only
    // arrive through an interrupt. So interrupts are enabled first,
    // and past the return there is a place to wait: halt until some
    // interrupt has come and gone, then go back to the entry point,
    // where the function starts over and looks for a key again.
    put(mem, FUNCTIONS, &[STI, NOP, IRET, HLT, JMP_SHORT, 0xFB]);
    put(mem, RETURN, &[IRET]);
    // Interrupt 23h, the entry point, and a jump back to the STI that
    // begins the functions.
    put(mem, BREAK, &[INT, 0x23, NOP, JMP_SHORT, 0xDB]);
    put(mem, BREAK_DEFAULT, &[NOP, IRET]);
    put(mem, FAST_OUTPUT, &[NOP, IRET]);
}

/// Points the interrupt vectors that are DOS's, 20h to 3Fh, at their
/// routines. Most of them do nothing but return.
pub(super) fn set_up_vectors(mem: &mut Memory) {
    for interrupt in FIRST_INTERRUPT..=LAST_INTERRUPT {
        let routine = match interrupt {
            0x20 => TERMINATE,
            0x21 => FUNCTIONS,
            // Where a program goes when it ends. With no program
            // above it to return to, that is back to waiting.
            0x22 => IDLE,
            0x23 => BREAK_DEFAULT,
            0x29 => FAST_OUTPUT,
            _ => RETURN,
        };
        set_vector(mem, interrupt, bios::SEGMENT, routine);
    }
}

/// The segment and offset an interrupt's vector holds.
pub(super) fn vector(mem: &Memory, interrupt: u8) -> (u16, u16) {
    let address = u32::from(interrupt) * 4;
    (mem.read_u16(address + 2), mem.read_u16(address))
}

/// Points an interrupt's vector at a segment and offset.
pub(super) fn set_vector(mem: &mut Memory, interrupt: u8, segment: u16, offset: u16) {
    let address = u32::from(interrupt) * 4;
    mem.write_u16(address, offset);
    mem.write_u16(address + 2, segment);
}

fn put(mem: &mut Memory, offset: u16, bytes: &[u8]) {
    mem.load(physical_address(bios::SEGMENT, offset), bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(mem: &Memory, offset: u16, count: u16) -> Vec<u8> {
        (0..count)
            .map(|i| mem.read_u8(physical_address(bios::SEGMENT, offset + i)))
            .collect()
    }

    #[test]
    fn the_idle_loop_looks_for_a_program_between_interrupts() {
        let mut mem = Memory::new();
        install(&mut mem);
        //   D000: the entry point
        //   D001: STI
        //   D002: HLT
        //   D003: JMP D000
        assert_eq!(bytes(&mem, 0xD000, 5), [0x90, 0xFB, 0xF4, 0xEB, 0xFB]);
    }

    #[test]
    fn the_services_are_an_entry_point_and_a_return() {
        let mut mem = Memory::new();
        install(&mut mem);
        assert_eq!(bytes(&mem, 0xD010, 2), [0x90, 0xCF]);
        assert_eq!(bytes(&mem, 0xD030, 1), [0xCF]);
        assert_eq!(bytes(&mem, 0xD050, 2), [0x90, 0xCF]);
        assert_eq!(bytes(&mem, 0xD060, 2), [0x90, 0xCF]);
    }

    #[test]
    fn the_functions_have_a_place_to_wait_for_a_key() {
        let mut mem = Memory::new();
        install(&mut mem);
        //   D020: STI
        //   D021: the entry point
        //   D022: IRET
        //   D023: HLT
        //   D024: JMP D021
        assert_eq!(bytes(&mem, 0xD020, 6), [0xFB, 0x90, 0xCF, 0xF4, 0xEB, 0xFB]);
        assert_eq!(FUNCTIONS_ENTRY, 0xD021);
        assert_eq!(FUNCTIONS_WAIT, 0xD023);
    }

    #[test]
    fn a_break_calls_interrupt_23h_and_then_starts_the_function_over() {
        let mut mem = Memory::new();
        install(&mut mem);
        //   D040: INT 23h
        //   D042: the entry point
        //   D043: JMP D020
        assert_eq!(bytes(&mem, 0xD040, 5), [0xCD, 0x23, 0x90, 0xEB, 0xDB]);
        assert_eq!(BREAK_RETURNED, 0xD042);
    }

    #[test]
    fn the_entry_points_survive_the_rom_being_locked() {
        let mut mem = Memory::new();
        bios::install(&mut mem);
        install(&mut mem);
        mem.write_u8(0xFD020, 0x00);
        assert_eq!(bytes(&mem, 0xD020, 2), [0xFB, 0x90]);
    }

    #[test]
    fn interrupts_20h_to_3fh_point_at_dos() {
        let mut mem = Memory::new();
        set_up_vectors(&mut mem);
        assert_eq!(vector(&mem, 0x20), (0xF000, 0xD010));
        assert_eq!(vector(&mem, 0x21), (0xF000, 0xD020));
        assert_eq!(vector(&mem, 0x22), (0xF000, 0xD000));
        assert_eq!(vector(&mem, 0x23), (0xF000, 0xD050));
        assert_eq!(vector(&mem, 0x24), (0xF000, 0xD030));
        assert_eq!(vector(&mem, 0x29), (0xF000, 0xD060));
        assert_eq!(vector(&mem, 0x2F), (0xF000, 0xD030));
        // The ones DOS has no use for return at once, the mouse
        // driver's among them.
        for interrupt in 0x30..=0x3F {
            assert_eq!(vector(&mem, interrupt), (0xF000, 0xD030), "{interrupt:02X}");
        }
        // The neighbors on either side are not DOS's.
        assert_eq!(vector(&mem, 0x1F), (0, 0));
        assert_eq!(vector(&mem, 0x40), (0, 0));
    }

    #[test]
    fn a_vector_reads_back_as_it_was_set() {
        let mut mem = Memory::new();
        set_vector(&mut mem, 0x60, 0x1234, 0x5678);
        assert_eq!(vector(&mem, 0x60), (0x1234, 0x5678));
        assert_eq!(mem.read_u16(0x60 * 4), 0x5678);
        assert_eq!(mem.read_u16(0x60 * 4 + 2), 0x1234);
    }
}
