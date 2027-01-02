//! The small services: what the machine has, and what it lacks.
//!
//! Interrupts 11h and 12h are the simplest services a BIOS offers. Each
//! takes nothing and returns one number in `AX`, read out of the BIOS
//! data area where setup left it. Interrupt 15h is the opposite case:
//! on later machines it grew into a long list of system services, and
//! on an XT there are none, so all it does is say so.
//!
//! A machine with an 80286 has memory past the first megabyte, and a
//! program in real mode cannot reach it without help. The PC AT's
//! BIOS gave that help through interrupt 15h, and those services are
//! here for such a machine:
//!
//! - 88h says how much memory there is above one megabyte.
//! - 87h copies a block of memory from anywhere to anywhere. An AT
//!   does it by going into protected mode and coming back. This BIOS
//!   is not made of processor instructions and just copies.
//! - 24h opens and closes the gate on address line 20, and reports
//!   on it. This one came later, with the PS/2.
//!
//! These follow the descriptions of the three interrupts in IBM's
//! Technical Reference for the Personal Computer XT and in Ralf Brown's
//! Interrupt List.
//!
//! Two things the list does not say about the copy are my own
//! choices. The lengths the caller gives for the two blocks are not
//! checked against the count. And the gate on line 20 is left as the
//! caller had it, where a real BIOS that opens the gate to do the
//! copy may well hand it back closed.

use super::{data_area, set_returned_flags};
use crate::cpu::{Cpu, Flags, Reg8, Reg16, SegReg};
use crate::io::Ports;
use crate::memory::{Memory, linear_address};

/// What interrupt 15h answers in `AH` on an XT, whatever was asked:
/// the function is not supported.
const NOT_SUPPORTED: u8 = 0x86;

/// Interrupt 11h: returns the equipment word in `AX`.
pub(super) fn equipment(cpu: &mut Cpu, mem: &Memory) {
    let word = mem.read_u16(data_area::address(data_area::EQUIPMENT));
    cpu.regs.set16(Reg16::AX, word);
}

/// Interrupt 12h: returns the amount of memory in `AX`, in kilobytes.
pub(super) fn memory_size(cpu: &mut Cpu, mem: &Memory) {
    let kilobytes = mem.read_u16(data_area::address(data_area::MEMORY_SIZE));
    cpu.regs.set16(Reg16::AX, kilobytes);
}

/// Interrupt 15h, function 24h: the gate on address line 20.
const LINE_20_GATE: u8 = 0x24;

/// Interrupt 15h, function 87h: copying a block of memory.
const COPY_EXTENDED_MEMORY: u8 = 0x87;

/// Interrupt 15h, function 88h: how much extended memory there is.
const EXTENDED_MEMORY_SIZE: u8 = 0x88;

/// What function 24h, subfunction 03h, answers in `BX`: the gate can
/// be worked through the keyboard controller (bit 0) and through
/// port 92h (bit 1).
const GATE_SUPPORT: u16 = 0x0003;

/// Where the 24-bit address of the block to copy from is, in the
/// table a caller of function 87h points `ES:SI` at.
const COPY_SOURCE: u16 = 0x12;

/// Where the 24-bit address of the block to copy to is, in the same
/// table.
const COPY_DESTINATION: u16 = 0x1A;

/// Interrupt 15h. On a machine with no memory past one megabyte this
/// returns with the carry flag set and 86h in `AH`, which is how an
/// XT says it has no such service. On one that has the gate on
/// address line 20, the services for extended memory answer, and
/// every other function gets the XT's answer.
pub(super) fn system_services(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let supported = ports.line_20().is_some()
        && match cpu.regs.get8(Reg8::AH) {
            LINE_20_GATE => line_20_gate(cpu, mem, ports),
            COPY_EXTENDED_MEMORY => {
                copy_extended_memory(cpu, mem);
                true
            }
            EXTENDED_MEMORY_SIZE => {
                cpu.regs.set16(Reg16::AX, mem.extended_kilobytes() as u16);
                true
            }
            _ => false,
        };

    if !supported {
        cpu.regs.set8(Reg8::AH, NOT_SUPPORTED);
    }
    set_returned_flags(cpu, mem, Flags::CF, !supported);
}

/// Function 24h: closes the gate (`AL` = 0), opens it (1), says
/// which it is in `AL` (2), or says in `BX` how it can be worked
/// (3). Each answers zero in `AH`. Returns whether `AL` named one of
/// those.
fn line_20_gate(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) -> bool {
    match cpu.regs.get8(Reg8::AL) {
        action @ 0..=1 => {
            let open = action == 1;
            ports.set_line_20(open);
            // The machine would carry this across after the step.
            // Doing it here as well keeps the two from disagreeing
            // for the rest of this one.
            mem.set_line_20(open);
        }
        2 => cpu.regs.set8(Reg8::AL, u8::from(mem.line_20())),
        3 => cpu.regs.set16(Reg16::BX, GATE_SUPPORT),
        _ => return false,
    }
    cpu.regs.set8(Reg8::AH, 0);
    true
}

