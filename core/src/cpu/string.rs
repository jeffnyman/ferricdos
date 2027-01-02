//! The string instructions.
//!
//! These work on a run of bytes or words in memory, one element per step.
//! The source is at `DS:SI` and the destination at `ES:DI`, and each step
//! moves whichever index registers it used on to the next element: up if
//! the direction flag is clear, down if it is set. A repeat prefix turns
//! one step into a loop that counts CX down to zero.
//!
//! The 80186 added two more, `INS` and `OUTS`, which put a port at one end:
//! `INS` fills memory from the port named in DX and `OUTS` sends memory to
//! it. This follows the descriptions of the string instructions and the
//! repeat prefixes in Intel's iAPX 86/88, 186/188 User's Manual.
//!
//! On the 80286 a word at offset `FFFF` cannot be read or written, and
//! a string instruction that comes to one raises an exception. By then
//! the processor has done part of the step, and it leaves that part
//! done. Intel's manual does not go into it. What is here was read off
//! the tests recorded from a real 80286, and is set out at
//! [`Cpu::string_fault`].

use super::alu::AluOp;
use super::modrm::Width;
use super::{Cpu, Flags, Reg16, SegReg};
use crate::io::{InterruptLine, IoBus};
use crate::memory::Memory;

/// One of the string instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StringOp {
    /// Copy an element from the source to the destination.
    Movs,
    /// Compare the source element with the destination element.
    Cmps,
    /// Store the accumulator at the destination.
    Stos,
    /// Load the accumulator from the source.
    Lods,
    /// Compare the accumulator with the destination element.
    Scas,
    /// Read the port in DX and store the result at the destination.
    Ins,
    /// Write the source element to the port in DX.
    Outs,
}

impl StringOp {
    /// The string instruction an opcode names, if it is one. Bit 0 of the
    /// opcode, which chooses bytes or words, is ignored.
    pub(super) fn from_opcode(opcode: u8) -> Option<Self> {
        match opcode & 0xFE {
            0x6C => Some(Self::Ins),
            0x6E => Some(Self::Outs),
            0xA4 => Some(Self::Movs),
            0xA6 => Some(Self::Cmps),
            0xAA => Some(Self::Stos),
            0xAC => Some(Self::Lods),
            0xAE => Some(Self::Scas),
            _ => None,
        }
    }

    /// Whether the instruction compares, and so can end a repeat early.
    fn compares(self) -> bool {
        matches!(self, Self::Cmps | Self::Scas)
    }
}

/// Which repeat prefix an instruction has.
///
/// Both repeat while CX is not zero. They differ only in front of `CMPS`
/// and `SCAS`, where each adds a second condition on the zero flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Repeat {
    /// `REP` or `REPE`, opcode `F3`: when comparing, carry on only while
    /// the elements are equal.
    WhileEqual,
    /// `REPNE`, opcode `F2`: when comparing, carry on only while the
    /// elements differ.
    WhileNotEqual,
}

/// How a string instruction ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StringOutcome {
    /// It did everything it was going to do.
    Finished,
    /// It stopped partway through a repeat because an interrupt is
    /// waiting. The registers say where it got to, so executing it again
    /// picks up from there.
    Interrupted,
}

