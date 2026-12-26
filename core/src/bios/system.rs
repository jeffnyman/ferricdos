//! The small services: what the machine has, and what it lacks.
//!
//! Interrupts 11h and 12h are the simplest services a BIOS offers. Each
//! takes nothing and returns one number in `AX`, read out of the BIOS
//! data area where setup left it. Interrupt 15h is the opposite case:
//! on later machines it grew into a long list of system services, and
//! on an XT there are none, so all it does is say so.
//!
//! These follow the descriptions of the three interrupts in IBM's
//! Technical Reference for the Personal Computer XT and in Ralf Brown's
//! Interrupt List.

use super::{data_area, set_returned_flags};
use crate::cpu::{Cpu, Flags, Reg8, Reg16};
use crate::memory::Memory;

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

/// Interrupt 15h: returns with the carry flag set and 86h in `AH`,
/// which is how an XT says it has no such service.
pub(super) fn system_services(cpu: &mut Cpu, mem: &mut Memory) {
    cpu.regs.set8(Reg8::AH, NOT_SUPPORTED);
    set_returned_flags(cpu, mem, Flags::CF, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuModel, SegReg};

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

        system_services(&mut cpu, &mut mem);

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

    #[test]
    fn a_returned_flag_can_be_cleared_as_well_as_set() {
        let mut mem = Memory::new();
        let cpu = in_service(&mut mem, Flags::IF | Flags::CF);

        set_returned_flags(&cpu, &mut mem, Flags::CF, false);

        assert_eq!(Flags::from_image(mem.read_u16(0x300FE)), Flags::IF);
    }
}
