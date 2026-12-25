//! Interrupts.
//!
//! An interrupt is a far call that the program did not write. The
//! processor saves the flags along with the return address, and finds the
//! routine to run by number in a table at the bottom of memory. This
//! follows the description of interrupts in Intel's iAPX 86/88, 186/188
//! User's Manual.

use super::{Cpu, Flags, SegReg};
use crate::memory::Memory;

/// The interrupt the processor raises for the one-byte `INT 3`, which
/// debuggers plant in a program as a breakpoint.
pub(super) const BREAKPOINT: u8 = 3;

/// The interrupt `INTO` raises when the overflow flag is set.
pub(super) const OVERFLOW: u8 = 4;

impl Cpu {
    /// Transfers control to the routine for an interrupt.
    ///
    /// The flags are pushed first, then the far return address, so that
    /// `IRET` can undo all three. The interrupt and trap flags are cleared
    /// after the flags are saved, which keeps the routine from being
    /// interrupted or single-stepped until it decides otherwise.
    ///
    /// The routine's address comes from the interrupt vector table, which
    /// starts at address 0 and holds a four-byte far pointer per interrupt:
    /// an offset, then a segment.
    pub(super) fn interrupt(&mut self, mem: &mut Memory, vector: u8) {
        self.push16(mem, self.flags.image());
        self.flags.remove(Flags::IF | Flags::TF);
        self.push16(mem, self.regs.seg(SegReg::CS));
        self.push16(mem, self.ip);

        let entry = u32::from(vector) * 4;
        self.ip = mem.read_u16(entry);
        self.regs.set_seg(SegReg::CS, mem.read_u16(entry + 2));
    }

    /// Returns from an interrupt routine, as `IRET` does.
    ///
    /// This pops what [`Cpu::interrupt`] pushed: the return address and
    /// then the flags, which brings back the interrupt and trap flags as
    /// they were.
    pub(super) fn interrupt_return(&mut self, mem: &Memory) {
        self.ip = self.pop16(mem);
        let segment = self.pop16(mem);
        self.regs.set_seg(SegReg::CS, segment);
        let image = self.pop16(mem);
        self.flags = Flags::from_image(image);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuModel, Reg16};

    /// A processor running at `1000:0100` with its stack at `4000:0100`.
    fn running_cpu() -> Cpu {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.ip = 0x0100;
        cpu.regs.set_seg(SegReg::SS, 0x4000);
        cpu.regs.set16(Reg16::SP, 0x0100);
        cpu
    }

    /// Points an interrupt vector at a routine.
    fn set_vector(mem: &mut Memory, vector: u8, segment: u16, offset: u16) {
        let entry = u32::from(vector) * 4;
        mem.write_u16(entry, offset);
        mem.write_u16(entry + 2, segment);
    }

    #[test]
    fn an_interrupt_goes_to_the_routine_its_vector_names() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        set_vector(&mut mem, 0x21, 0xF000, 0x1234);

        cpu.interrupt(&mut mem, 0x21);

        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x1234);
    }

    #[test]
    fn an_interrupt_pushes_the_flags_then_the_return_address() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        cpu.flags = Flags::CF | Flags::IF;

        cpu.interrupt(&mut mem, 0x21);

        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FA);
        // The saved flags still have the interrupt flag set.
        assert_eq!(mem.read_u16(0x400FE), 0xF203);
        assert_eq!(mem.read_u16(0x400FC), 0x1000);
        assert_eq!(mem.read_u16(0x400FA), 0x0100);
    }

    #[test]
    fn an_interrupt_clears_the_interrupt_and_trap_flags_only() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        cpu.flags = Flags::all();

        cpu.interrupt(&mut mem, 0x21);

        assert_eq!(cpu.flags, Flags::all() - Flags::IF - Flags::TF);
    }

    #[test]
    fn the_last_vector_sits_at_the_top_of_the_table() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        set_vector(&mut mem, 0xFF, 0x2000, 0x0010);
        assert_eq!(mem.read_u16(0x003FC), 0x0010);

        cpu.interrupt(&mut mem, 0xFF);

        assert_eq!(cpu.regs.seg(SegReg::CS), 0x2000);
        assert_eq!(cpu.ip, 0x0010);
    }

    #[test]
    fn returning_restores_the_address_and_the_flags() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        set_vector(&mut mem, 0x21, 0xF000, 0x1234);
        cpu.flags = Flags::ZF | Flags::IF | Flags::TF;
        let before = cpu.clone();

        cpu.interrupt(&mut mem, 0x21);
        cpu.interrupt_return(&mem);

        assert_eq!(cpu, before);
    }
}