impl Cpu {
    /// Executes a string instruction, repeating it if it has a prefix.
    ///
    /// `source_segment` is where the source is read from: DS, unless the
    /// instruction has a segment override. The destination is always in ES.
    ///
    /// A repeated instruction with CX already zero does nothing at all.
    /// Between repetitions the processor looks for an interrupt, so that a
    /// long copy cannot shut interrupts out for its whole length.
    pub(super) fn string(
        &mut self,
        mem: &mut Memory,
        io: &mut (impl IoBus + InterruptLine),
        op: StringOp,
        width: Width,
        source_segment: SegReg,
        repeat: Option<Repeat>,
    ) -> StringOutcome {
        let Some(repeat) = repeat else {
            if self.string_fault(io, op, width).is_none() {
                self.string_once(mem, io, op, width, source_segment);
            }
            return StringOutcome::Finished;
        };

        loop {
            let count = self.regs.get16(Reg16::CX);
            if count == 0 {
                return StringOutcome::Finished;
            }

            if let Some(counted) = self.string_fault(io, op, width) {
                // The count goes down for as many steps as the
                // processor had counted before it gave up. With one
                // step left and two counted, it goes past zero and
                // comes around to FFFF.
                let count = count.wrapping_sub(counted);
                self.regs.set16(Reg16::CX, count);
                self.settle();
                return StringOutcome::Finished;
            }
            self.string_once(mem, io, op, width, source_segment);
            // Counting down does not affect the flags, so a comparison's
            // result survives it.
            let count = count.wrapping_sub(1);
            self.regs.set16(Reg16::CX, count);

            if op.compares() {
                let equal = self.flags.contains(Flags::ZF);
                if equal != (repeat == Repeat::WhileEqual) {
                    return StringOutcome::Finished;
                }
            }
            if count == 0 {
                return StringOutcome::Finished;
            }
            if self.interrupt_is_waiting(io) {
                return StringOutcome::Interrupted;
            }
        }
    }

    /// Deals with a step that the 80286 cannot finish because a word
    /// it needs is at offset `FFFF`. If this is such a step, the
    /// exception is noted, the registers are left as the processor
    /// leaves them, and the answer is how many steps a repeat has
    /// counted off by then.
    ///
    /// The processor moves an index register on as it uses it,
    /// whether or not the word there could be reached, and then
    /// stops. So a step that fails on its first word has moved one
    /// register, and one that fails on its second has moved both:
    ///
    /// - `MOVS` reads the source first. Failing there, only SI moves.
    ///   Failing at the destination, both do.
    /// - `CMPS` reads the destination first. Failing there, only DI
    ///   moves. Failing at the source, both do.
    /// - The rest use one register, and it moves.
    ///
    /// Nothing is copied, the accumulator and the flags are not
    /// touched, and nothing goes out to a port.
    ///
    /// A repeat counts the failed step as done, with two oddities. A
    /// `CMPS` that fails on its first word has not counted it yet. And
    /// a step that fails on a write, in `MOVS`, `STOS` or `INS`, is
    /// found out late, after the processor has counted the step that
    /// would have come next as well.
    fn string_fault(&mut self, io: &mut impl IoBus, op: StringOp, width: Width) -> Option<u16> {
        if !self.has_exceptions() || width != Width::Word {
            return None;
        }
        let at_end = |register| self.regs.get16(register) == 0xFFFF;
        let (source, destination) = (at_end(Reg16::SI), at_end(Reg16::DI));

        // Which registers move, and how many steps have been counted.
        let (moves_si, moves_di, counted) = match op {
            StringOp::Movs if source => (true, false, 1),
            StringOp::Movs if destination => (true, true, 2),
            StringOp::Cmps if destination => (false, true, 0),
            StringOp::Cmps if source => (true, true, 1),
            StringOp::Lods | StringOp::Outs if source => (true, false, 1),
            StringOp::Scas if destination => (false, true, 1),
            StringOp::Stos | StringOp::Ins if destination => (false, true, 2),
            _ => return None,
        };

        // The port is read before the write that fails.
        if op == StringOp::Ins {
            io.read_u16(self.regs.get16(Reg16::DX));
        }
        let step = self.string_step(width);
        if moves_si {
            let si = self.regs.get16(Reg16::SI);
            self.regs.set16(Reg16::SI, si.wrapping_add(step));
        }
        if moves_di {
            let di = self.regs.get16(Reg16::DI);
            self.regs.set16(Reg16::DI, di.wrapping_add(step));
        }
        self.settle();
        self.fault(super::interrupt::GENERAL_PROTECTION);
        Some(counted)
    }

