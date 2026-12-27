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

/// The routine for interrupt 21h, which is nearly all of DOS.
pub(super) const FUNCTIONS: u16 = 0xD020;

/// A routine that returns at once, for the interrupts DOS owns and
/// does nothing with yet.
pub(super) const RETURN: u16 = 0xD030;

const NOP: u8 = 0x90;
const IRET: u8 = 0xCF;
const STI: u8 = 0xFB;
const HLT: u8 = 0xF4;
const JMP_SHORT: u8 = 0xEB;

/// The first and last interrupts that belong to DOS.
const FIRST_INTERRUPT: u8 = 0x20;
const LAST_INTERRUPT: u8 = 0x2F;

/// Writes DOS's entry points into the ROM.
pub(crate) fn install(mem: &mut Memory) {
    // The entry point, then: enable interrupts, halt, and jump back to
    // the entry point.
    put(mem, IDLE, &[NOP, STI, HLT, JMP_SHORT, 0xFB]);
    put(mem, TERMINATE, &[NOP, IRET]);
    put(mem, FUNCTIONS, &[NOP, IRET]);
    put(mem, RETURN, &[IRET]);
}

/// Points the interrupt vectors DOS owns, 20h to 2Fh, at their
/// routines.
pub(super) fn set_up_vectors(mem: &mut Memory) {
    for interrupt in FIRST_INTERRUPT..=LAST_INTERRUPT {
        let routine = match interrupt {
            0x20 => TERMINATE,
            0x21 => FUNCTIONS,
            // Where a program goes when it ends. With no program
            // above it to return to, that is back to waiting.
            0x22 => IDLE,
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
        assert_eq!(bytes(&mem, 0xD020, 2), [0x90, 0xCF]);
        assert_eq!(bytes(&mem, 0xD030, 1), [0xCF]);
    }

    #[test]
    fn the_entry_points_survive_the_rom_being_locked() {
        let mut mem = Memory::new();
        bios::install(&mut mem);
        install(&mut mem);
        mem.write_u8(0xFD020, 0x00);
        assert_eq!(bytes(&mem, 0xD020, 2), [0x90, 0xCF]);
    }

    #[test]
    fn interrupts_20h_to_2fh_point_at_dos() {
        let mut mem = Memory::new();
        set_up_vectors(&mut mem);
        assert_eq!(vector(&mem, 0x20), (0xF000, 0xD010));
        assert_eq!(vector(&mem, 0x21), (0xF000, 0xD020));
        assert_eq!(vector(&mem, 0x22), (0xF000, 0xD000));
        assert_eq!(vector(&mem, 0x23), (0xF000, 0xD030));
        assert_eq!(vector(&mem, 0x2F), (0xF000, 0xD030));
        // The neighbors on either side are not DOS's.
        assert_eq!(vector(&mem, 0x1F), (0, 0));
        assert_eq!(vector(&mem, 0x30), (0, 0));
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