/// Function 87h: copies `CX` words from one place in memory to
/// another. `ES:SI` points at a table laid out as the descriptor
/// table the real BIOS would give the processor, and all that is
/// read from it is the two 24-bit addresses. Answers zero in `AH`.
///
/// The copy goes up from the first byte, as the string instruction a
/// real BIOS uses does, so blocks that overlap come out as they
/// would there.
fn copy_extended_memory(cpu: &mut Cpu, mem: &mut Memory) {
    let table = |offset: u16| {
        linear_address(
            cpu.regs.seg(SegReg::ES),
            cpu.regs.get16(Reg16::SI).wrapping_add(offset),
        )
    };
    let address = |mem: &Memory, at: u32| {
        u32::from(mem.read_u16(at)) | u32::from(mem.read_u8(at.wrapping_add(2))) << 16
    };
    let source = address(mem, table(COPY_SOURCE));
    let destination = address(mem, table(COPY_DESTINATION));
    let bytes = u32::from(cpu.regs.get16(Reg16::CX)) * 2;

    // The addresses are whole ones, whatever the gate is doing for
    // the program.
    let was_open = mem.line_20();
    mem.set_line_20(true);
    for place in 0..bytes {
        let byte = mem.read_u8(source.wrapping_add(place));
        mem.write_u8(destination.wrapping_add(place), byte);
    }
    mem.set_line_20(was_open);

    cpu.regs.set8(Reg8::AH, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;
    use crate::memory::physical_address;

    /// A processor inside a service, as an interrupt leaves it: the
    /// return address and `flags` on a stack at 3000:0100.
    fn in_service(mem: &mut Memory, flags: Flags) -> Cpu {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::SS, 0x3000);
        cpu.regs.set16(Reg16::SP, 0x00FA);
        mem.write_u16(0x300FA, 0x0102);
        mem.write_u16(0x300FC, 0x1000);
        mem.write_u16(0x300FE, flags.image());
        cpu
    }

    #[test]
    fn the_equipment_word_comes_from_the_data_area() {
        let mut mem = Memory::new();
        let mut cpu = in_service(&mut mem, Flags::empty());
        mem.write_u16(0x00410, 0x002C);

        equipment(&mut cpu, &mem);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x002C);
    }

    #[test]
    fn the_memory_size_comes_from_the_data_area() {
        let mut mem = Memory::new();
        let mut cpu = in_service(&mut mem, Flags::empty());
        // A program that lowered the figure to keep memory for itself.
        mem.write_u16(0x00413, 639);

        memory_size(&mut cpu, &mem);

        assert_eq!(cpu.regs.get16(Reg16::AX), 639);
    }

    #[test]
    fn system_services_answer_not_supported() {
        let mut mem = Memory::new();
        let mut cpu = in_service(&mut mem, Flags::IF | Flags::ZF);
        cpu.regs.set16(Reg16::AX, 0x8812);

        system_services(&mut cpu, &mut mem, &mut Ports::new());

        // AH is the answer, and AL is left as it was.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x8612);
        // The carry flag is set in the flags the caller gets back, and
        // the caller's other flags are kept.
        assert_eq!(
            Flags::from_image(mem.read_u16(0x300FE)),
            Flags::IF | Flags::ZF | Flags::CF
        );
        // The return address is not disturbed.
        assert_eq!(mem.read_u16(0x300FA), 0x0102);
        assert_eq!(mem.read_u16(0x300FC), 0x1000);
    }

    /// The memory and ports of a machine with an 80286 and 2 MB
    /// above the first megabyte, and a processor inside interrupt
    /// 15h with `ax` in `AX` and the carry flag set by the caller.
    fn extended(ax: u16) -> (Cpu, Memory, Ports) {
        let mut mem = Memory::with_extended(2048);
        let mut cpu = in_service(&mut mem, Flags::IF | Flags::CF);
        cpu.regs.set16(Reg16::AX, ax);
        (cpu, mem, Ports::new().with_gate())
    }

    /// Whether the carry flag the caller gets back is set.
    fn carry(mem: &Memory) -> bool {
        Flags::from_image(mem.read_u16(0x300FE)).contains(Flags::CF)
    }

    #[test]
    fn the_size_of_extended_memory_is_what_was_installed() {
        let (mut cpu, mut mem, mut ports) = extended(0x8800);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get16(Reg16::AX), 2048);
        assert!(!carry(&mem));
    }

    #[test]
    fn a_machine_with_the_gate_still_lacks_the_other_services() {
        let (mut cpu, mut mem, mut ports) = extended(0xC000);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x8600);
        assert!(carry(&mem));
    }

    #[test]
    fn the_bios_opens_and_closes_the_gate() {
        let (mut cpu, mut mem, mut ports) = extended(0x2401);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get8(Reg8::AH), 0);
        assert!(!carry(&mem));
        assert_eq!(ports.line_20(), Some(true));
        assert!(mem.line_20());

        cpu.regs.set16(Reg16::AX, 0x2400);
        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get8(Reg8::AH), 0);
        assert_eq!(ports.line_20(), Some(false));
        assert!(!mem.line_20());
    }

    #[test]
    fn the_bios_says_whether_the_gate_is_open() {
        let (mut cpu, mut mem, mut ports) = extended(0x2402);

        system_services(&mut cpu, &mut mem, &mut ports);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0000);
        assert!(!carry(&mem));

        mem.set_line_20(true);
        cpu.regs.set16(Reg16::AX, 0x2402);
        system_services(&mut cpu, &mut mem, &mut ports);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0001);
    }

    #[test]
    fn the_bios_says_both_ways_of_working_the_gate_are_there() {
        let (mut cpu, mut mem, mut ports) = extended(0x2403);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get8(Reg8::AH), 0);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0003);
        assert!(!carry(&mem));
    }

    #[test]
    fn a_gate_function_past_the_last_is_not_supported() {
        let (mut cpu, mut mem, mut ports) = extended(0x2404);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x8604);
        assert!(carry(&mem));
    }

    /// Fills in the table for a copy at 2000:0100 and points `ES:SI`
    /// at it.
    fn copy_table(cpu: &mut Cpu, mem: &mut Memory, source: u32, destination: u32, words: u16) {
        cpu.regs.set_seg(SegReg::ES, 0x2000);
        cpu.regs.set16(Reg16::SI, 0x0100);
        cpu.regs.set16(Reg16::CX, words);
        let table = physical_address(0x2000, 0x0100);
        for (at, address) in [(0x10, source), (0x18, destination)] {
            mem.write_u16(table + at, words.wrapping_mul(2).wrapping_sub(1));
            mem.write_u16(table + at + 2, address as u16);
            mem.write_u8(table + at + 4, (address >> 16) as u8);
            mem.write_u8(table + at + 5, 0x93);
        }
    }

    #[test]
    fn a_block_is_copied_up_into_extended_memory_and_back() {
        let (mut cpu, mut mem, mut ports) = extended(0x8700);
        mem.load(0x40000, &[1, 2, 3, 4, 5, 6]);
        copy_table(&mut cpu, &mut mem, 0x040000, 0x123456, 3);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get8(Reg8::AH), 0);
        assert!(!carry(&mem));
        // The gate is as the program had it: closed.
        assert!(!mem.line_20());
        assert_eq!(ports.line_20(), Some(false));
        // Nothing landed where the address would wrap to.
        assert_eq!(mem.read_u8(0x023456), 0);

        cpu.regs.set16(Reg16::AX, 0x8700);
        copy_table(&mut cpu, &mut mem, 0x123456, 0x050000, 3);
        system_services(&mut cpu, &mut mem, &mut ports);

        let back: Vec<u8> = (0..7).map(|place| mem.read_u8(0x50000 + place)).collect();
        assert_eq!(back, [1, 2, 3, 4, 5, 6, 0]);
    }

    #[test]
    fn a_copy_of_no_words_copies_nothing() {
        let (mut cpu, mut mem, mut ports) = extended(0x8700);
        mem.load(0x40000, &[1, 2]);
        copy_table(&mut cpu, &mut mem, 0x040000, 0x050000, 0);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert_eq!(cpu.regs.get8(Reg8::AH), 0);
        assert!(!carry(&mem));
        assert_eq!(mem.read_u16(0x50000), 0);
    }

    #[test]
    fn a_copy_leaves_an_open_gate_open() {
        let (mut cpu, mut mem, mut ports) = extended(0x8700);
        ports.set_line_20(true);
        mem.set_line_20(true);
        copy_table(&mut cpu, &mut mem, 0x040000, 0x110000, 1);

        system_services(&mut cpu, &mut mem, &mut ports);

        assert!(mem.line_20());
    }

    #[test]
    fn overlapping_blocks_are_copied_from_the_first_byte_up() {
        let (mut cpu, mut mem, mut ports) = extended(0x8700);
        mem.load(0x40000, &[1, 2, 3, 4]);
        // Two bytes up, over itself: the first two bytes repeat.
        copy_table(&mut cpu, &mut mem, 0x040000, 0x040002, 2);

        system_services(&mut cpu, &mut mem, &mut ports);

        let after: Vec<u8> = (0..6).map(|place| mem.read_u8(0x40000 + place)).collect();
        assert_eq!(after, [1, 2, 1, 2, 1, 2]);
    }

    #[test]
    fn a_returned_flag_can_be_cleared_as_well_as_set() {
        let mut mem = Memory::new();
        let cpu = in_service(&mut mem, Flags::IF | Flags::CF);

        set_returned_flags(&cpu, &mut mem, Flags::CF, false);

        assert_eq!(Flags::from_image(mem.read_u16(0x300FE)), Flags::IF);
    }
}