    /// How far a step moves an index register: the size of an
    /// element, in the direction the direction flag says.
    fn string_step(&self, width: Width) -> u16 {
        let size = (width.bits() / 8) as u16;
        if self.flags.contains(Flags::DF) {
            size.wrapping_neg()
        } else {
            size
        }
    }

    /// Performs one step of a string instruction.
    fn string_once(
        &mut self,
        mem: &mut Memory,
        io: &mut impl IoBus,
        op: StringOp,
        width: Width,
        source: SegReg,
    ) {
        let accumulator = Reg16::AX as u8;
        let si = self.regs.get16(Reg16::SI);
        let di = self.regs.get16(Reg16::DI);

        let (uses_si, uses_di) = match op {
            StringOp::Movs => {
                let value = self.read_string(mem, width, source, si);
                self.write_string(mem, width, di, value);
                (true, true)
            }
            StringOp::Cmps => {
                let a = self.read_string(mem, width, source, si);
                let b = self.read_string(mem, width, SegReg::ES, di);
                self.alu(AluOp::Cmp, width, a, b);
                (true, true)
            }
            StringOp::Stos => {
                let value = self.reg(width, accumulator);
                self.write_string(mem, width, di, value);
                (false, true)
            }
            StringOp::Lods => {
                let value = self.read_string(mem, width, source, si);
                self.set_reg(width, accumulator, value);
                (true, false)
            }
            StringOp::Scas => {
                let a = self.reg(width, accumulator);
                let b = self.read_string(mem, width, SegReg::ES, di);
                self.alu(AluOp::Cmp, width, a, b);
                (false, true)
            }
            StringOp::Ins => {
                let port = self.regs.get16(Reg16::DX);
                let value = match width {
                    Width::Byte => u16::from(io.read_u8(port)),
                    Width::Word => io.read_u16(port),
                };
                self.write_string(mem, width, di, value);
                (false, true)
            }
            StringOp::Outs => {
                let port = self.regs.get16(Reg16::DX);
                let value = self.read_string(mem, width, source, si);
                match width {
                    Width::Byte => io.write_u8(port, value as u8),
                    Width::Word => io.write_u16(port, value),
                }
                (true, false)
            }
        };

        let step = self.string_step(width);
        if uses_si {
            self.regs.set16(Reg16::SI, si.wrapping_add(step));
        }
        if uses_di {
            self.regs.set16(Reg16::DI, di.wrapping_add(step));
        }
    }

    /// Reads one string element.
    fn read_string(&self, mem: &Memory, width: Width, segment: SegReg, offset: u16) -> u16 {
        match width {
            Width::Byte => u16::from(self.read_mem8(mem, segment, offset)),
            Width::Word => self.read_mem16(mem, segment, offset),
        }
    }

    /// Writes one string element to the destination, which is always in ES.
    fn write_string(&self, mem: &mut Memory, width: Width, offset: u16, value: u16) {
        match width {
            Width::Byte => self.write_mem8(mem, SegReg::ES, offset, value as u8),
            Width::Word => self.write_mem16(mem, SegReg::ES, offset, value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuModel, Reg8};
    use crate::io::{Ports, RequestLine};

    use StringOp::*;
    use Width::{Byte, Word};

    const SOURCE: u32 = 0x20000;
    const DESTINATION: u32 = 0x30000;

    /// A processor with DS at `2000`, ES at `3000`, and both index
    /// registers at `0010`.
    fn cpu() -> Cpu {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set_seg(SegReg::ES, 0x3000);
        cpu.regs.set16(Reg16::SI, 0x0010);
        cpu.regs.set16(Reg16::DI, 0x0010);
        cpu
    }

    /// Runs a string instruction with the usual source segment and nothing
    /// on the ports.
    fn run(
        cpu: &mut Cpu,
        mem: &mut Memory,
        op: StringOp,
        width: Width,
        repeat: Option<Repeat>,
    ) -> StringOutcome {
        cpu.string(mem, &mut Ports::new(), op, width, SegReg::DS, repeat)
    }

    #[test]
    fn opcodes_name_the_string_instructions_in_pairs() {
        let pairs = [
            (0xA4, Movs),
            (0xA6, Cmps),
            (0xAA, Stos),
            (0xAC, Lods),
            (0xAE, Scas),
            (0x6C, Ins),
            (0x6E, Outs),
        ];
        for (opcode, op) in pairs {
            assert_eq!(StringOp::from_opcode(opcode), Some(op));
            assert_eq!(StringOp::from_opcode(opcode + 1), Some(op));
        }
        // A8 and A9 sit in the middle of the block and are TEST.
        assert_eq!(StringOp::from_opcode(0xA8), None);
        assert_eq!(StringOp::from_opcode(0xA9), None);
    }

    #[test]
    fn movs_copies_one_element_and_advances_both_indexes() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.write_u16(SOURCE + 0x10, 0x1234);

        run(&mut cpu, &mut mem, Movs, Byte, None);
        assert_eq!(mem.read_u16(DESTINATION + 0x10), 0x0034);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0011);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0011);

