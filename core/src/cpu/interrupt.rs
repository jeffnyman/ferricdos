//! Interrupts.
//!
//! An interrupt is a far call that the program did not write. The
//! processor saves the flags along with the return address, and finds the
//! routine to run by number in a table at the bottom of memory. This
//! follows the description of interrupts in Intel's iAPX 86/88, 186/188
//! User's Manual.
//!
//! Interrupts come from three places. A program asks for one with `INT`.
//! Hardware outside the processor asks for one by raising a signal, which
//! the processor answers between instructions. And the processor raises
//! some itself, such as the single-step interrupt that follows every
//! instruction while the trap flag is set.
//!
//! The hardware has two signals to raise. The ordinary one comes from the
//! interrupt controller, which the processor sees as an
//! [`InterruptLine`]. The interrupt flag decides whether the processor
//! listens to it. The other is the non-maskable interrupt, which is wired
//! straight to the processor and cannot be shut out.

use super::{Cpu, Flags, SegReg};
use crate::io::InterruptLine;
use crate::memory::Memory;

/// The interrupt the processor raises when a division has no answer it
/// can store.
pub(super) const DIVIDE_ERROR: u8 = 0;

/// The interrupt that follows each instruction while the trap flag is set.
pub(super) const SINGLE_STEP: u8 = 1;

/// The interrupt the non-maskable interrupt signal raises.
pub(super) const NON_MASKABLE: u8 = 2;

/// The interrupt the processor raises for the one-byte `INT 3`, which
/// debuggers plant in a program as a breakpoint.
pub(super) const BREAKPOINT: u8 = 3;

/// The interrupt `INTO` raises when the overflow flag is set.
pub(super) const OVERFLOW: u8 = 4;

/// The interrupt the 80186's `BOUND` raises when an array index is
/// outside its limits.
pub(super) const BOUND_RANGE: u8 = 5;

/// The exception the 80286 raises for an instruction it does not
/// have.
pub(super) const INVALID_OPCODE: u8 = 6;

/// The exception the 80286 raises for a coprocessor instruction when
/// it has been told there is no coprocessor.
pub(super) const NO_COPROCESSOR: u8 = 7;

/// The exception the 80286 raises when an access runs off the end of
/// a segment, and for whatever else is not allowed and has no
/// exception of its own.
pub(super) const GENERAL_PROTECTION: u8 = 13;

impl Cpu {
    /// Asks the processor for a non-maskable interrupt.
    ///
    /// The interrupt flag does not hold this one back.
    pub fn request_nmi(&mut self) {
        self.nmi_request = true;
    }

    /// Whether there is a waiting interrupt request the processor is
    /// willing to take.
    pub(super) fn interrupt_is_waiting(&self, line: &impl InterruptLine) -> bool {
        self.nmi_request || (self.flags.contains(Flags::IF) && line.interrupt_pending())
    }

    /// Accepts a waiting interrupt request, if there is one the processor
    /// is willing to take. Returns whether it took one.
    ///
    /// The non-maskable interrupt goes first. For the other kind, the
    /// processor acknowledges the request, and whatever raised it answers
    /// with the number of the interrupt to take.
    pub(super) fn accept_interrupt_request(
        &mut self,
        mem: &mut Memory,
        line: &mut impl InterruptLine,
    ) -> bool {
        if self.nmi_request {
            self.nmi_request = false;
            self.interrupt(mem, NON_MASKABLE);
            return true;
        }

        if self.flags.contains(Flags::IF) && line.interrupt_pending() {
            let vector = line.acknowledge();
            self.interrupt(mem, vector);
            return true;
        }

        false
    }

    /// Transfers control to the routine for an interrupt.
    ///
    /// The flags are pushed first, then the far return address, so that
    /// `IRET` can undo all three. The interrupt and trap flags are cleared
    /// after the flags are saved, which keeps the routine from being
    /// interrupted or single-stepped until it decides otherwise.
    ///
    /// The routine's address comes from the interrupt vector table, which
    /// starts at address 0 and holds a four-byte far pointer per interrupt:
    /// an offset, then a segment. On the 80286 the table is wherever
    /// `LIDT` last put it, which is still address 0 unless a program has
    /// moved it. The table's limit is not checked.
    ///
    /// An interrupt is also the only thing short of a reset that gets a
    /// halted processor going again.
    pub(crate) fn interrupt(&mut self, mem: &mut Memory, vector: u8) {
        self.halted = false;

        // The processor reads the routine's address before it pushes
        // anything. The order only shows when the stack sits on top of the
        // table, so that the pushes overwrite the very entry being used.
        let entry = self.interrupts.base + u32::from(vector) * 4;
        let offset = mem.read_u16(entry);
        let segment = mem.read_u16(entry + 2);

        self.push16(mem, self.flags_image());
        self.flags.remove(Flags::IF | Flags::TF);
        self.push16(mem, self.regs.seg(SegReg::CS));
        self.push16(mem, self.ip);

        self.regs.set_seg(SegReg::CS, segment);
        self.ip = offset;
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
    use crate::io::RequestLine;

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
    fn the_vector_is_read_before_the_stack_can_overwrite_it() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        set_vector(&mut mem, 0, 0xF000, 0x1234);
        // Put the stack right on top of the entry for interrupt 0, so the
        // return address lands where the routine's address was.
        cpu.regs.set_seg(SegReg::SS, 0x0000);
        cpu.regs.set16(Reg16::SP, 0x0006);

        cpu.interrupt(&mut mem, 0);

        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x1234);
        assert_eq!(mem.read_u16(0x00000), 0x0100);
        assert_eq!(mem.read_u16(0x00002), 0x1000);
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
    fn a_maskable_request_waits_for_the_interrupt_flag() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        let mut line = RequestLine::default();
        set_vector(&mut mem, 0x08, 0xF000, 0x0800);
        line.request = Some(0x08);

        assert!(!cpu.accept_interrupt_request(&mut mem, &mut line));
        assert_eq!(cpu.ip, 0x0100);

        cpu.flags.insert(Flags::IF);
        assert!(cpu.accept_interrupt_request(&mut mem, &mut line));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0800);

        // Once accepted, the request is gone.
        cpu.flags.insert(Flags::IF);
        assert!(!cpu.accept_interrupt_request(&mut mem, &mut line));
    }

    #[test]
    fn a_non_maskable_request_ignores_the_interrupt_flag() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        let mut line = RequestLine::default();
        set_vector(&mut mem, 2, 0xF000, 0x0200);
        cpu.request_nmi();

        assert!(cpu.accept_interrupt_request(&mut mem, &mut line));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0200);
        assert!(!cpu.accept_interrupt_request(&mut mem, &mut line));
    }

    #[test]
    fn a_non_maskable_request_goes_ahead_of_a_maskable_one() {
        let mut cpu = running_cpu();
        let mut mem = Memory::new();
        let mut line = RequestLine::default();
        set_vector(&mut mem, 2, 0xF000, 0x0200);
        set_vector(&mut mem, 0x08, 0xF000, 0x0800);
        cpu.flags.insert(Flags::IF);
        line.request = Some(0x08);
        cpu.request_nmi();

        assert!(cpu.accept_interrupt_request(&mut mem, &mut line));
        assert_eq!(cpu.ip, 0x0200);

        // Entering the routine cleared the interrupt flag, so the maskable
        // request keeps waiting until the routine allows it.
        assert!(!cpu.accept_interrupt_request(&mut mem, &mut line));
        cpu.flags.insert(Flags::IF);
        assert!(cpu.accept_interrupt_request(&mut mem, &mut line));
        assert_eq!(cpu.ip, 0x0800);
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
