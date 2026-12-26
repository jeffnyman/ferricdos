//! The stack.
//!
//! The stack lives in the stack segment and grows downward: a push lowers
//! SP by two and then stores a word at `SS:SP`, and a pop reads the word
//! there and then raises SP by two. This follows the description of stack
//! operation in Intel's iAPX 86/88, 186/188 User's Manual.

use super::{Cpu, Reg16, SegReg};
use crate::memory::Memory;

impl Cpu {
    /// Pushes a word onto the stack.
    pub(super) fn push16(&mut self, mem: &mut Memory, value: u16) {
        let sp = self.regs.get16(Reg16::SP).wrapping_sub(2);
        self.regs.set16(Reg16::SP, sp);
        self.write_mem16(mem, SegReg::SS, sp, value);
    }

    /// Pops a word off the stack.
    pub(super) fn pop16(&mut self, mem: &Memory) -> u16 {
        let sp = self.regs.get16(Reg16::SP);
        let value = self.read_mem16(mem, SegReg::SS, sp);
        self.regs.set16(Reg16::SP, sp.wrapping_add(2));
        value
    }

    /// Pushes all eight 16-bit registers, as the 80186's `PUSHA` does.
    ///
    /// They go on in encoding order: AX, CX, DX, BX, SP, BP, SI, DI. The
    /// value stored for SP is the one it had before the first push.
    pub(super) fn push_all(&mut self, mem: &mut Memory) {
        let original_sp = self.regs.get16(Reg16::SP);
        for encoding in 0..8 {
            let register = Reg16::from_encoding(encoding);
            let value = if register == Reg16::SP {
                original_sp
            } else {
                self.regs.get16(register)
            };
            self.push16(mem, value);
        }
    }

    /// Pops what `PUSHA` pushed, as the 80186's `POPA` does.
    ///
    /// The word stored for SP is skipped, not loaded. SP ends up where
    /// popping eight words leaves it.
    pub(super) fn pop_all(&mut self, mem: &Memory) {
        for encoding in (0..8).rev() {
            let register = Reg16::from_encoding(encoding);
            let value = self.pop16(mem);
            if register != Reg16::SP {
                self.regs.set16(register, value);
            }
        }
    }

    /// Sets up a procedure's stack frame, as the 80186's `ENTER` does.
    ///
    /// The caller's BP is pushed and BP is pointed at it, which makes it
    /// the new frame pointer. Then SP is lowered by `size` to leave room
    /// for local variables.
    ///
    /// `level` is for languages that nest one procedure inside another,
    /// where the inner one may use the outer one's variables. Only its
    /// low five bits count. When it is not zero, the frame also gets a
    /// copy of the frame pointers of the enclosing procedures, taken from
    /// the caller's frame, followed by its own.
    pub(super) fn enter(&mut self, mem: &mut Memory, size: u16, level: u8) {
        let level = level & 0x1F;

        self.push16(mem, self.regs.get16(Reg16::BP));
        let frame = self.regs.get16(Reg16::SP);

        if level > 0 {
            for _ in 1..level {
                let bp = self.regs.get16(Reg16::BP).wrapping_sub(2);
                self.regs.set16(Reg16::BP, bp);
                let pointer = self.read_mem16(mem, SegReg::SS, bp);
                self.push16(mem, pointer);
            }
            self.push16(mem, frame);
        }

        self.regs.set16(Reg16::BP, frame);
        let sp = self.regs.get16(Reg16::SP).wrapping_sub(size);
        self.regs.set16(Reg16::SP, sp);
    }

    /// Takes down the frame `ENTER` set up, as the 80186's `LEAVE` does.
    ///
    /// SP goes back to the frame pointer, which discards the local
    /// variables, and the caller's BP is popped.
    pub(super) fn leave(&mut self, mem: &Memory) {
        self.regs.set16(Reg16::SP, self.regs.get16(Reg16::BP));
        let bp = self.pop16(mem);
        self.regs.set16(Reg16::BP, bp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// A processor with its stack at `4000:0100` and DS somewhere else.
    fn cpu_with_stack() -> Cpu {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::SS, 0x4000);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::SP, 0x0100);
        cpu
    }

    #[test]
    fn push_lowers_sp_and_stores_the_word_there() {
        let mut cpu = cpu_with_stack();
        let mut mem = Memory::new();

        cpu.push16(&mut mem, 0x1234);

        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
        assert_eq!(mem.read_u16(0x400FE), 0x1234);
        // Nothing lands in the data segment.
        assert_eq!(mem.read_u16(0x200FE), 0);
    }

    #[test]
    fn pop_returns_the_word_and_raises_sp() {
        let mut cpu = cpu_with_stack();
        let mut mem = Memory::new();
        mem.write_u16(0x40100, 0xBEEF);

        assert_eq!(cpu.pop16(&mem), 0xBEEF);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0102);
    }

    #[test]
    fn words_come_off_in_the_reverse_of_the_order_they_went_on() {
        let mut cpu = cpu_with_stack();
        let mut mem = Memory::new();

        cpu.push16(&mut mem, 1);
        cpu.push16(&mut mem, 2);
        cpu.push16(&mut mem, 3);

        assert_eq!(cpu.pop16(&mem), 3);
        assert_eq!(cpu.pop16(&mem), 2);
        assert_eq!(cpu.pop16(&mem), 1);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn sp_wraps_around_the_bottom_of_the_segment() {
        let mut cpu = cpu_with_stack();
        let mut mem = Memory::new();
        cpu.regs.set16(Reg16::SP, 0x0000);

        cpu.push16(&mut mem, 0x1234);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0xFFFE);
        assert_eq!(mem.read_u16(0x4FFFE), 0x1234);

        assert_eq!(cpu.pop16(&mem), 0x1234);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0000);
    }

    #[test]
    fn an_odd_sp_can_split_a_word_across_the_end_of_the_segment() {
        let mut cpu = cpu_with_stack();
        let mut mem = Memory::new();
        cpu.regs.set16(Reg16::SP, 0x0001);

        // SP becomes FFFF, so the low byte is at 4FFFF and the high byte
        // wraps to 40000, not on into 50000.
        cpu.push16(&mut mem, 0x1234);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0xFFFF);
        assert_eq!(mem.read_u8(0x4FFFF), 0x34);
        assert_eq!(mem.read_u8(0x40000), 0x12);
        assert_eq!(mem.read_u8(0x50000), 0x00);

        assert_eq!(cpu.pop16(&mem), 0x1234);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0001);
    }
}