        let mut cpu = self::cpu();
        run(&mut cpu, &mut mem, Movs, Word, None);
        assert_eq!(mem.read_u16(DESTINATION + 0x10), 0x1234);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0012);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0012);
    }

    #[test]
    fn the_direction_flag_makes_the_indexes_go_down() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        cpu.flags = Flags::DF;

        run(&mut cpu, &mut mem, Movs, Byte, None);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x000F);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x000F);

        run(&mut cpu, &mut mem, Movs, Word, None);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x000D);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x000D);
    }

    #[test]
    fn the_indexes_wrap_within_their_segments() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        cpu.regs.set16(Reg16::SI, 0xFFFF);
        cpu.regs.set16(Reg16::DI, 0xFFFF);
        mem.write_u8(SOURCE + 0xFFFF, 0x77);

        run(&mut cpu, &mut mem, Movs, Byte, None);
        assert_eq!(mem.read_u8(DESTINATION + 0xFFFF), 0x77);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0000);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0000);
    }

    #[test]
    fn stos_stores_the_accumulator_and_advances_di_only() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        cpu.regs.set16(Reg16::AX, 0xABCD);

        run(&mut cpu, &mut mem, Stos, Byte, None);
        assert_eq!(mem.read_u16(DESTINATION + 0x10), 0x00CD);
        run(&mut cpu, &mut mem, Stos, Word, None);
        assert_eq!(mem.read_u16(DESTINATION + 0x11), 0xABCD);

        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0013);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0010);
    }

    #[test]
    fn lods_loads_the_accumulator_and_advances_si_only() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.load(SOURCE + 0x10, &[0x11, 0x22, 0x33]);
        cpu.regs.set16(Reg16::AX, 0xFFFF);

        run(&mut cpu, &mut mem, Lods, Byte, None);
        // A byte load leaves AH alone.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFF11);
        run(&mut cpu, &mut mem, Lods, Word, None);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x3322);

        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0013);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0010);
    }

    #[test]
    fn cmps_subtracts_the_destination_from_the_source_for_flags_only() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.write_u8(SOURCE + 0x10, 0x01);
        mem.write_u8(DESTINATION + 0x10, 0x02);

        run(&mut cpu, &mut mem, Cmps, Byte, None);
        // 1 - 2 borrows, so the source is the smaller.
        assert!(cpu.flags.contains(Flags::CF | Flags::SF));
        assert!(!cpu.flags.contains(Flags::ZF));
        assert_eq!(mem.read_u8(SOURCE + 0x10), 0x01);
        assert_eq!(mem.read_u8(DESTINATION + 0x10), 0x02);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0011);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0011);
    }

    #[test]
    fn scas_subtracts_the_destination_from_the_accumulator_for_flags_only() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.write_u16(DESTINATION + 0x10, 0x1234);
        cpu.regs.set16(Reg16::AX, 0x1234);

        run(&mut cpu, &mut mem, Scas, Word, None);
        assert!(cpu.flags.contains(Flags::ZF));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0012);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0010);
    }

    #[test]
    fn only_the_source_follows_a_segment_override() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        cpu.regs.set_seg(SegReg::SS, 0x4000);
        mem.write_u8(0x40010, 0x99);

        cpu.string(&mut mem, &mut Ports::new(), Movs, Byte, SegReg::SS, None);
        assert_eq!(mem.read_u8(DESTINATION + 0x10), 0x99);

        // SCAS has no source in memory, so the override has nothing to do.
        let mut cpu = self::cpu();
        cpu.regs.set8(Reg8::AL, 0x99);
        cpu.string(&mut mem, &mut Ports::new(), Scas, Byte, SegReg::SS, None);
        assert!(cpu.flags.contains(Flags::ZF));
    }

    #[test]
    fn a_repeat_does_cx_elements_and_leaves_cx_zero() {
        for repeat in [Repeat::WhileEqual, Repeat::WhileNotEqual] {
            let mut cpu = cpu();
            let mut mem = Memory::new();
            mem.load(SOURCE + 0x10, &[1, 2, 3, 4, 5]);
            cpu.regs.set16(Reg16::CX, 4);

            let outcome = run(&mut cpu, &mut mem, Movs, Byte, Some(repeat));

            assert_eq!(outcome, StringOutcome::Finished);
            assert_eq!(mem.read_u16(DESTINATION + 0x10), 0x0201);
            assert_eq!(mem.read_u16(DESTINATION + 0x12), 0x0403);
            // The fifth byte was not asked for.
            assert_eq!(mem.read_u8(DESTINATION + 0x14), 0);
            assert_eq!(cpu.regs.get16(Reg16::CX), 0);
            assert_eq!(cpu.regs.get16(Reg16::SI), 0x0014);
            assert_eq!(cpu.regs.get16(Reg16::DI), 0x0014);
        }
    }

    #[test]
    fn a_repeat_with_cx_zero_does_nothing() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.write_u8(SOURCE + 0x10, 0x55);
        cpu.flags = Flags::CF;
        let before = cpu.clone();

        run(&mut cpu, &mut mem, Movs, Byte, Some(Repeat::WhileEqual));
        run(&mut cpu, &mut mem, Cmps, Byte, Some(Repeat::WhileEqual));

        assert_eq!(cpu, before);
        assert_eq!(mem.read_u8(DESTINATION + 0x10), 0);
    }

    #[test]
    fn a_repeated_stos_fills_memory() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        cpu.regs.set16(Reg16::AX, 0xBEEF);
        cpu.regs.set16(Reg16::CX, 3);

        run(&mut cpu, &mut mem, Stos, Word, Some(Repeat::WhileEqual));

        for n in 0..3 {
            assert_eq!(mem.read_u16(DESTINATION + 0x10 + n * 2), 0xBEEF);
        }
        assert_eq!(mem.read_u16(DESTINATION + 0x16), 0);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0016);
    }

    #[test]
    fn repe_cmps_stops_just_past_the_first_difference() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.load(SOURCE + 0x10, b"abcXef");
        mem.load(DESTINATION + 0x10, b"abcdef");
        cpu.regs.set16(Reg16::CX, 6);

        run(&mut cpu, &mut mem, Cmps, Byte, Some(Repeat::WhileEqual));

        // The differing element was compared and counted before stopping.
        assert!(!cpu.flags.contains(Flags::ZF));
        assert_eq!(cpu.regs.get16(Reg16::CX), 2);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0014);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0014);
    }

    #[test]
    fn repe_cmps_of_equal_strings_runs_out_with_the_zero_flag_set() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.load(SOURCE + 0x10, b"abc");
        mem.load(DESTINATION + 0x10, b"abc");
        cpu.regs.set16(Reg16::CX, 3);

        run(&mut cpu, &mut mem, Cmps, Byte, Some(Repeat::WhileEqual));

        assert!(cpu.flags.contains(Flags::ZF));
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
    }

    #[test]
    fn repne_scas_stops_just_past_the_element_it_was_looking_for() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.load(DESTINATION + 0x10, b"hello");
        cpu.regs.set8(Reg8::AL, b'l');
        cpu.regs.set16(Reg16::CX, 5);

        run(&mut cpu, &mut mem, Scas, Byte, Some(Repeat::WhileNotEqual));

        assert!(cpu.flags.contains(Flags::ZF));
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0013);
        assert_eq!(cpu.regs.get16(Reg16::CX), 2);
    }

    #[test]
    fn repne_scas_that_finds_nothing_runs_out_with_the_zero_flag_clear() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        mem.load(DESTINATION + 0x10, b"hello");
        cpu.regs.set8(Reg8::AL, b'z');
        cpu.regs.set16(Reg16::CX, 5);

        run(&mut cpu, &mut mem, Scas, Byte, Some(Repeat::WhileNotEqual));

        assert!(!cpu.flags.contains(Flags::ZF));
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0015);
    }

    #[test]
    fn the_zero_flag_does_not_stop_a_repeat_that_does_not_compare() {
        // Whatever the zero flag holds, MOVS goes the full count.
        for (repeat, flags) in [
            (Repeat::WhileEqual, Flags::empty()),
            (Repeat::WhileNotEqual, Flags::ZF),
        ] {
            let mut cpu = cpu();
            let mut mem = Memory::new();
            cpu.flags = flags;
            cpu.regs.set16(Reg16::CX, 3);

            run(&mut cpu, &mut mem, Movs, Byte, Some(repeat));

            assert_eq!(cpu.regs.get16(Reg16::CX), 0);
            assert_eq!(cpu.flags, flags);
        }
    }

    #[test]
    fn a_waiting_interrupt_stops_a_repeat_between_elements() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        let mut line = RequestLine::default();
        mem.load(SOURCE + 0x10, &[1, 2, 3]);
        cpu.regs.set16(Reg16::CX, 3);
        cpu.flags = Flags::IF;
        line.request = Some(0x08);

        let outcome = cpu.string(
            &mut mem,
            &mut line,
            Movs,
            Byte,
            SegReg::DS,
            Some(Repeat::WhileEqual),
        );

        // One element was done, and the registers show where to resume.
        assert_eq!(outcome, StringOutcome::Interrupted);
        assert_eq!(mem.read_u16(DESTINATION + 0x10), 0x0001);
        assert_eq!(cpu.regs.get16(Reg16::CX), 2);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0011);

        // With the interrupt out of the way, the rest follows.
        line.request = None;
        let outcome = cpu.string(
            &mut mem,
            &mut line,
            Movs,
            Byte,
            SegReg::DS,
            Some(Repeat::WhileEqual),
        );

        assert_eq!(outcome, StringOutcome::Finished);
        assert_eq!(mem.read_u16(DESTINATION + 0x11), 0x0302);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
    }

    #[test]
    fn a_repeat_that_is_done_is_not_reported_as_interrupted() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        let mut line = RequestLine::default();
        cpu.regs.set16(Reg16::CX, 1);
        cpu.flags = Flags::IF;
        line.request = Some(0x08);

        let outcome = cpu.string(
            &mut mem,
            &mut line,
            Movs,
            Byte,
            SegReg::DS,
            Some(Repeat::WhileEqual),
        );

        assert_eq!(outcome, StringOutcome::Finished);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
    }

    #[test]
    fn a_masked_interrupt_does_not_stop_a_repeat() {
        let mut cpu = cpu();
        let mut mem = Memory::new();
        let mut line = RequestLine::default();
        cpu.regs.set16(Reg16::CX, 3);
        line.request = Some(0x08);

        let outcome = cpu.string(
            &mut mem,
            &mut line,
            Movs,
            Byte,
            SegReg::DS,
            Some(Repeat::WhileEqual),
        );

        assert_eq!(outcome, StringOutcome::Finished);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
    }
}
