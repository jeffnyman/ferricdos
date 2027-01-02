//! Instruction execution.
//!
//! Opcode assignments follow the instruction set tables in Intel's
//! iAPX 86/88, 186/188 User's Manual.

use std::fmt;

use super::alu::AluOp;
use super::interrupt;
use super::modrm::{Operand, Width};
use super::shift::ShiftOp;
use super::string::{Repeat, StringOp, StringOutcome};
use super::system::status;
use super::{Cpu, CpuModel, Flags, Reg8, Reg16, SegReg};
use crate::io::{InterruptLine, IoBus};
use crate::memory::{Memory, linear_address};

/// Why the processor could not execute an instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepError {
    /// The instruction starts with an opcode the interpreter does not
    /// handle yet. The processor is left exactly as it was.
    UnimplementedOpcode(u8),
    /// Every byte of the code segment is a prefix, so there is no
    /// instruction to execute and looking for one would never end. A real
    /// processor in this state hangs. The processor is left exactly as it
    /// was.
    EndlessPrefixes,
    /// The program asked an 80286 to enter protected mode, which is not
    /// built. The processor is left exactly as it was.
    ProtectedMode,
}

impl fmt::Display for StepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnimplementedOpcode(opcode) => {
                write!(f, "opcode {opcode:02X} is not implemented")
            }
            Self::EndlessPrefixes => {
                write!(f, "the code segment holds nothing but prefixes")
            }
            Self::ProtectedMode => {
                write!(f, "the program tried to enter protected mode")
            }
        }
    }
}

impl std::error::Error for StepError {}

/// The number of bytes in a segment, which is as far as `IP` can go before
/// it is back where it started.
const CODE_SEGMENT_SIZE: u32 = 0x1_0000;

/// The most bytes an instruction can have on the 80286, prefixes
/// included. A longer one raises an exception.
const LONGEST_INSTRUCTION: u16 = 10;

impl Cpu {
    /// Executes the instruction at `CS:IP`.
    ///
    /// Before the instruction, the processor looks for an interrupt request
    /// from outside. If it accepts one, entering the interrupt routine is
    /// the whole step, and the instruction waits for the next one. A halted
    /// processor does nothing at all unless that happens.
    ///
    /// After the instruction, if the trap flag was set when it began, the
    /// processor raises the single-step interrupt.
    ///
    /// If the instruction cannot be executed, the processor is left as it
    /// was, with `IP` back at the start of the instruction.
    pub fn step_instruction(
        &mut self,
        mem: &mut Memory,
        io: &mut (impl IoBus + InterruptLine),
    ) -> Result<(), StepError> {
        // A hold-off covers exactly one instruction: the one about to run.
        let held_off = std::mem::take(&mut self.hold_off);

        if !held_off && self.accept_interrupt_request(mem, io) {
            return Ok(());
        }
        if self.halted {
            return Ok(());
        }

        // The trap flag counts as it stood before the instruction. That is
        // what lets a debugger set it with IRET and get control back after
        // exactly one instruction of the program it is stepping.
        let trap = self.flags.contains(Flags::TF);
        let start_ip = self.ip;
        // What an exception has to put back. See `fault`.
        self.settle();

        match self.execute(mem, io) {
            Ok(()) => {
                if let Some(exception) = self.work.fault.take() {
                    // The instruction could not be carried out. The
                    // registers go back to what they were, and the
                    // exception's routine is handed the address of the
                    // instruction itself, so that returning from the
                    // routine tries it again.
                    (self.regs, self.flags) = self.work.undo;
                    self.ip = start_ip;
                    self.hold_off = false;
                    self.interrupt(mem, exception);
                    return Ok(());
                }
                if trap && !self.hold_off {
                    self.interrupt(mem, interrupt::SINGLE_STEP);
                }
                Ok(())
            }
            Err(error) => {
                // An instruction is only refused while it is being decoded,
                // and decoding changes nothing but IP.
                self.ip = start_ip;
                self.hold_off = held_off;
                self.work.fault.set(None);
                Err(error)
            }
        }
    }

    /// Notes that the instruction being executed has run into an
    /// exception, on a processor that has them.
    ///
    /// The 80286 checks what an instruction is about to do, and when
    /// it cannot be done the processor abandons the instruction and
    /// raises an exception: an interrupt whose return address is the
    /// instruction itself. Intel's iAPX 286 Programmer's Reference
    /// Manual lists them with the interrupts, and says for each
    /// instruction which it can raise.
    ///
    /// Here the instruction is not stopped in its tracks. It runs to
    /// its end with nothing more written to memory, and then
    /// [`step_instruction`](Self::step_instruction) puts the registers
    /// back as they were and raises the exception. The first
    /// exception an instruction runs into is the one that counts.
    pub(super) fn fault(&self, exception: u8) {
        if self.work.fault.get().is_none() {
            self.work.fault.set(Some(exception));
        }
    }

    /// Makes what the instruction has done to the registers and
    /// flags so far stay done, even if it runs into an exception
    /// later.
    ///
    /// An exception puts the registers back as they were when the
    /// instruction started, with a few exceptions of its own: the
    /// 80286 does some things before it finds out that an instruction
    /// cannot finish, and leaves them done. A `POP` into memory has
    /// already moved SP when the write turns out to be impossible,
    /// for one. Its recorded tests show which.
    pub(super) fn settle(&mut self) {
        self.work.undo = (self.regs, self.flags);
    }

    /// Whether the instruction being executed has run into an
    /// exception and is only running out.
    pub(super) fn faulted(&self) -> bool {
        self.work.fault.get().is_some()
    }

    /// Raises the exception for an instruction the processor does not
    /// have, or refuses the instruction on a processor with no such
    /// exception.
    fn invalid_opcode(&self, opcode: u8) -> Result<(), StepError> {
        if self.has_exceptions() {
            self.fault(interrupt::INVALID_OPCODE);
            Ok(())
        } else {
            Err(StepError::UnimplementedOpcode(opcode))
        }
    }

    /// Keeps interrupts out until the instruction after this one has run.
    ///
    /// Loading a segment register does this so that a program can load SS
    /// and then SP without an interrupt arriving in between, when the two
    /// do not yet describe a usable stack.
    fn hold_off_interrupts(&mut self) {
        self.hold_off = true;
    }

    fn execute(
        &mut self,
        mem: &mut Memory,
        io: &mut (impl IoBus + InterruptLine),
    ) -> Result<(), StepError> {
        // Prefixes come first, in any number and any order. If more than one
        // segment override is given, the last one is the one that counts.
        let start_ip = self.ip;
        self.work.fetched = 0;
        let mut segment_override = None;
        let mut repeat = None;
        let mut prefixes = 0u32;
        let opcode = loop {
            // The processor puts no limit on how many prefixes an
            // instruction may have. But IP wraps within the code segment,
            // so once a segment's worth of bytes have all been prefixes,
            // the same bytes are about to come around again, forever.
            if prefixes == CODE_SEGMENT_SIZE {
                return Err(StepError::EndlessPrefixes);
            }
            prefixes += 1;

            match self.fetch_u8(mem) {
                0x26 => segment_override = Some(SegReg::ES),
                0x2E => segment_override = Some(SegReg::CS),
                0x36 => segment_override = Some(SegReg::SS),
                0x3E => segment_override = Some(SegReg::DS),
                // LOCK holds the bus for the instruction that follows. With
                // nothing else on the bus to lock out, it has no effect.
                0xF0 => {}
                // REPNE and REP make a string instruction repeat. In front
                // of anything else they do nothing, except that on the 8088
                // they change the sign of a multiplication or signed division.
                0xF2 => repeat = Some(Repeat::WhileNotEqual),
                0xF3 => repeat = Some(Repeat::WhileEqual),
                opcode => break opcode,
            }
        };

        // Where a memory operand lives when the instruction's default is DS.
        let data_segment = segment_override.unwrap_or(SegReg::DS);

        let outcome = self.execute_opcode(
            mem,
            io,
            opcode,
            start_ip,
            segment_override,
            data_segment,
            repeat,
        );
        // The 80286 will not execute an instruction longer than ten
        // bytes, which takes a pile of prefixes to write. Reading the
        // eleventh byte stopped anything from being written, and this
        // exception takes the place of any other the instruction ran
        // into on the way.
        if self.has_exceptions() && self.work.fetched > LONGEST_INSTRUCTION {
            self.work.fault.set(Some(interrupt::GENERAL_PROTECTION));
        }
        outcome
    }

    /// Executes the instruction that starts with `opcode`, whose
    /// prefixes have been read.
    #[allow(clippy::too_many_arguments)]
    fn execute_opcode(
        &mut self,
        mem: &mut Memory,
        io: &mut (impl IoBus + InterruptLine),
        opcode: u8,
        start_ip: u16,
        segment_override: Option<SegReg>,
        data_segment: SegReg,
        repeat: Option<Repeat>,
    ) -> Result<(), StepError> {
        match opcode {
            // ADD, OR, ADC, SBB, AND, SUB, XOR, and CMP share one layout.
            // Bits 3-5 of the opcode pick the operation and the low three
            // bits pick the operands. The low values 6 and 7 are other
            // instructions entirely, so they are left for the arms below.
            0x00..=0x3F if opcode & 7 < 6 => {
                let op = AluOp::from_encoding(opcode >> 3);
                let width = Width::from_opcode(opcode);

                match opcode & 6 {
                    // Register or memory operand, then register.
                    0 => {
                        let modrm = self.fetch_modrm(mem, segment_override);
                        let a = self.read_operand(mem, width, modrm.operand);
                        let b = self.reg(width, modrm.reg);
                        let result = self.alu(op, width, a, b);
                        if op.stores_result() {
                            self.write_operand(mem, width, modrm.operand, result);
                        }
                    }
                    // Register, then register or memory operand.
                    2 => {
                        let modrm = self.fetch_modrm(mem, segment_override);
                        let a = self.reg(width, modrm.reg);
                        let b = self.read_operand(mem, width, modrm.operand);
                        let result = self.alu(op, width, a, b);
                        if op.stores_result() {
                            self.set_reg(width, modrm.reg, result);
                        }
                    }
                    // AL or AX, then an immediate.
                    _ => {
                        let accumulator = Reg16::AX as u8;
                        let a = self.reg(width, accumulator);
                        let b = self.fetch_immediate(mem, width);
                        let result = self.alu(op, width, a, b);
                        if op.stores_result() {
                            self.set_reg(width, accumulator, result);
                        }
                    }
                }
            }

            // PUSH and POP a segment register, named by bits 3 and 4.
            0x06 | 0x0E | 0x16 | 0x1E => {
                let value = self.regs.seg(SegReg::from_encoding(opcode >> 3));
                self.push16(mem, value);
            }
            0x07 | 0x17 | 0x1F => {
                let value = self.pop16(mem);
                self.regs.set_seg(SegReg::from_encoding(opcode >> 3), value);
                self.hold_off_interrupts();
            }
            // POP CS fits the pattern, and the 8088 performs it. Later
            // processors reuse this opcode for other things.
            0x0F if self.model == CpuModel::Intel8088 => {
                let value = self.pop16(mem);
                self.regs.set_seg(SegReg::CS, value);
                self.hold_off_interrupts();
            }

            // On the 80286 it begins the instructions that look after
            // protected mode.
            0x0F if self.has_exceptions() => {
                return self.system_instruction(mem, segment_override);
            }

            // The adjustments that repair AL after decimal arithmetic. They
            // sit in the gaps the arithmetic block leaves.
            0x27 => self.decimal_adjust_after_add(),
            0x2F => self.decimal_adjust_after_subtract(),
            0x37 => self.ascii_adjust_after_add(),
            0x3F => self.ascii_adjust_after_subtract(),

            // INC and DEC on a 16-bit register, named by the low three bits.
            0x40..=0x47 => {
                let register = Reg16::from_encoding(opcode);
                let result = self.increment(Width::Word, self.regs.get16(register));
                self.regs.set16(register, result);
            }
            0x48..=0x4F => {
                let register = Reg16::from_encoding(opcode);
                let result = self.decrement(Width::Word, self.regs.get16(register));
                self.regs.set16(register, result);
            }

            // PUSH and POP a 16-bit register, named by the low three bits.
            0x50..=0x57 => {
                let register = Reg16::from_encoding(opcode);
                let value = if register == Reg16::SP && !self.has_exceptions() {
                    // PUSH SP stores the value SP has after the push has
                    // lowered it. The 80286 changed this to the value before.
                    self.regs.get16(Reg16::SP).wrapping_sub(2)
                } else {
                    self.regs.get16(register)
                };
                self.push16(mem, value);
            }
            0x58..=0x5F => {
                // For POP SP, the popped value replaces the raised SP.
                let value = self.pop16(mem);
                self.regs.set16(Reg16::from_encoding(opcode), value);
            }

            // Conditional jumps. The low four bits name the condition, and a
            // signed byte says how far to go if it holds.
            0x70..=0x7F => self.jump_short_if(mem, self.condition(opcode)),
            // On the 8088, 60-6F are the same sixteen jumps over again. Later
            // processors put new instructions here.
            0x60..=0x6F if self.model == CpuModel::Intel8088 => {
                self.jump_short_if(mem, self.condition(opcode));
            }

            // From here to the string I/O below are the instructions the
            // 80186 added in that space.
            //
            // PUSHA pushes all eight 16-bit registers and POPA pops them.
            0x60 => self.push_all(mem),
            0x61 => self.pop_all(mem),

            // BOUND checks that a signed array index in a register lies
            // between two limits held in memory, the lower one first. If
            // it does not, the processor raises an interrupt, and the
            // routine is handed the address of the BOUND itself, prefixes
            // included, not of the instruction after it. The limits have
            // to be in memory.
            0x62 => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let Operand::Memory { segment, offset } = modrm.operand else {
                    return self.invalid_opcode(opcode);
                };
                let index = self.regs.get16(Reg16::from_encoding(modrm.reg)) as i16;
                let lower = self.read_mem16(mem, segment, offset) as i16;
                let upper = self.read_mem16(mem, segment, offset.wrapping_add(2)) as i16;

                if index < lower || index > upper {
                    if self.has_exceptions() {
                        self.fault(interrupt::BOUND_RANGE);
                    } else {
                        self.ip = start_ip;
                        self.interrupt(mem, interrupt::BOUND_RANGE);
                    }
                }
            }

            // PUSH an immediate. 68 takes a word. 6A takes a byte and
            // sign-extends it, since what goes on the stack is always a
            // word.
            0x68 => {
                let value = self.fetch_u16(mem);
                self.push16(mem, value);
            }
            0x6A => {
                let value = self.fetch_u8(mem) as i8 as u16;
                self.push16(mem, value);
            }

            // IMUL with three operands: a register receives a register or
            // memory operand times an immediate. 69 takes a word immediate
            // and 6B a sign-extended byte. Unlike the one-operand IMUL,
            // the product is a single word and the accumulator plays no
            // part.
            0x69 | 0x6B => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let immediate = if opcode == 0x6B {
                    self.fetch_u8(mem) as i8 as u16
                } else {
                    self.fetch_u16(mem)
                };
                let value = self.read_operand16(mem, modrm.operand);
                let product = self.multiply_by_immediate(value, immediate);
                self.regs.set16(Reg16::from_encoding(modrm.reg), product);
            }

            // INS and OUTS, the string instructions for ports.
            0x6C..=0x6F => {
                self.string_instruction(mem, io, opcode, data_segment, repeat, start_ip)?;
            }

            // The same eight operations with an immediate as the second
            // operand. Here the ModR/M reg field picks the operation.
            //
            // 80 takes a byte immediate and 81 a word. 83 works on words but
            // takes a byte immediate and sign-extends it, which saves a byte
            // for small constants. 82 is a duplicate of 80.
            0x80..=0x83 => {
                let width = Width::from_opcode(opcode);
                let modrm = self.fetch_modrm(mem, segment_override);
                let op = AluOp::from_encoding(modrm.reg);

                let a = self.read_operand(mem, width, modrm.operand);
                let b = if opcode == 0x83 {
                    self.fetch_u8(mem) as i8 as u16
                } else {
                    self.fetch_immediate(mem, width)
                };

                let result = self.alu(op, width, a, b);
                if op.stores_result() {
                    self.write_operand(mem, width, modrm.operand, result);
                }
            }

            // TEST a register against a register or memory operand. TEST is
            // AND that keeps only the flags, as CMP is to SUB.
            0x84 | 0x85 => {
                let width = Width::from_opcode(opcode);
                let modrm = self.fetch_modrm(mem, segment_override);
                let a = self.read_operand(mem, width, modrm.operand);
                let b = self.reg(width, modrm.reg);
                self.alu(AluOp::And, width, a, b);
            }

            // XCHG swaps a register with a register or memory operand.
            0x86 | 0x87 => {
                let width = Width::from_opcode(opcode);
                let modrm = self.fetch_modrm(mem, segment_override);
                let from_operand = self.read_operand(mem, width, modrm.operand);
                let from_register = self.reg(width, modrm.reg);
                self.write_operand(mem, width, modrm.operand, from_register);
                self.set_reg(width, modrm.reg, from_operand);
            }

            // MOV between a register and a register or memory operand. Bit 0
            // of the opcode chooses bytes or words. Bit 1 chooses the
            // direction: clear moves the register out, set moves it in.
            0x88 => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let value = self.regs.get8(Reg8::from_encoding(modrm.reg));
                self.write_operand8(mem, modrm.operand, value);
            }
            0x89 => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let value = self.regs.get16(Reg16::from_encoding(modrm.reg));
                self.write_operand16(mem, modrm.operand, value);
            }
            0x8A => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let value = self.read_operand8(mem, modrm.operand);
                self.regs.set8(Reg8::from_encoding(modrm.reg), value);
            }
            0x8B => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let value = self.read_operand16(mem, modrm.operand);
                self.regs.set16(Reg16::from_encoding(modrm.reg), value);
            }

            // MOV between a segment register and a register or memory
            // operand. The reg field has three bits but there are only four
            // segment registers; the 8088 ignores the top bit.
            0x8C => {
                let modrm = self.fetch_modrm(mem, segment_override);
                if self.has_exceptions() && modrm.reg >= 4 {
                    return self.invalid_opcode(opcode);
                }
                let value = self.regs.seg(SegReg::from_encoding(modrm.reg));
                self.write_operand16(mem, modrm.operand, value);
            }
            0x8E => {
                let modrm = self.fetch_modrm(mem, segment_override);
                // The 80286 has only the four segment registers, and
                // will not load CS this way.
                if self.has_exceptions() && (modrm.reg >= 4 || modrm.reg == 1) {
                    return self.invalid_opcode(opcode);
                }
                let value = self.read_operand16(mem, modrm.operand);
                self.regs.set_seg(SegReg::from_encoding(modrm.reg), value);
                self.hold_off_interrupts();
            }

            // LEA loads the offset of a memory operand, not what is there.
            // It is the addressing arithmetic with the memory access left
            // off, so a register operand has no meaning.
            0x8D => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let Operand::Memory { offset, .. } = modrm.operand else {
                    return self.invalid_opcode(opcode);
                };
                self.regs.set16(Reg16::from_encoding(modrm.reg), offset);
            }

            // POP into a register or memory operand. Only reg 0 is defined.
            0x8F => {
                let modrm = self.fetch_modrm(mem, segment_override);
                if modrm.reg != 0 {
                    return self.invalid_opcode(opcode);
                }
                let value = self.pop16(mem);
                // If the write cannot be done, the 80286 leaves the
                // word popped all the same.
                if !self.faulted() {
                    self.settle();
                }
                self.write_operand16(mem, modrm.operand, value);
            }

            // NOP, which is really XCHG AX, AX.
            0x90 => {}

            // XCHG AX with another 16-bit register. NOP above is the first
            // of these, with AX swapping with itself.
            0x91..=0x97 => {
                let register = Reg16::from_encoding(opcode);
                let ax = self.regs.get16(Reg16::AX);
                self.regs.set16(Reg16::AX, self.regs.get16(register));
                self.regs.set16(register, ax);
            }

            // CBW widens the signed byte in AL to a word in AX, and CWD
            // widens the signed word in AX to DX and AX. Each fills the
            // high half with copies of the sign bit, which is what IDIV
            // needs in front of it.
            0x98 => {
                let al = self.regs.get8(Reg8::AL);
                self.regs.set16(Reg16::AX, al as i8 as u16);
            }
            0x99 => {
                let negative = self.regs.get16(Reg16::AX) & 0x8000 != 0;
                self.regs
                    .set16(Reg16::DX, if negative { 0xFFFF } else { 0 });
            }

            // CALL a far address: an offset, then a segment. The return
            // address is pushed segment first, so the offset is on top.
            0x9A => {
                let offset = self.fetch_u16(mem);
                let segment = self.fetch_u16(mem);
                self.call_far(mem, segment, offset);
            }

            // WAIT holds the processor until a coprocessor says it is
            // done. With no coprocessor there is nothing to wait for.
            // On the 80286 an operating system can ask to be told of
            // a WAIT after it has switched tasks.
            0x9B => {
                if self.status_has(status::MONITOR) && self.status_has(status::TASK_SWITCHED) {
                    self.fault(interrupt::NO_COPROCESSOR);
                }
            }

            // PUSHF and POPF move the flags to and from the stack.
            0x9C => self.push16(mem, self.flags_image()),
            0x9D => {
                let image = self.pop16(mem);
                self.flags = Flags::from_image(image);
            }

            // SAHF copies AH into the low byte of the flags, which holds SF,
            // ZF, AF, PF, and CF. LAHF copies that byte into AH. The pair
            // exists to make translated 8080 programs work.
            0x9E => {
                let low = u16::from(self.regs.get8(Reg8::AH));
                let high = self.flags.image() & 0xFF00;
                self.flags = Flags::from_image(high | low);
            }
            0x9F => self.regs.set8(Reg8::AH, self.flags.image() as u8),

            // MOV AL, [offset] and MOV AX, [offset].
            0xA0 => {
                let offset = self.fetch_u16(mem);
                let value = self.read_mem8(mem, data_segment, offset);
                self.regs.set8(Reg8::AL, value);
            }
            0xA1 => {
                let offset = self.fetch_u16(mem);
                let value = self.read_mem16(mem, data_segment, offset);
                self.regs.set16(Reg16::AX, value);
            }

            // MOV [offset], AL and MOV [offset], AX.
            0xA2 => {
                let offset = self.fetch_u16(mem);
                let value = self.regs.get8(Reg8::AL);
                self.write_mem8(mem, data_segment, offset, value);
            }
            0xA3 => {
                let offset = self.fetch_u16(mem);
                let value = self.regs.get16(Reg16::AX);
                self.write_mem16(mem, data_segment, offset, value);
            }

            // The string instructions: MOVS, CMPS, STOS, LODS, and SCAS.
            0xA4..=0xA7 | 0xAA..=0xAF => {
                self.string_instruction(mem, io, opcode, data_segment, repeat, start_ip)?;
            }

            // TEST AL or AX against an immediate.
            0xA8 | 0xA9 => {
                let width = Width::from_opcode(opcode);
                let a = self.reg(width, Reg16::AX as u8);
                let b = self.fetch_immediate(mem, width);
                self.alu(AluOp::And, width, a, b);
            }

            // MOV register, immediate. The low three bits name the register.
            0xB0..=0xB7 => {
                let value = self.fetch_u8(mem);
                self.regs.set8(Reg8::from_encoding(opcode), value);
            }
            0xB8..=0xBF => {
                let value = self.fetch_u16(mem);
                self.regs.set16(Reg16::from_encoding(opcode), value);
            }

            // LES and LDS load a far pointer from memory: the offset into
            // a register and the segment into ES or DS. A register cannot
            // hold a far pointer.
            0xC4 | 0xC5 => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let Operand::Memory { segment, offset } = modrm.operand else {
                    return self.invalid_opcode(opcode);
                };
                let pointer_offset = self.read_mem16(mem, segment, offset);
                let pointer_segment = self.read_mem16(mem, segment, offset.wrapping_add(2));

                self.regs
                    .set16(Reg16::from_encoding(modrm.reg), pointer_offset);
                let target = if opcode == 0xC4 {
                    SegReg::ES
                } else {
                    SegReg::DS
                };
                self.regs.set_seg(target, pointer_segment);
            }

            // MOV register or memory, immediate. The immediate comes after
            // any displacement. The reg field is unused, and the 8088 does
            // not care what it holds.
            0xC6 => {
                let modrm = self.fetch_modrm(mem, segment_override);
                // The reg field means nothing here and the 8088
                // ignores it. The 80286 accepts only zero.
                if self.has_exceptions() && modrm.reg != 0 {
                    return self.invalid_opcode(opcode);
                }
                let value = self.fetch_u8(mem);
                self.write_operand8(mem, modrm.operand, value);
            }
            0xC7 => {
                let modrm = self.fetch_modrm(mem, segment_override);
                if self.has_exceptions() && modrm.reg != 0 {
                    return self.invalid_opcode(opcode);
                }
                let value = self.fetch_u16(mem);
                self.write_operand16(mem, modrm.operand, value);
            }

            // RET, optionally discarding some bytes of arguments afterward.
            // C2 and C3 return within the segment; CA and CB also pop CS.
            0xC2 | 0xC3 | 0xCA | 0xCB => self.ret(mem, opcode),
            // On the 8088, C0, C1, C8, and C9 are the same four returns
            // over again. Later processors put new instructions here.
            0xC0 | 0xC1 | 0xC8 | 0xC9 if self.model == CpuModel::Intel8088 => {
                self.ret(mem, opcode);
            }

            // On the 80186, C8 and C9 are ENTER and LEAVE, which set up
            // and take down a procedure's stack frame. ENTER is followed
            // by a word, the bytes of local variables to make room for,
            // and a byte, how deeply the procedure is nested.
            0xC8 => {
                let size = self.fetch_u16(mem);
                let level = self.fetch_u8(mem);
                self.enter(mem, size, level);
            }
            0xC9 => self.leave(mem),

            // INT 3, the breakpoint. It does what INT with a 3 after it
            // would, but fits in one byte, so a debugger can put it over
            // the start of any instruction.
            0xCC => self.interrupt(mem, interrupt::BREAKPOINT),
            // INT with the interrupt number in the next byte.
            0xCD => {
                let vector = self.fetch_u8(mem);
                self.interrupt(mem, vector);
            }
            // INTO raises the overflow interrupt, but only if the overflow
            // flag is set. Otherwise it does nothing.
            0xCE => {
                if self.flags.contains(Flags::OF) {
                    self.interrupt(mem, interrupt::OVERFLOW);
                }
            }
            // IRET returns from an interrupt routine.
            0xCF => self.interrupt_return(mem),

            // Shifts and rotates. The ModR/M reg field picks which one. Bit
            // 0 of the opcode chooses bytes or words. For D0 to D3, bit 1
            // chooses how far: clear means one position, set means the
            // count in CL. C0 and C1 are the 80186's addition, with the
            // count in a byte at the end of the instruction.
            0xC0 | 0xC1 | 0xD0..=0xD3 => {
                let width = Width::from_opcode(opcode);
                let modrm = self.fetch_modrm(mem, segment_override);
                // The group has seven documented members and an
                // eighth that is not. On the 8088 the eighth sets
                // every bit. On the 80286 it shifts left, as the
                // member before it but one does, which its recorded
                // tests show. For the 80186 I have nothing to go on.
                let op = match (ShiftOp::from_encoding(modrm.reg), self.model) {
                    (ShiftOp::Setmo, CpuModel::Intel80286) => ShiftOp::Shl,
                    (ShiftOp::Setmo, CpuModel::Intel80186) => {
                        return Err(StepError::UnimplementedOpcode(opcode));
                    }
                    (op, _) => op,
                };
                let count = match opcode {
                    0xC0 | 0xC1 => self.fetch_u8(mem),
                    0xD0 | 0xD1 => 1,
                    _ => self.regs.get8(Reg8::CL),
                };

                let value = self.read_operand(mem, width, modrm.operand);
                let result = self.shift(op, width, value, count);
                self.write_operand(mem, width, modrm.operand, result);
            }

            // AAM splits the binary number in AL into two decimal digits,
            // the tens in AH and the ones in AL. It is a division of AL by
            // the base in its second byte, and like any division it raises
            // the divide error when that is zero.
            0xD4 => {
                let base = self.fetch_u8(mem);
                let ax = self.regs.get16(Reg16::AX);
                // Borrow AX for the division, with AL alone as the
                // dividend, then put the answers where AAM wants them, the
                // other way around from DIV.
                self.regs.set16(Reg16::AX, ax & 0x00FF);
                if self
                    .divide(Width::Byte, u16::from(base), false, false)
                    .is_ok()
                {
                    let quotient = self.regs.get8(Reg8::AL);
                    let remainder = self.regs.get8(Reg8::AH);
                    self.regs.set8(Reg8::AH, quotient);
                    self.regs.set8(Reg8::AL, remainder);
                    self.alu(AluOp::Or, Width::Byte, u16::from(remainder), 0);
                } else {
                    self.regs.set16(Reg16::AX, ax);
                    self.divide_error(mem);
                }
            }
            // AAD is the reverse: two digits into one binary number.
            0xD5 => {
                let base = self.fetch_u8(mem);
                self.ascii_adjust_before_divide(base);
            }
            // D6 is not documented. On the 8088 it fills AL with the carry
            // flag: FF if it is set, 00 if not. It has picked up the name
            // SALC. The 80286 has it too, as its recorded tests show.
            0xD6 if self.model != CpuModel::Intel80186 => {
                let carry = self.flags.contains(Flags::CF);
                self.regs.set8(Reg8::AL, if carry { 0xFF } else { 0x00 });
            }
            // XLAT looks AL up in a 256-byte table at DS:BX and replaces
            // it with what it finds.
            0xD7 => {
                let index = u16::from(self.regs.get8(Reg8::AL));
                let offset = self.regs.get16(Reg16::BX).wrapping_add(index);
                let value = self.read_mem8(mem, data_segment, offset);
                self.regs.set8(Reg8::AL, value);
            }
            // ESC hands an instruction to a coprocessor. The processor's
            // only part is to work out the operand's address. With no
            // coprocessor fitted, nothing else happens.
            0xD8..=0xDF => {
                let modrm = self.fetch_modrm(mem, segment_override);
                // The 80286 can be told to raise an exception instead,
                // so that software can stand in for the coprocessor.
                if self.status_has(status::EMULATE) || self.status_has(status::TASK_SWITCHED) {
                    self.fault(interrupt::NO_COPROCESSOR);
                }
                // The 80286 checks the operand as a word even though
                // nothing reads it, its recorded tests show.
                if let Operand::Memory { offset, .. } = modrm.operand {
                    self.runs_off_segment(offset);
                }
            }

            // LOOPNE, LOOPE, and LOOP count CX down and jump while it is not
            // zero. The first two also require the zero flag to be clear or
            // set. Counting down does not affect the flags.
            0xE0..=0xE2 => {
                let count = self.regs.get16(Reg16::CX).wrapping_sub(1);
                self.regs.set16(Reg16::CX, count);
                let zero = self.flags.contains(Flags::ZF);
                let condition = match opcode {
                    0xE0 => !zero,
                    0xE1 => zero,
                    _ => true,
                };
                self.jump_short_if(mem, count != 0 && condition);
            }
            // JCXZ jumps if CX is zero, without changing it.
            0xE3 => self.jump_short_if(mem, self.regs.get16(Reg16::CX) == 0),

            // IN reads a port into AL or AX, and OUT writes AL or AX to a
            // port. Bit 0 of the opcode chooses bytes or words. E4 to E7
            // name the port in the next byte, which reaches only the first
            // 256. EC to EF take it from DX, which reaches them all.
            0xE4 | 0xE5 | 0xEC | 0xED => {
                let port = self.fetch_port(mem, opcode);
                match Width::from_opcode(opcode) {
                    Width::Byte => self.regs.set8(Reg8::AL, io.read_u8(port)),
                    Width::Word => self.regs.set16(Reg16::AX, io.read_u16(port)),
                }
            }
            0xE6 | 0xE7 | 0xEE | 0xEF => {
                let port = self.fetch_port(mem, opcode);
                match Width::from_opcode(opcode) {
                    Width::Byte => io.write_u8(port, self.regs.get8(Reg8::AL)),
                    Width::Word => io.write_u16(port, self.regs.get16(Reg16::AX)),
                }
            }

            0xE8 => {
                let displacement = self.fetch_u16(mem);
                self.push16(mem, self.ip);
                self.jump_relative(displacement);
            }

            // JMP to a 16-bit displacement.
            0xE9 => {
                let displacement = self.fetch_u16(mem);
                self.jump_relative(displacement);
            }
            // JMP to a far address: an offset, then a segment.
            0xEA => {
                let offset = self.fetch_u16(mem);
                let segment = self.fetch_u16(mem);
                self.regs.set_seg(SegReg::CS, segment);
                self.ip = offset;
            }
            // JMP to an 8-bit displacement.
            0xEB => self.jump_short_if(mem, true),

            // HLT stops the processor until an interrupt arrives. The
            // interrupt returns to the instruction after the HLT.
            0xF4 => self.halted = true,

            // F6 and F7 are a group of one-operand instructions on bytes
            // and words, chosen by the ModR/M reg field.
            0xF6 | 0xF7 => {
                let width = Width::from_opcode(opcode);
                let modrm = self.fetch_modrm(mem, segment_override);
                let value = self.read_operand(mem, width, modrm.operand);

                match modrm.reg {
                    // TEST against an immediate. Only 0 is documented; the
                    // 8088 treats 1 the same.
                    0 | 1 => {
                        let immediate = self.fetch_immediate(mem, width);
                        self.alu(AluOp::And, width, value, immediate);
                    }
                    // NOT flips every bit and leaves the flags alone.
                    2 => self.write_operand(mem, width, modrm.operand, !value),
                    // NEG subtracts the operand from zero, flags and all.
                    3 => {
                        let result = self.alu(AluOp::Sub, width, 0, value);
                        self.write_operand(mem, width, modrm.operand, result);
                    }
                    // MUL and IMUL multiply the accumulator by the operand.
                    // On the 8088, a repeat prefix in front of either one
                    // flips the sign of the product. Nobody designed that;
                    // it is how the chip happens to behave.
                    4 => self.multiply_unsigned(width, value, repeat.is_some()),
                    5 => self.multiply_signed(width, value, repeat.is_some()),
                    // DIV and IDIV divide the accumulator by the operand.
                    // A division that cannot be done raises an interrupt
                    // instead. On the 8088 the routine is handed the
                    // address of the instruction after the division.
                    _ => {
                        let signed = modrm.reg == 7;
                        // A repeat prefix turning the quotient's sign
                        // around is an accident of the 8088. Nothing
                        // I have says the 80286 does it, and its
                        // tests have no such case, so there it is
                        // taken not to.
                        let negate = repeat.is_some() && !self.has_exceptions();
                        let outcome = self.divide(width, value, signed, negate);
                        if outcome.is_err() {
                            self.divide_error(mem);
                        }
                    }
                }
            }

            // Instructions that change a single flag. CMC flips the carry
            // flag. The rest come in pairs that clear and then set the
            // carry, interrupt, and direction flags.
            0xF5 => self.flags.toggle(Flags::CF),
            0xF8 => self.flags.remove(Flags::CF),
            0xF9 => self.flags.insert(Flags::CF),
            0xFA => self.flags.remove(Flags::IF),
            // STI does not let an interrupt in until the instruction after
            // it has run. A routine can end with STI and then a return, and
            // the return gets to finish before the next interrupt begins.
            0xFB => {
                if !self.flags.contains(Flags::IF) {
                    self.hold_off_interrupts();
                }
                self.flags.insert(Flags::IF);
            }
            0xFC => self.flags.remove(Flags::DF),
            0xFD => self.flags.insert(Flags::DF),

            // INC and DEC on a byte register or memory operand. The other
            // values of the ModR/M reg field are undefined for bytes.
            0xFE => {
                let modrm = self.fetch_modrm(mem, segment_override);
                let value = self.read_operand(mem, Width::Byte, modrm.operand);
                let result = match modrm.reg {
                    0 => self.increment(Width::Byte, value),
                    1 => self.decrement(Width::Byte, value),
                    _ => return self.invalid_opcode(opcode),
                };
                self.write_operand(mem, Width::Byte, modrm.operand, result);
            }

            // FF is seven instructions on a word operand, chosen by the
            // ModR/M reg field.
            0xFF => {
                let modrm = self.fetch_modrm(mem, segment_override);
                match modrm.reg {
                    // INC and DEC.
                    0 | 1 => {
                        let value = self.read_operand16(mem, modrm.operand);
                        let result = if modrm.reg == 0 {
                            self.increment(Width::Word, value)
                        } else {
                            self.decrement(Width::Word, value)
                        };
                        self.write_operand16(mem, modrm.operand, result);
                    }
                    // CALL the offset held in the operand. The operand is
                    // read before the return address is pushed.
                    2 => {
                        let target = self.read_operand16(mem, modrm.operand);
                        self.push16(mem, self.ip);
                        self.ip = target;
                    }
                    // CALL the far address held in memory.
                    3 => {
                        let Operand::Memory { segment, offset } = modrm.operand else {
                            return self.invalid_opcode(opcode);
                        };
                        let target_ip = self.read_mem16(mem, segment, offset);
                        let target_cs = self.read_mem16(mem, segment, offset.wrapping_add(2));
                        self.call_far(mem, target_cs, target_ip);
                    }
                    // JMP to the offset held in the operand.
                    4 => self.ip = self.read_operand16(mem, modrm.operand),
                    // JMP to the far address held in memory: an offset,
                    // then a segment. A register cannot hold one.
                    5 => {
                        let Operand::Memory { segment, offset } = modrm.operand else {
                            return self.invalid_opcode(opcode);
                        };
                        let target_ip = self.read_mem16(mem, segment, offset);
                        let target_cs = self.read_mem16(mem, segment, offset.wrapping_add(2));
                        self.regs.set_seg(SegReg::CS, target_cs);
                        self.ip = target_ip;
                    }
                    // The 80286 has nothing in the last slot. Its recorded
                    // tests leave the slot out, and Intel's rule for what
                    // is not defined is the invalid opcode exception.
                    7 if self.has_exceptions() => return self.invalid_opcode(opcode),
                    // PUSH. Only 6 is documented; the 8088 treats 7 the same.
                    _ => {
                        let value = if modrm.operand == Operand::Register(Reg16::SP as u8)
                            && !self.has_exceptions()
                        {
                            // As with the one-byte PUSH SP, what gets stored
                            // is SP after the push has lowered it, until
                            // the 80286.
                            self.regs.get16(Reg16::SP).wrapping_sub(2)
                        } else {
                            self.read_operand16(mem, modrm.operand)
                        };
                        self.push16(mem, value);
                    }
                }
            }

            // 63 is ARPL, which works on selectors and is not to be
            // had in real mode. 64 to 67 mean nothing on the 80286.
            0x63..=0x67 if self.has_exceptions() => return self.invalid_opcode(opcode),

            _ => return Err(StepError::UnimplementedOpcode(opcode)),
        }

        Ok(())
    }

    /// Executes the string instruction `opcode` names.
    ///
    /// If an interrupt cuts a repeat short, `IP` is put back so that the
    /// instruction carries on when the interrupt routine returns.
    /// `start_ip` is where the instruction began, prefixes included.
    fn string_instruction(
        &mut self,
        mem: &mut Memory,
        io: &mut (impl IoBus + InterruptLine),
        opcode: u8,
        data_segment: SegReg,
        repeat: Option<Repeat>,
        start_ip: u16,
    ) -> Result<(), StepError> {
        let Some(op) = StringOp::from_opcode(opcode) else {
            return Err(StepError::UnimplementedOpcode(opcode));
        };
        let width = Width::from_opcode(opcode);

        let outcome = self.string(mem, io, op, width, data_segment, repeat);
        if outcome == StringOutcome::Interrupted {
            self.ip = match self.model {
                // The 8088 backs up over one prefix only. If there were
                // more, the earlier ones are forgotten, and the
                // instruction resumes without them.
                CpuModel::Intel8088 => self.ip.wrapping_sub(2),
                CpuModel::Intel80186 | CpuModel::Intel80286 => start_ip,
            };
        }
        Ok(())
    }

    /// The port an `IN` or `OUT` names. Bit 3 of the opcode set means the
    /// port is in DX. Clear means it is the next byte of the instruction.
    fn fetch_port(&mut self, mem: &Memory, opcode: u8) -> u16 {
        if opcode & 8 != 0 {
            self.regs.get16(Reg16::DX)
        } else {
            u16::from(self.fetch_u8(mem))
        }
    }

    /// Executes one instruction on a machine with nothing on its ports.
    #[cfg(test)]
    pub(super) fn step(&mut self, mem: &mut Memory) -> Result<(), StepError> {
        self.step_instruction(mem, &mut crate::io::Ports::new())
    }

    fn call_far(&mut self, mem: &mut Memory, segment: u16, offset: u16) {
        self.push16(mem, self.regs.seg(SegReg::CS));
        self.push16(mem, self.ip);
        self.regs.set_seg(SegReg::CS, segment);
        self.ip = offset;
    }

    /// Returns from a call.
    ///
    /// Two bits of the opcode shape the return. Bit 3 set makes it a far
    /// return, which pops CS after IP. Bit 0 clear means a word follows the
    /// opcode, and that many bytes are dropped from the stack afterward,
    /// which is how a routine discards the arguments it was called with.
    fn ret(&mut self, mem: &Memory, opcode: u8) {
        let discard = if opcode & 1 == 0 {
            self.fetch_u16(mem)
        } else {
            0
        };

        self.ip = self.pop16(mem);
        if opcode & 8 != 0 {
            let segment = self.pop16(mem);
            self.regs.set_seg(SegReg::CS, segment);
        }

        let sp = self.regs.get16(Reg16::SP).wrapping_add(discard);
        self.regs.set16(Reg16::SP, sp);
    }

    /// Reads a signed byte displacement and jumps by it if `taken`.
    ///
    /// The displacement is counted from the instruction that follows, so it
    /// is fetched whether or not the jump is taken.
    fn jump_short_if(&mut self, mem: &Memory, taken: bool) {
        let displacement = self.fetch_u8(mem) as i8 as u16;
        if taken {
            self.jump_relative(displacement);
        }
    }

    /// Reads the word at `CS:IP`, low byte first, and moves `IP` past it.
    pub(super) fn fetch_u16(&mut self, mem: &Memory) -> u16 {
        let low = self.fetch_u8(mem);
        let high = self.fetch_u8(mem);
        u16::from_le_bytes([low, high])
    }

    /// Reads an immediate of the given width from the instruction.
    fn fetch_immediate(&mut self, mem: &Memory, width: Width) -> u16 {
        match width {
            Width::Byte => u16::from(self.fetch_u8(mem)),
            Width::Word => self.fetch_u16(mem),
        }
    }

    /// Reads a byte from a segment.
    pub(super) fn read_mem8(&self, mem: &Memory, segment: SegReg, offset: u16) -> u8 {
        mem.read_u8(linear_address(self.regs.seg(segment), offset))
    }

    /// Raises the divide error. On the 8088 it is an interrupt like
    /// any other, and its routine is handed the address of the next
    /// instruction. From the 80286 on it is an exception.
    fn divide_error(&mut self, mem: &mut Memory) {
        if self.has_exceptions() {
            // The flags the division got as far as setting stay set,
            // and are what the exception pushes.
            if !self.faulted() {
                self.work.undo.1 = self.flags;
            }
            self.fault(interrupt::DIVIDE_ERROR);
        } else {
            self.interrupt(mem, interrupt::DIVIDE_ERROR);
        }
    }

    /// Whether a word at an offset would run off the end of its
    /// segment, on a processor that minds. If so, the exception is
    /// noted.
    ///
    /// The older processors wrap around to the start of the segment.
    /// The 80286 checks every access against the segment's limit,
    /// which in real mode is always `FFFF`, and a word at `FFFF` has
    /// its second byte past that.
    ///
    /// Intel's manual gives the stack segment an exception of its
    /// own, number 12. The tests recorded from a real 80286 show the
    /// general one, number 13, for every segment in real mode, the
    /// stack's included, so that is what this raises.
    pub(super) fn runs_off_segment(&self, offset: u16) -> bool {
        if !self.has_exceptions() || offset != 0xFFFF {
            return false;
        }
        self.fault(interrupt::GENERAL_PROTECTION);
        true
    }

    /// Reads a word from a segment.
    ///
    /// On the 8088 the offset of the second byte wraps within the
    /// segment, so a word at offset `FFFF` has its high byte at offset
    /// `0000` of the same segment. The 80286 raises an exception.
    pub(super) fn read_mem16(&self, mem: &Memory, segment: SegReg, offset: u16) -> u16 {
        if self.runs_off_segment(offset) {
            return 0;
        }
        let low = self.read_mem8(mem, segment, offset);
        let high = self.read_mem8(mem, segment, offset.wrapping_add(1));
        u16::from_le_bytes([low, high])
    }

    /// Writes a byte to a segment.
    ///
    /// Nothing is written once the instruction has run into an
    /// exception.
    pub(super) fn write_mem8(&self, mem: &mut Memory, segment: SegReg, offset: u16, value: u8) {
        if self.faulted() {
            return;
        }
        mem.write_u8(linear_address(self.regs.seg(segment), offset), value);
    }

    /// Writes a word to a segment, wrapping within it as a read does.
    pub(super) fn write_mem16(&self, mem: &mut Memory, segment: SegReg, offset: u16, value: u16) {
        if self.runs_off_segment(offset) {
            return;
        }
        let [low, high] = value.to_le_bytes();
        self.write_mem8(mem, segment, offset, low);
        self.write_mem8(mem, segment, offset.wrapping_add(1), high);
    }

    /// Reads the byte at `CS:IP` and moves `IP` past it.
    ///
    /// `IP` wraps within the code segment: after offset `FFFF` comes `0000`.
    pub(super) fn fetch_u8(&mut self, mem: &Memory) -> u8 {
        let address = linear_address(self.regs.seg(SegReg::CS), self.ip);
        self.ip = self.ip.wrapping_add(1);
        self.work.fetched = self.work.fetched.saturating_add(1);
        if self.work.fetched > LONGEST_INSTRUCTION && self.has_exceptions() {
            // Too long for an 80286. See `execute`. Noting it here
            // keeps the instruction from writing anything.
            self.fault(interrupt::GENERAL_PROTECTION);
        }
        mem.read_u8(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;
    use crate::io::RequestLine;

    /// A processor about to execute `code` at `1000:0100`.
    fn machine_with(code: &[u8]) -> (Cpu, Memory) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.ip = 0x0100;
        let mut mem = Memory::new();
        mem.load(0x10100, code);
        (cpu, mem)
    }

    /// An 80186 about to execute `code` at `1000:0100`.
    ///
    /// Tests of what happens to an instruction the interpreter does not
    /// handle use this, because the 8088 has almost none left. The 80186
    /// has opcodes that mean nothing, among them `0F`, which was `POP CS`
    /// on the 8088.
    fn unimplemented_machine_with(code: &[u8]) -> (Cpu, Memory) {
        let (mut cpu, mem) = machine_with(code);
        cpu.model = CpuModel::Intel80186;
        (cpu, mem)
    }

    /// Every flag set except the trap flag, which would turn a test of one
    /// instruction into a test of the single-step interrupt.
    fn every_flag_but_trap() -> Flags {
        Flags::all() - Flags::TF
    }

    #[test]
    fn nop_only_moves_the_instruction_pointer() {
        let (mut cpu, mut mem) = machine_with(&[0x90]);
        let mut expected = cpu.clone();
        expected.ip = 0x0101;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu, expected);
    }

    #[test]
    fn mov_loads_an_immediate_into_each_byte_register() {
        // MOV AL..BH, 0x11..0x88, in encoding order.
        let code: Vec<u8> = (0..8u8).flat_map(|n| [0xB0 + n, 0x11 * (n + 1)]).collect();
        let (mut cpu, mut mem) = machine_with(&code);

        for _ in 0..8 {
            assert_eq!(cpu.step(&mut mem), Ok(()));
        }

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x5511);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0x6622);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x7733);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x8844);
        assert_eq!(cpu.ip, 0x0110);
    }

    #[test]
    fn mov_loads_an_immediate_into_each_word_register() {
        // MOV AX..DI, 0x1100..0x1107, in encoding order.
        let code: Vec<u8> = (0..8u8).flat_map(|n| [0xB8 + n, n, 0x11]).collect();
        let (mut cpu, mut mem) = machine_with(&code);

        for _ in 0..8 {
            assert_eq!(cpu.step(&mut mem), Ok(()));
        }

        for n in 0..8u8 {
            assert_eq!(
                cpu.regs.get16(Reg16::from_encoding(n)),
                0x1100 + u16::from(n)
            );
        }
        assert_eq!(cpu.ip, 0x0118);
    }

    #[test]
    fn mov_does_not_change_the_flags() {
        let (mut cpu, mut mem) = machine_with(&[0xB8, 0x00, 0x00]);
        cpu.flags = every_flag_but_trap();

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, every_flag_but_trap());
    }

    #[test]
    fn add_stores_into_a_memory_operand() {
        // ADD [BX], CL (00 0F) with a carry out of the byte.
        let (mut cpu, mut mem) = machine_with(&[0x00, 0x0F]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        cpu.regs.set16(Reg16::CX, 0x0002);
        mem.write_u8(0x20010, 0xFF);
        mem.write_u8(0x20011, 0x55);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20010), 0x01);
        // A byte operation leaves the neighboring byte alone.
        assert_eq!(mem.read_u8(0x20011), 0x55);
        assert!(cpu.flags.contains(Flags::CF));
    }

    #[test]
    fn sub_stores_into_a_register() {
        // SUB DX, [SI] (2B 14).
        let (mut cpu, mut mem) = machine_with(&[0x2B, 0x14]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::SI, 0x0010);
        cpu.regs.set16(Reg16::DX, 0x1000);
        mem.write_u16(0x20010, 0x0001);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0FFF);
        assert_eq!(mem.read_u16(0x20010), 0x0001);
    }

    #[test]
    fn the_operand_order_decides_what_is_subtracted_from_what() {
        // SUB AX, BX encoded both ways: 29 D8 and 2B C3.
        for code in [[0x29, 0xD8], [0x2B, 0xC3]] {
            let (mut cpu, mut mem) = machine_with(&code);
            cpu.regs.set16(Reg16::AX, 10);
            cpu.regs.set16(Reg16::BX, 3);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.get16(Reg16::AX), 7, "{code:02X?}");
            assert_eq!(cpu.regs.get16(Reg16::BX), 3, "{code:02X?}");
        }
    }

    #[test]
    fn arithmetic_on_the_accumulator_takes_an_immediate() {
        // XOR AL, 0xFF (34 FF) then ADD AX, 0x1000 (05 00 10).
        let (mut cpu, mut mem) = machine_with(&[0x34, 0xFF, 0x05, 0x00, 0x10]);
        cpu.regs.set16(Reg16::AX, 0x120F);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // Only AL changes.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x12F0);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x22F0);
        assert_eq!(cpu.ip, 0x0105);
    }

    #[test]
    fn adc_and_sbb_chain_through_the_carry_flag() {
        // ADD AX, BX (01 D8) then ADC DX, CX (11 CA): a 32-bit addition of
        // 0001:FFFF and 0000:0001.
        let (mut cpu, mut mem) = machine_with(&[0x01, 0xD8, 0x11, 0xCA]);
        cpu.regs.set16(Reg16::AX, 0xFFFF);
        cpu.regs.set16(Reg16::DX, 0x0001);
        cpu.regs.set16(Reg16::BX, 0x0001);
        cpu.regs.set16(Reg16::CX, 0x0000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0000);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0002);
    }

    #[test]
    fn cmp_changes_flags_but_not_its_operands() {
        // CMP [BX], AL (38 07), CMP AL, [BX] (3A 07), CMP AL, 5 (3C 05).
        let (mut cpu, mut mem) = machine_with(&[0x38, 0x07, 0x3A, 0x07, 0x3C, 0x05]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        cpu.regs.set16(Reg16::AX, 0x0005);
        mem.write_u8(0x20010, 0x05);

        for _ in 0..3 {
            cpu.flags = Flags::empty();
            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert!(cpu.flags.contains(Flags::ZF));
            assert_eq!(cpu.regs.get16(Reg16::AX), 0x0005);
            assert_eq!(mem.read_u8(0x20010), 0x05);
        }
    }

    #[test]
    fn arithmetic_takes_an_immediate_through_modrm() {
        // ADD BYTE [BX], 0x10 (80 07 10) then SUB CX, 0x1234 (81 E9 34 12).
        let (mut cpu, mut mem) = machine_with(&[0x80, 0x07, 0x10, 0x81, 0xE9, 0x34, 0x12]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        cpu.regs.set16(Reg16::CX, 0x1235);
        mem.write_u8(0x20010, 0x05);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20010), 0x15);
        assert_eq!(cpu.ip, 0x0103);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::CX), 0x0001);
        assert_eq!(cpu.ip, 0x0107);
    }

    #[test]
    fn the_immediate_follows_the_displacement() {
        // OR WORD [BX+0x0200], 0x00F0 (81 8F 00 02 F0 00).
        let (mut cpu, mut mem) = machine_with(&[0x81, 0x8F, 0x00, 0x02, 0xF0, 0x00]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u16(0x20210, 0x0F00);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20210), 0x0FF0);
        assert_eq!(cpu.ip, 0x0106);
    }

    #[test]
    fn opcode_83_sign_extends_its_byte_immediate() {
        // ADD BX, -1 (83 C3 FF) then AND DX, 0xFFF0 (83 E2 F0).
        let (mut cpu, mut mem) = machine_with(&[0x83, 0xC3, 0xFF, 0x83, 0xE2, 0xF0]);
        cpu.regs.set16(Reg16::BX, 0x0100);
        cpu.regs.set16(Reg16::DX, 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x00FF);
        assert_eq!(cpu.ip, 0x0103);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x1230);
    }

    #[test]
    fn opcode_82_is_a_duplicate_of_80() {
        // XOR DL, 0x0F as 80 F2 0F and as 82 F2 0F.
        for opcode in [0x80, 0x82] {
            let (mut cpu, mut mem) = machine_with(&[opcode, 0xF2, 0x0F]);
            cpu.regs.set16(Reg16::DX, 0x12FF);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.get16(Reg16::DX), 0x12F0, "{opcode:02X}");
            assert_eq!(cpu.ip, 0x0103, "{opcode:02X}");
        }
    }

    #[test]
    fn cmp_with_an_immediate_leaves_memory_alone() {
        // CMP WORD [BX], 0x0005 (83 3F 05).
        let (mut cpu, mut mem) = machine_with(&[0x83, 0x3F, 0x05]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u16(0x20010, 0x0004);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20010), 0x0004);
        // 4 - 5 borrows.
        assert!(cpu.flags.contains(Flags::CF | Flags::SF));
    }

    #[test]
    fn inc_and_dec_work_on_each_word_register() {
        // INC AX..DI (40-47) then DEC AX..DI (48-4F).
        let code: Vec<u8> = (0x40..=0x4F).collect();
        let (mut cpu, mut mem) = machine_with(&code);
        for n in 0..8u8 {
            cpu.regs
                .set16(Reg16::from_encoding(n), 0x1000 + u16::from(n));
        }

        for _ in 0..8 {
            assert_eq!(cpu.step(&mut mem), Ok(()));
        }
        for n in 0..8u8 {
            assert_eq!(
                cpu.regs.get16(Reg16::from_encoding(n)),
                0x1001 + u16::from(n)
            );
        }

        for _ in 0..8 {
            assert_eq!(cpu.step(&mut mem), Ok(()));
        }
        for n in 0..8u8 {
            assert_eq!(
                cpu.regs.get16(Reg16::from_encoding(n)),
                0x1000 + u16::from(n)
            );
        }
    }

    #[test]
    fn inc_and_dec_work_on_a_memory_operand() {
        // INC BYTE [BX] (FE 07) then DEC WORD [BX+2] (FF 4F 02).
        let (mut cpu, mut mem) = machine_with(&[0xFE, 0x07, 0xFF, 0x4F, 0x02]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u8(0x20010, 0xFF);
        mem.write_u8(0x20011, 0x55);
        mem.write_u16(0x20012, 0x0100);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20010), 0x00);
        // The byte form does not carry into the next byte.
        assert_eq!(mem.read_u8(0x20011), 0x55);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20012), 0x00FF);
    }

    #[test]
    fn inc_and_dec_work_on_a_byte_register() {
        // INC CH (FE C5) then DEC AL (FE C8).
        let (mut cpu, mut mem) = machine_with(&[0xFE, 0xC5, 0xFE, 0xC8]);
        cpu.regs.set16(Reg16::CX, 0x12FF);
        cpu.regs.set16(Reg16::AX, 0x3400);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::CX), 0x13FF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x34FF);
    }

    #[test]
    fn inc_through_the_interpreter_keeps_the_carry_flag() {
        // INC AX (40) wrapping to zero with carry clear, then with it set.
        for carry in [false, true] {
            let (mut cpu, mut mem) = machine_with(&[0x40]);
            cpu.regs.set16(Reg16::AX, 0xFFFF);
            cpu.flags.set(Flags::CF, carry);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.get16(Reg16::AX), 0);
            assert_eq!(cpu.flags.contains(Flags::CF), carry);
            assert!(cpu.flags.contains(Flags::ZF));
        }
    }

    #[test]
    fn the_undefined_byte_forms_of_fe_are_refused_cleanly() {
        // Only FE /0 and /1 are defined. With a memory operand and a
        // displacement, IP has moved three bytes by the time the reg field
        // is examined.
        for reg in 2..8u8 {
            let (mut cpu, mut mem) = machine_with(&[0xFE, 0x80 | (reg << 3) | 7, 0x00, 0x02]);
            let before = cpu.clone();
            let memory_before = mem.clone();

            assert_eq!(
                cpu.step(&mut mem),
                Err(StepError::UnimplementedOpcode(0xFE))
            );
            assert_eq!(cpu, before, "reg {reg}");
            assert!(mem == memory_before, "reg {reg}");
        }
    }

    /// A processor about to execute `code`, with a stack at `4000:0100`.
    fn machine_with_stack(code: &[u8]) -> (Cpu, Memory) {
        let (mut cpu, mem) = machine_with(code);
        cpu.regs.set_seg(SegReg::SS, 0x4000);
        cpu.regs.set16(Reg16::SP, 0x0100);
        (cpu, mem)
    }

    #[test]
    fn push_and_pop_move_a_register_through_the_stack() {
        // PUSH BX (53) then POP DX (5A).
        let (mut cpu, mut mem) = machine_with_stack(&[0x53, 0x5A]);
        cpu.regs.set16(Reg16::BX, 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
        assert_eq!(mem.read_u16(0x400FE), 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x1234);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn push_sp_stores_the_already_lowered_value() {
        // PUSH SP (54).
        let (mut cpu, mut mem) = machine_with_stack(&[0x54]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
        assert_eq!(mem.read_u16(0x400FE), 0x00FE);
    }

    #[test]
    fn push_sp_through_modrm_also_stores_the_lowered_value() {
        // PUSH SP as FF F4.
        let (mut cpu, mut mem) = machine_with_stack(&[0xFF, 0xF4]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
        assert_eq!(mem.read_u16(0x400FE), 0x00FE);
    }

    #[test]
    fn pop_sp_takes_its_value_from_the_stack() {
        // POP SP (5C).
        let (mut cpu, mut mem) = machine_with_stack(&[0x5C]);
        mem.write_u16(0x40100, 0x0800);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0800);
    }

    #[test]
    fn push_and_pop_work_on_segment_registers() {
        // PUSH ES, CS, SS, DS (06 0E 16 1E) then POP DS, ES (1F 07).
        let (mut cpu, mut mem) = machine_with_stack(&[0x06, 0x0E, 0x16, 0x1E, 0x1F, 0x07]);
        cpu.regs.set_seg(SegReg::ES, 0x3000);
        cpu.regs.set_seg(SegReg::DS, 0x2000);

        for _ in 0..4 {
            assert_eq!(cpu.step(&mut mem), Ok(()));
        }
        assert_eq!(mem.read_u16(0x400FE), 0x3000);
        assert_eq!(mem.read_u16(0x400FC), 0x1000);
        assert_eq!(mem.read_u16(0x400FA), 0x4000);
        assert_eq!(mem.read_u16(0x400F8), 0x2000);

        // DS gets back the DS pushed last. ES gets the SS pushed before it.
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::DS), 0x2000);
        assert_eq!(cpu.regs.seg(SegReg::ES), 0x4000);
    }

    #[test]
    fn pop_ss_moves_the_stack_itself() {
        // POP SS (17).
        let (mut cpu, mut mem) = machine_with_stack(&[0x17]);
        mem.write_u16(0x40100, 0x5000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::SS), 0x5000);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0102);
    }

    #[test]
    fn pop_cs_works_on_the_8088_only() {
        // POP CS (0F).
        let (mut cpu, mut mem) = machine_with_stack(&[0x0F]);
        mem.write_u16(0x40100, 0x3000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0101);

        let mut cpu = Cpu::new(CpuModel::Intel80186);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.ip = 0x0100;
        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0x0F))
        );
    }

    #[test]
    fn push_and_pop_work_on_a_memory_operand() {
        // PUSH WORD [BX] (FF 37) then POP WORD [BX+2] (8F 47 02).
        let (mut cpu, mut mem) = machine_with_stack(&[0xFF, 0x37, 0x8F, 0x47, 0x02]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u16(0x20010, 0xBEEF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x400FE), 0xBEEF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20012), 0xBEEF);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn ff_7_pushes_just_as_ff_6_does() {
        // FF F1 and FF F9 are both PUSH CX.
        for modrm in [0xF1, 0xF9] {
            let (mut cpu, mut mem) = machine_with_stack(&[0xFF, modrm]);
            cpu.regs.set16(Reg16::CX, 0x4321);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(mem.read_u16(0x400FE), 0x4321, "{modrm:02X}");
        }
    }

    #[test]
    fn pop_with_an_undefined_reg_field_is_refused_cleanly() {
        for reg in 1..8u8 {
            let (mut cpu, mut mem) = machine_with_stack(&[0x8F, 0xC0 | (reg << 3)]);
            let before = cpu.clone();

            assert_eq!(
                cpu.step(&mut mem),
                Err(StepError::UnimplementedOpcode(0x8F))
            );
            assert_eq!(cpu, before, "reg {reg}");
        }
    }

    #[test]
    fn pushf_and_popf_move_the_flags_through_the_stack() {
        // PUSHF (9C) then POPF (9D).
        let (mut cpu, mut mem) = machine_with_stack(&[0x9C, 0x9D]);
        cpu.flags = Flags::CF | Flags::ZF | Flags::DF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // The stored word includes the bits that always read as 1.
        assert_eq!(mem.read_u16(0x400FE), 0xF443);

        cpu.flags = Flags::empty();
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::CF | Flags::ZF | Flags::DF);
    }

    #[test]
    fn popf_ignores_bits_that_are_not_flags() {
        let (mut cpu, mut mem) = machine_with_stack(&[0x9D]);
        mem.write_u16(0x40100, 0xFFFF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::all());
        assert_eq!(cpu.flags.image(), 0xFFD7);
    }

    #[test]
    fn test_sets_flags_from_an_and_without_storing_it() {
        // TEST [BX], CL (84 0F).
        let (mut cpu, mut mem) = machine_with(&[0x84, 0x0F]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        cpu.regs.set16(Reg16::CX, 0x000F);
        mem.write_u8(0x20010, 0xF0);
        cpu.flags = Flags::CF | Flags::OF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20010), 0xF0);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0x000F);
        // Nothing in common, so the result is zero. Carry and overflow are
        // cleared, as they are by AND.
        assert_eq!(cpu.flags, Flags::ZF | Flags::PF);
    }

    #[test]
    fn test_works_on_words() {
        // TEST DX, AX (85 C2).
        let (mut cpu, mut mem) = machine_with(&[0x85, 0xC2]);
        cpu.regs.set16(Reg16::AX, 0x8000);
        cpu.regs.set16(Reg16::DX, 0xFF00);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x8000);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFF00);
        assert_eq!(cpu.flags, Flags::SF | Flags::PF);
    }

    #[test]
    fn test_takes_an_immediate_against_the_accumulator() {
        // TEST AL, 01h and TEST AX, 8000h.
        let (mut cpu, mut mem) = machine_with(&[0xA8, 0x01, 0xA9, 0x00, 0x80]);
        cpu.regs.set16(Reg16::AX, 0x8001);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::empty());
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::SF | Flags::PF);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x8001);
        assert_eq!(cpu.ip, 0x0105);
    }

    #[test]
    fn test_takes_an_immediate_through_modrm() {
        // TEST BL, 80h (F6 C3 80) and TEST BX, 0100h (F7 C3 00 01).
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xC3, 0x80, 0xF7, 0xC3, 0x00, 0x01]);
        cpu.regs.set16(Reg16::BX, 0x0180);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::SF);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::PF);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0180);
        assert_eq!(cpu.ip, 0x0107);
    }

    #[test]
    fn reg_field_1_of_f6_is_test_again() {
        // F6 CB 80, which has reg 1 where TEST has reg 0.
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xCB, 0x80]);
        cpu.regs.set16(Reg16::BX, 0x0080);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::SF);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0080);
        assert_eq!(cpu.ip, 0x0103);
    }

    #[test]
    fn not_flips_every_bit_and_leaves_the_flags_alone() {
        // NOT BL (F6 D3) and NOT word [0010h] (F7 16 10 00).
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xD3, 0xF7, 0x16, 0x10, 0x00]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x12F0);
        mem.write_u16(0x20010, 0x00FF);
        cpu.flags = Flags::CF | Flags::ZF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x120F);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20010), 0xFF00);
        assert_eq!(cpu.flags, Flags::CF | Flags::ZF);
    }

    #[test]
    fn neg_subtracts_from_zero() {
        // NEG BL (F6 DB).
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xDB]);
        cpu.regs.set16(Reg16::BX, 0x0001);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x00FF);
        // Anything but zero borrows.
        assert_eq!(cpu.flags, Flags::CF | Flags::AF | Flags::SF | Flags::PF);
    }

    #[test]
    fn neg_of_zero_is_zero_with_no_carry() {
        // NEG BX (F7 DB).
        let (mut cpu, mut mem) = machine_with(&[0xF7, 0xDB]);
        cpu.flags = Flags::CF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0);
        assert_eq!(cpu.flags, Flags::ZF | Flags::PF);
    }

    #[test]
    fn neg_of_the_most_negative_number_overflows() {
        // NEG BX (F7 DB). There is no +32768 in sixteen bits.
        let (mut cpu, mut mem) = machine_with(&[0xF7, 0xDB]);
        cpu.regs.set16(Reg16::BX, 0x8000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x8000);
        assert_eq!(cpu.flags, Flags::CF | Flags::OF | Flags::SF | Flags::PF);
    }

    #[test]
    fn mul_multiplies_the_accumulator_by_a_register_or_memory_operand() {
        // MUL BL (F6 E3), then MUL word [0010h] (F7 26 10 00).
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xE3, 0xF7, 0x26, 0x10, 0x00]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::AX, 0x0007);
        cpu.regs.set16(Reg16::BX, 0x0006);
        mem.write_u16(0x20010, 0x1000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 42);
        assert!(!cpu.flags.contains(Flags::CF));

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // 42 * 1000h = 2A000h.
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0002);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xA000);
        assert!(cpu.flags.contains(Flags::CF | Flags::OF));
        // The operands are left alone.
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0006);
        assert_eq!(mem.read_u16(0x20010), 0x1000);
    }

    #[test]
    fn imul_reads_the_same_bits_as_signed_numbers() {
        // MUL BL (F6 E3) and IMUL BL (F6 EB) on the same operands.
        for (code, product) in [([0xF6, 0xE3], 0x01FE), ([0xF6, 0xEB], 0xFFFE)] {
            let (mut cpu, mut mem) = machine_with(&code);
            cpu.regs.set16(Reg16::AX, 0x00FF);
            cpu.regs.set16(Reg16::BX, 0x0002);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            // 255 * 2 = 510 unsigned, but -1 * 2 = -2 signed.
            assert_eq!(cpu.regs.get16(Reg16::AX), product, "{code:02X?}");
        }
    }

    #[test]
    fn a_repeat_prefix_flips_the_sign_of_a_product_on_the_8088() {
        // IMUL BL (F6 EB) and MUL BL (F6 E3), each behind F2 and F3.
        for prefix in [0xF2, 0xF3] {
            for opcode in [0xEB, 0xE3] {
                let (mut cpu, mut mem) = machine_with(&[prefix, 0xF6, opcode]);
                cpu.regs.set16(Reg16::AX, 0x0002);
                cpu.regs.set16(Reg16::BX, 0x0003);

                assert_eq!(cpu.step(&mut mem), Ok(()));
                assert_eq!(
                    cpu.regs.get16(Reg16::AX),
                    0xFFFA,
                    "{prefix:02X} {opcode:02X}"
                );
                assert_eq!(cpu.ip, 0x0103);
            }
        }
    }

    #[test]
    fn a_repeat_prefix_on_an_ordinary_instruction_does_nothing() {
        // REP MOV AX, 1234h.
        let (mut cpu, mut mem) = machine_with(&[0xF3, 0xB8, 0x34, 0x12]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
        assert_eq!(cpu.ip, 0x0104);
    }

    #[test]
    fn div_divides_the_accumulator_by_a_register_or_memory_operand() {
        // DIV BL (F6 F3), then DIV word [0010h] (F7 36 10 00).
        let (mut cpu, mut mem) = machine_with(&[0xF6, 0xF3, 0xF7, 0x36, 0x10, 0x00]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::AX, 100);
        cpu.regs.set16(Reg16::BX, 7);
        mem.write_u16(0x20010, 0x0010);

        // 100 / 7 = 14, remainder 2.
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x020E);

        // 0000020Eh / 10h = 20h, remainder Eh.
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0020);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x000E);
        assert_eq!(cpu.ip, 0x0106);
    }

    #[test]
    fn idiv_reads_the_same_bits_as_signed_numbers() {
        // IDIV BL (F6 FB). FFFDh is -3, and -3 / 3 = -1 with no remainder.
        let (mut cpu, mut mem) = machine_with_stack(&[0xF6, 0xFB]);
        cpu.regs.set16(Reg16::AX, 0xFFFD);
        cpu.regs.set16(Reg16::BX, 0x0003);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x00FF);

        // DIV BL (F6 F3). To DIV the same bits are 65533, and a third of
        // that is far too big for a byte.
        let (mut cpu, mut mem) = machine_with_stack(&[0xF6, 0xF3]);
        set_vector(&mut mem, 0, 0xF000, 0x0D00);
        cpu.regs.set16(Reg16::AX, 0xFFFD);
        cpu.regs.set16(Reg16::BX, 0x0003);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFFD);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
    }

    #[test]
    fn a_division_that_cannot_be_done_raises_interrupt_0() {
        // DIV BL with BL zero, then IDIV BL with a quotient too big.
        for (code, ax, bx) in [([0xF6, 0xF3], 0x1234, 0), ([0xF6, 0xFB], 0x4000, 1)] {
            let (mut cpu, mut mem) = machine_with_stack(&code);
            set_vector(&mut mem, 0, 0xF000, 0x0D00);
            cpu.regs.set16(Reg16::AX, ax);
            cpu.regs.set16(Reg16::BX, bx);
            cpu.flags = Flags::IF;

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
            assert_eq!(cpu.ip, 0x0D00);
            assert!(!cpu.flags.contains(Flags::IF));
            // Nothing was divided.
            assert_eq!(cpu.regs.get16(Reg16::AX), ax);

            // On the 8088 the return address is the instruction after the
            // division, not the division itself.
            let sp = cpu.regs.get16(Reg16::SP);
            assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp), 0x0102);
            assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp.wrapping_add(2)), 0x1000);
        }
    }

    #[test]
    fn a_repeat_prefix_flips_the_sign_of_a_signed_quotient_on_the_8088() {
        // REP IDIV BL (F3 F6 FB) and REP DIV BL (F3 F6 F3).
        for (opcode, result) in [(0xFB, 0x01FD), (0xF3, 0x0103)] {
            let (mut cpu, mut mem) = machine_with(&[0xF3, 0xF6, opcode]);
            cpu.regs.set16(Reg16::AX, 0x0007);
            cpu.regs.set16(Reg16::BX, 0x0002);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            // 7 / 2 = 3 remainder 1. Only IDIV comes out as -3.
            assert_eq!(cpu.regs.get16(Reg16::AX), result, "{opcode:02X}");
        }
    }

    #[test]
    fn a_shift_by_one_works_on_a_register_or_memory_operand() {
        // SHL BL, 1 (D0 E3), then SHR word [0010h], 1 (D1 2E 10 00).
        let (mut cpu, mut mem) = machine_with(&[0xD0, 0xE3, 0xD1, 0x2E, 0x10, 0x00]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x1281);
        mem.write_u16(0x20010, 0x8001);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // Only BL moved. BH is not part of a byte shift.
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x1202);
        assert!(cpu.flags.contains(Flags::CF));

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20010), 0x4000);
        assert!(cpu.flags.contains(Flags::CF));
        assert_eq!(cpu.ip, 0x0106);
    }

    #[test]
    fn a_shift_by_cl_takes_its_count_from_cl() {
        // SHL BX, CL (D3 E3), then ROR BL, CL (D2 CB).
        let (mut cpu, mut mem) = machine_with(&[0xD3, 0xE3, 0xD2, 0xCB]);
        cpu.regs.set16(Reg16::BX, 0x0012);
        cpu.regs.set16(Reg16::CX, 0xFF04);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0120);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0102);
        // CL is not used up.
        assert_eq!(cpu.regs.get16(Reg16::CX), 0xFF04);
    }

    #[test]
    fn a_shift_by_a_cl_of_zero_changes_nothing() {
        // SAR BX, CL (D3 FB).
        let (mut cpu, mut mem) = machine_with(&[0xD3, 0xFB]);
        cpu.regs.set16(Reg16::BX, 0x8001);
        cpu.flags = Flags::CF | Flags::OF | Flags::ZF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x8001);
        assert_eq!(cpu.flags, Flags::CF | Flags::OF | Flags::ZF);
    }

    #[test]
    fn the_empty_slot_in_the_shift_group_sets_every_bit_on_the_8088() {
        // D0 F3 and D3 F3: reg field 6 on BL by one, then on BX by CL.
        let (mut cpu, mut mem) = machine_with(&[0xD0, 0xF3, 0xD3, 0xF3]);
        cpu.regs.set16(Reg16::BX, 0x1200);
        cpu.regs.set16(Reg16::CX, 0x0003);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x12FF);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0xFFFF);
    }

    #[test]
    fn the_empty_slot_in_the_shift_group_is_refused_on_the_80186() {
        let (mut cpu, mut mem) = machine_with(&[0xD0, 0xF3]);
        cpu.model = CpuModel::Intel80186;
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0xD0))
        );
        assert_eq!(cpu, before);
    }

    /// A processor about to execute `code`, with a stack, DS at `2000`,
    /// and ES at `3000`.
    fn machine_with_strings(code: &[u8]) -> (Cpu, Memory) {
        let (mut cpu, mem) = machine_with_stack(code);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set_seg(SegReg::ES, 0x3000);
        (cpu, mem)
    }

    #[test]
    fn movs_copies_from_ds_si_to_es_di() {
        // MOVSB (A4), then MOVSW (A5).
        let (mut cpu, mut mem) = machine_with_strings(&[0xA4, 0xA5]);
        cpu.regs.set16(Reg16::SI, 0x0010);
        cpu.regs.set16(Reg16::DI, 0x0020);
        mem.load(0x20010, &[0x11, 0x22, 0x33]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));

        assert_eq!(mem.read_u8(0x30020), 0x11);
        assert_eq!(mem.read_u16(0x30021), 0x3322);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0013);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0023);
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn a_repeated_string_instruction_is_one_step() {
        // REP MOVSW (F3 A5).
        let (mut cpu, mut mem) = machine_with_strings(&[0xF3, 0xA5]);
        cpu.regs.set16(Reg16::SI, 0x0010);
        cpu.regs.set16(Reg16::DI, 0x0020);
        cpu.regs.set16(Reg16::CX, 2);
        mem.load(0x20010, &[0x11, 0x22, 0x33, 0x44]);

        assert_eq!(cpu.step(&mut mem), Ok(()));

        assert_eq!(mem.read_u16(0x30020), 0x2211);
        assert_eq!(mem.read_u16(0x30022), 0x4433);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn a_segment_override_moves_the_source_of_a_string_instruction() {
        // CS: LODSB (2E AC).
        let (mut cpu, mut mem) = machine_with_strings(&[0x2E, 0xAC]);
        cpu.regs.set16(Reg16::SI, 0x0200);
        mem.write_u8(0x10200, 0x5A);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x5A);
    }

    #[test]
    fn repne_scasb_searches_for_a_byte() {
        // REPNE SCASB (F2 AE).
        let (mut cpu, mut mem) = machine_with_strings(&[0xF2, 0xAE]);
        cpu.regs.set16(Reg16::DI, 0x0020);
        cpu.regs.set16(Reg16::CX, 0x0100);
        cpu.regs.set8(Reg8::AL, b'$');
        mem.load(0x30020, b"Hello$");

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert!(cpu.flags.contains(Flags::ZF));
        // DI is one past the dollar sign.
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0026);
    }

    /// Runs `STI` and then a repeated `MOVSB` behind the given prefixes,
    /// with an interrupt already waiting, and returns the address the
    /// interrupt routine was told to come back to.
    ///
    /// The `STI` is there to hold the interrupt off for one instruction,
    /// so that it is waiting when the repeat starts.
    fn resume_address_after_interrupting(prefixes: &[u8], model: CpuModel) -> (Cpu, u16) {
        let mut code = vec![0xFB];
        code.extend(prefixes);
        code.push(0xA4);
        let (mut cpu, mut mem) = machine_with_strings(&code);
        let mut line = RequestLine::default();
        cpu.model = model;
        set_vector(&mut mem, 0x08, 0xF000, 0x0800);
        cpu.regs.set16(Reg16::CX, 3);
        line.request = Some(0x08);

        // STI, then one element of the repeat, then the interrupt.
        for _ in 0..3 {
            assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        }
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.regs.get16(Reg16::CX), 2);

        let sp = cpu.regs.get16(Reg16::SP);
        let resume = cpu.read_mem16(&mem, SegReg::SS, sp);
        (cpu, resume)
    }

    #[test]
    fn an_interrupted_repeat_resumes_at_its_prefix() {
        // REP MOVSB (F3 A4) at 0101, after the STI at 0100.
        for model in [CpuModel::Intel8088, CpuModel::Intel80186] {
            let (_, resume) = resume_address_after_interrupting(&[0xF3], model);
            assert_eq!(resume, 0x0101, "{model:?}");
        }
    }

    #[test]
    fn the_8088_resumes_an_interrupted_repeat_with_only_its_last_prefix() {
        // CS: REP MOVSB (2E F3 A4). The 8088 comes back to the REP at
        // 0102 and has forgotten the segment override at 0101.
        let (_, resume) = resume_address_after_interrupting(&[0x2E, 0xF3], CpuModel::Intel8088);
        assert_eq!(resume, 0x0102);

        // The other way around, it is the REP that gets forgotten.
        let (_, resume) = resume_address_after_interrupting(&[0xF3, 0x2E], CpuModel::Intel8088);
        assert_eq!(resume, 0x0102);

        // The 80186 goes back to the first prefix.
        let (_, resume) = resume_address_after_interrupting(&[0x2E, 0xF3], CpuModel::Intel80186);
        assert_eq!(resume, 0x0101);
    }

    /// A bus whose ports all read as a fixed value, and which keeps a
    /// record of everything asked of it.
    struct RecordingBus {
        value: u8,
        reads: Vec<u16>,
        writes: Vec<(u16, u8)>,
    }

    impl RecordingBus {
        fn reading(value: u8) -> Self {
            Self {
                value,
                reads: Vec::new(),
                writes: Vec::new(),
            }
        }
    }

    impl IoBus for RecordingBus {
        fn read_u8(&mut self, port: u16) -> u8 {
            self.reads.push(port);
            self.value
        }

        fn write_u8(&mut self, port: u16, value: u8) {
            self.writes.push((port, value));
        }
    }

    /// It never asks for an interrupt.
    impl InterruptLine for RecordingBus {
        fn interrupt_pending(&self) -> bool {
            false
        }

        fn acknowledge(&mut self) -> u8 {
            0xFF
        }
    }

    #[test]
    fn in_reads_a_byte_from_the_port_in_the_instruction() {
        // IN AL, 60h (E4 60).
        let (mut cpu, mut mem) = machine_with(&[0xE4, 0x60]);
        let mut bus = RecordingBus::reading(0x1C);
        cpu.regs.set16(Reg16::AX, 0x1200);
        cpu.flags = Flags::CF | Flags::ZF;

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        // AH and the flags are not part of it.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x121C);
        assert_eq!(cpu.flags, Flags::CF | Flags::ZF);
        assert_eq!(cpu.ip, 0x0102);
        assert_eq!(bus.reads, [0x0060]);
        assert!(bus.writes.is_empty());
    }

    #[test]
    fn in_reads_a_word_as_two_bytes_from_neighboring_ports() {
        // IN AX, 60h (E5 60).
        let (mut cpu, mut mem) = machine_with(&[0xE5, 0x60]);
        let mut bus = RecordingBus::reading(0x1C);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1C1C);
        assert_eq!(bus.reads, [0x0060, 0x0061]);
    }

    #[test]
    fn in_can_take_the_port_from_dx() {
        // IN AL, DX (EC), then IN AX, DX (ED).
        let (mut cpu, mut mem) = machine_with(&[0xEC, 0xED]);
        let mut bus = RecordingBus::reading(0x7E);
        cpu.regs.set16(Reg16::DX, 0x03DA);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x7E);
        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x7E7E);

        // DX reaches ports past the first 256, and is left alone.
        assert_eq!(bus.reads, [0x03DA, 0x03DA, 0x03DB]);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x03DA);
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn out_writes_a_byte_or_a_word_to_the_port_in_the_instruction() {
        // OUT 43h, AL (E6 43), then OUT 40h, AX (E7 40).
        let (mut cpu, mut mem) = machine_with(&[0xE6, 0x43, 0xE7, 0x40]);
        let mut bus = RecordingBus::reading(0xFF);
        cpu.regs.set16(Reg16::AX, 0x1234);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));

        assert_eq!(bus.writes, [(0x0043, 0x34), (0x0040, 0x34), (0x0041, 0x12)]);
        assert!(bus.reads.is_empty());
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
        assert_eq!(cpu.ip, 0x0104);
    }

    #[test]
    fn out_can_take_the_port_from_dx() {
        // OUT DX, AL (EE), then OUT DX, AX (EF).
        let (mut cpu, mut mem) = machine_with(&[0xEE, 0xEF]);
        let mut bus = RecordingBus::reading(0xFF);
        cpu.regs.set16(Reg16::DX, 0x03D4);
        cpu.regs.set16(Reg16::AX, 0x1234);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));

        assert_eq!(bus.writes, [(0x03D4, 0x34), (0x03D4, 0x34), (0x03D5, 0x12)]);
    }

    #[test]
    fn a_word_at_the_last_port_wraps_to_the_first() {
        // OUT DX, AX (EF) with DX at FFFF.
        let (mut cpu, mut mem) = machine_with(&[0xEF]);
        let mut bus = RecordingBus::reading(0xFF);
        cpu.regs.set16(Reg16::DX, 0xFFFF);
        cpu.regs.set16(Reg16::AX, 0x1234);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(bus.writes, [(0xFFFF, 0x34), (0x0000, 0x12)]);
    }

    #[test]
    fn each_flag_instruction_changes_only_its_own_flag() {
        let cases = [
            (0xF8, Flags::CF, false),
            (0xF9, Flags::CF, true),
            (0xFA, Flags::IF, false),
            (0xFB, Flags::IF, true),
            (0xFC, Flags::DF, false),
            (0xFD, Flags::DF, true),
        ];
        for (opcode, flag, set) in cases {
            // Start from the opposite state, with every other flag set.
            let (mut cpu, mut mem) = machine_with(&[opcode]);
            cpu.flags = every_flag_but_trap();
            cpu.flags.set(flag, !set);
            let mut expected = every_flag_but_trap();
            expected.set(flag, set);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.flags, expected, "{opcode:02X}");
            assert_eq!(cpu.ip, 0x0101);
        }
    }

    #[test]
    fn cmc_flips_the_carry_flag_each_time() {
        let (mut cpu, mut mem) = machine_with(&[0xF5, 0xF5]);
        cpu.flags = Flags::ZF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::ZF | Flags::CF);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::ZF);
    }

    #[test]
    fn lahf_copies_the_low_byte_of_the_flags_into_ah() {
        let (mut cpu, mut mem) = machine_with(&[0x9F]);
        cpu.flags = Flags::SF | Flags::CF | Flags::OF | Flags::DF;
        cpu.regs.set16(Reg16::AX, 0x00FF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // SF is bit 7 and CF is bit 0. Bit 1 always reads as one. OF and DF
        // live in the high byte, which LAHF does not see.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x83FF);
    }

    #[test]
    fn sahf_replaces_only_the_low_byte_of_the_flags() {
        let (mut cpu, mut mem) = machine_with(&[0x9E]);
        cpu.flags = Flags::OF | Flags::IF | Flags::CF;
        // Every bit set, including the three that are not flags.
        cpu.regs.set16(Reg16::AX, 0xFF00);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(
            cpu.flags,
            Flags::OF | Flags::IF | Flags::SF | Flags::ZF | Flags::AF | Flags::PF | Flags::CF
        );

        let (mut cpu, mut mem) = machine_with(&[0x9E]);
        cpu.flags = every_flag_but_trap();
        cpu.regs.set16(Reg16::AX, 0x00FF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, Flags::OF | Flags::DF | Flags::IF);
    }

    #[test]
    fn a_conditional_jump_is_taken_or_falls_through() {
        // JE +0x10 (74 10).
        let (mut cpu, mut mem) = machine_with(&[0x74, 0x10]);
        cpu.flags = Flags::ZF;
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0112);

        let (mut cpu, mut mem) = machine_with(&[0x74, 0x10]);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn a_conditional_jump_can_go_backward() {
        // JNE -4 (75 FC): from 0102 back to 00FE.
        let (mut cpu, mut mem) = machine_with(&[0x75, 0xFC]);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x00FE);
    }

    #[test]
    fn jumps_do_not_change_the_flags() {
        let (mut cpu, mut mem) = machine_with(&[0x72, 0x10]);
        cpu.flags = every_flag_but_trap();
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.flags, every_flag_but_trap());
    }

    #[test]
    fn opcodes_60_to_6f_repeat_the_conditional_jumps_on_the_8088() {
        for low in 0..16u8 {
            for flags in [Flags::empty(), every_flag_but_trap()] {
                let (mut alias, mut alias_mem) = machine_with(&[0x60 | low, 0x10]);
                let (mut real, mut real_mem) = machine_with(&[0x70 | low, 0x10]);
                alias.flags = flags;
                real.flags = flags;

                assert_eq!(alias.step(&mut alias_mem), Ok(()));
                assert_eq!(real.step(&mut real_mem), Ok(()));
                assert_eq!(alias, real, "opcode 6{low:X}");
            }
        }
    }

    #[test]
    fn opcodes_60_to_6f_are_not_jumps_on_the_80186() {
        let mut cpu = Cpu::new(CpuModel::Intel80186);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.ip = 0x0100;
        let mut mem = Memory::new();
        mem.load(0x10100, &[0x64, 0x10]);

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0x64))
        );
    }

    #[test]
    fn loop_counts_cx_down_and_jumps_until_it_reaches_zero() {
        // LOOP -2 (E2 FE): jumps back to itself.
        let (mut cpu, mut mem) = machine_with(&[0xE2, 0xFE]);
        cpu.regs.set16(Reg16::CX, 3);
        cpu.flags = Flags::ZF | Flags::CF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!((cpu.regs.get16(Reg16::CX), cpu.ip), (2, 0x0100));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!((cpu.regs.get16(Reg16::CX), cpu.ip), (1, 0x0100));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!((cpu.regs.get16(Reg16::CX), cpu.ip), (0, 0x0102));
        // Counting down is not arithmetic as far as the flags are concerned.
        assert_eq!(cpu.flags, Flags::ZF | Flags::CF);
    }

    #[test]
    fn loop_with_cx_zero_goes_around_65536_times() {
        let (mut cpu, mut mem) = machine_with(&[0xE2, 0xFE]);
        cpu.regs.set16(Reg16::CX, 0);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!((cpu.regs.get16(Reg16::CX), cpu.ip), (0xFFFF, 0x0100));
    }

    #[test]
    fn loope_and_loopne_also_test_the_zero_flag() {
        // (opcode, zero flag, CX before) -> taken
        let cases = [
            (0xE1, true, 2, true),   // LOOPE: zero set, count left
            (0xE1, false, 2, false), // LOOPE: zero clear
            (0xE1, true, 1, false),  // LOOPE: count runs out
            (0xE0, false, 2, true),  // LOOPNE: zero clear, count left
            (0xE0, true, 2, false),  // LOOPNE: zero set
            (0xE0, false, 1, false), // LOOPNE: count runs out
        ];

        for (opcode, zero, count, taken) in cases {
            let (mut cpu, mut mem) = machine_with(&[opcode, 0x10]);
            cpu.regs.set16(Reg16::CX, count);
            cpu.flags.set(Flags::ZF, zero);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            let expected_ip = if taken { 0x0112 } else { 0x0102 };
            assert_eq!(cpu.ip, expected_ip, "{opcode:02X} zero={zero} cx={count}");
            // CX is counted down whether or not the jump is taken.
            assert_eq!(cpu.regs.get16(Reg16::CX), count - 1);
        }
    }

    #[test]
    fn jcxz_jumps_only_when_cx_is_zero_and_leaves_it_alone() {
        let (mut cpu, mut mem) = machine_with(&[0xE3, 0x10]);
        cpu.regs.set16(Reg16::CX, 0);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!((cpu.regs.get16(Reg16::CX), cpu.ip), (0, 0x0112));

        let (mut cpu, mut mem) = machine_with(&[0xE3, 0x10]);
        cpu.regs.set16(Reg16::CX, 1);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!((cpu.regs.get16(Reg16::CX), cpu.ip), (1, 0x0102));
    }

    #[test]
    fn jmp_with_a_displacement() {
        // JMP +0x10 (EB 10) lands at 0112.
        let (mut cpu, mut mem) = machine_with(&[0xEB, 0x10]);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0112);

        // JMP +0x1000 (E9 00 10) lands at 1103.
        let (mut cpu, mut mem) = machine_with(&[0xE9, 0x00, 0x10]);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x1103);

        // JMP -0x200 (E9 00 FE) wraps below zero within the segment.
        let (mut cpu, mut mem) = machine_with(&[0xE9, 0x00, 0xFE]);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0xFF03);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
    }

    #[test]
    fn jmp_to_a_far_address() {
        // JMP 3000:0200 (EA 00 02 00 30).
        let (mut cpu, mut mem) = machine_with(&[0xEA, 0x00, 0x02, 0x00, 0x30]);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0200);
    }

    #[test]
    fn jmp_through_a_register_or_memory_operand() {
        // JMP BX (FF E3).
        let (mut cpu, mut mem) = machine_with(&[0xFF, 0xE3]);
        cpu.regs.set16(Reg16::BX, 0x0400);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0400);

        // JMP [BX] (FF 27).
        let (mut cpu, mut mem) = machine_with(&[0xFF, 0x27]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u16(0x20010, 0x0500);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0500);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
    }

    #[test]
    fn jmp_through_a_far_address_in_memory() {
        // JMP FAR [BX] (FF 2F), with 3000:0200 stored at DS:BX.
        let (mut cpu, mut mem) = machine_with(&[0xFF, 0x2F]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u16(0x20010, 0x0200);
        mem.write_u16(0x20012, 0x3000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0200);
    }

    #[test]
    fn a_far_jump_through_a_register_is_refused_cleanly() {
        // FF EB would be JMP FAR BX, which has no meaning.
        let (mut cpu, mut mem) = machine_with(&[0xFF, 0xEB]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0xFF))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn call_pushes_the_address_of_the_next_instruction() {
        // CALL +0x0200 (E8 00 02): returns to 0103, lands at 0303.
        let (mut cpu, mut mem) = machine_with_stack(&[0xE8, 0x00, 0x02]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0303);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
        assert_eq!(mem.read_u16(0x400FE), 0x0103);
    }

    #[test]
    fn ret_goes_back_to_where_call_came_from() {
        // CALL +1, a filler byte, then RET (C3) at 0104.
        let (mut cpu, mut mem) = machine_with_stack(&[0xE8, 0x01, 0x00, 0x90, 0xC3]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0104);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0103);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn ret_can_discard_arguments() {
        // RET 4 (C2 04 00).
        let (mut cpu, mut mem) = machine_with_stack(&[0xC2, 0x04, 0x00]);
        mem.write_u16(0x40100, 0x0500);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0500);
        // Two for the return address, four more for the arguments.
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0106);
    }

    #[test]
    fn a_far_call_pushes_the_segment_and_then_the_offset() {
        // CALL 3000:0200 (9A 00 02 00 30).
        let (mut cpu, mut mem) = machine_with_stack(&[0x9A, 0x00, 0x02, 0x00, 0x30]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0200);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FC);
        assert_eq!(mem.read_u16(0x400FE), 0x1000);
        assert_eq!(mem.read_u16(0x400FC), 0x0105);
    }

    #[test]
    fn a_far_return_pops_the_offset_and_then_the_segment() {
        // RETF (CB), then RETF 2 (CA 02 00).
        let (mut cpu, mut mem) = machine_with_stack(&[0xCB]);
        mem.write_u16(0x40100, 0x0200);
        mem.write_u16(0x40102, 0x3000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0200);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0104);

        let (mut cpu, mut mem) = machine_with_stack(&[0xCA, 0x02, 0x00]);
        mem.write_u16(0x40100, 0x0200);
        mem.write_u16(0x40102, 0x3000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0200);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0106);
    }

    #[test]
    fn a_far_call_and_far_return_round_trip() {
        // CALL 3000:0200, with RETF waiting there.
        let (mut cpu, mut mem) = machine_with_stack(&[0x9A, 0x00, 0x02, 0x00, 0x30]);
        mem.write_u8(0x30200, 0xCB);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
        assert_eq!(cpu.ip, 0x0105);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn call_through_a_register_or_memory_operand() {
        // CALL BX (FF D3).
        let (mut cpu, mut mem) = machine_with_stack(&[0xFF, 0xD3]);
        cpu.regs.set16(Reg16::BX, 0x0400);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0400);
        assert_eq!(mem.read_u16(0x400FE), 0x0102);

        // CALL [BX] (FF 17).
        let (mut cpu, mut mem) = machine_with_stack(&[0xFF, 0x17]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u16(0x20010, 0x0500);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0500);
        assert_eq!(mem.read_u16(0x400FE), 0x0102);
    }

    #[test]
    fn call_through_a_far_address_in_memory() {
        // CALL FAR [BX] (FF 1F), with 3000:0200 stored at DS:BX.
        let (mut cpu, mut mem) = machine_with_stack(&[0xFF, 0x1F]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0010);
        mem.write_u16(0x20010, 0x0200);
        mem.write_u16(0x20012, 0x3000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0200);
        assert_eq!(mem.read_u16(0x400FE), 0x1000);
        assert_eq!(mem.read_u16(0x400FC), 0x0102);
    }

    #[test]
    fn a_far_call_through_a_register_is_refused_cleanly() {
        // FF DB would be CALL FAR BX, which has no meaning.
        let (mut cpu, mut mem) = machine_with_stack(&[0xFF, 0xDB]);
        let before = cpu.clone();
        let memory_before = mem.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0xFF))
        );
        assert_eq!(cpu, before);
        assert!(mem == memory_before);
    }

    #[test]
    fn opcodes_c0_c1_c8_c9_repeat_the_returns_on_the_8088() {
        for (alias, real) in [(0xC0, 0xC2), (0xC1, 0xC3), (0xC8, 0xCA), (0xC9, 0xCB)] {
            let (mut a, mut a_mem) = machine_with_stack(&[alias, 0x04, 0x00]);
            let (mut b, mut b_mem) = machine_with_stack(&[real, 0x04, 0x00]);
            for mem in [&mut a_mem, &mut b_mem] {
                mem.write_u16(0x40100, 0x0200);
                mem.write_u16(0x40102, 0x3000);
            }

            assert_eq!(a.step(&mut a_mem), Ok(()));
            assert_eq!(b.step(&mut b_mem), Ok(()));
            assert_eq!(a, b, "opcode {alias:02X}");
        }
    }

    /// Points an interrupt vector at a routine.
    fn set_vector(mem: &mut Memory, vector: u8, segment: u16, offset: u16) {
        let entry = u32::from(vector) * 4;
        mem.write_u16(entry, offset);
        mem.write_u16(entry + 2, segment);
    }

    #[test]
    fn int_calls_the_routine_and_returns_past_itself() {
        // INT 21h.
        let (mut cpu, mut mem) = machine_with_stack(&[0xCD, 0x21]);
        set_vector(&mut mem, 0x21, 0xF000, 0x1234);
        cpu.flags = Flags::IF | Flags::CF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x1234);
        assert_eq!(cpu.flags, Flags::CF);

        // The return address is the instruction after the INT.
        let sp = cpu.regs.get16(Reg16::SP);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp), 0x0102);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp.wrapping_add(2)), 0x1000);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp.wrapping_add(4)), 0xF203);
    }

    #[test]
    fn int_3_is_a_single_byte() {
        let (mut cpu, mut mem) = machine_with_stack(&[0xCC]);
        set_vector(&mut mem, 3, 0xF000, 0x0300);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0300);
        let sp = cpu.regs.get16(Reg16::SP);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp), 0x0101);
    }

    #[test]
    fn into_interrupts_only_when_the_overflow_flag_is_set() {
        let (mut cpu, mut mem) = machine_with_stack(&[0xCE]);
        set_vector(&mut mem, 4, 0xF000, 0x0400);
        let sp = cpu.regs.get16(Reg16::SP);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
        assert_eq!(cpu.ip, 0x0101);
        assert_eq!(cpu.regs.get16(Reg16::SP), sp);

        let (mut cpu, mut mem) = machine_with_stack(&[0xCE]);
        set_vector(&mut mem, 4, 0xF000, 0x0400);
        cpu.flags = Flags::OF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0400);
        // The routine can still see why it was called.
        assert_eq!(cpu.flags, Flags::OF);
    }

    #[test]
    fn iret_resumes_the_interrupted_program() {
        // INT 21h, with an IRET as the whole routine.
        let (mut cpu, mut mem) = machine_with_stack(&[0xCD, 0x21]);
        set_vector(&mut mem, 0x21, 0xF000, 0x1234);
        mem.write_u8(0xF1234, 0xCF);
        cpu.flags = Flags::IF | Flags::ZF;
        let mut expected = cpu.clone();
        expected.ip = 0x0102;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu, expected);
    }

    #[test]
    fn hlt_stops_the_processor_until_an_interrupt_arrives() {
        // HLT, then a NOP that must not run while halted.
        let (mut cpu, mut mem) = machine_with_stack(&[0xF4, 0x90]);
        let mut line = RequestLine::default();
        set_vector(&mut mem, 0x08, 0xF000, 0x0800);
        cpu.flags = Flags::IF;

        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert!(cpu.is_halted());
        assert_eq!(cpu.ip, 0x0101);

        let halted = cpu.clone();
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert_eq!(cpu, halted);

        line.request = Some(0x08);
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert!(!cpu.is_halted());
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0800);
        // The routine returns to the instruction after the HLT.
        let sp = cpu.regs.get16(Reg16::SP);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp), 0x0101);
    }

    #[test]
    fn a_halted_processor_with_interrupts_off_only_wakes_for_an_nmi() {
        let (mut cpu, mut mem) = machine_with_stack(&[0xF4]);
        let mut line = RequestLine::default();
        set_vector(&mut mem, 2, 0xF000, 0x0200);

        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        line.request = Some(0x08);
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert!(cpu.is_halted());

        cpu.request_nmi();
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert!(!cpu.is_halted());
        assert_eq!(cpu.ip, 0x0200);
    }

    #[test]
    fn an_interrupt_request_is_accepted_between_instructions() {
        // Two NOPs, with the request arriving after the first.
        let (mut cpu, mut mem) = machine_with_stack(&[0x90, 0x90]);
        let mut line = RequestLine::default();
        set_vector(&mut mem, 0x08, 0xF000, 0x0800);
        mem.write_u8(0xF0800, 0xCF);
        cpu.flags = Flags::IF;

        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        line.request = Some(0x08);

        // Entering the routine is a step of its own.
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0800);

        // IRET, then the second NOP.
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
        assert_eq!(cpu.ip, 0x0101);
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn sti_lets_one_more_instruction_run_before_an_interrupt() {
        // STI, NOP, NOP, with a request already waiting.
        let (mut cpu, mut mem) = machine_with_stack(&[0xFB, 0x90, 0x90]);
        let mut line = RequestLine::default();
        set_vector(&mut mem, 0x08, 0xF000, 0x0800);
        line.request = Some(0x08);

        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        // The first NOP ran even though interrupts were already enabled.
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
        assert_eq!(cpu.ip, 0x0102);

        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0800);
    }

    #[test]
    fn sti_with_interrupts_already_on_holds_nothing_off() {
        let (mut cpu, mut mem) = machine_with_stack(&[0xFB, 0x90]);
        let mut line = RequestLine::default();
        set_vector(&mut mem, 0x08, 0xF000, 0x0800);
        cpu.flags = Flags::IF;

        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        line.request = Some(0x08);
        assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
        assert_eq!(cpu.ip, 0x0800);
    }

    #[test]
    fn loading_a_segment_register_holds_interrupts_off_for_one_instruction() {
        // MOV SS, AX (8E D0) and POP SS (17), each followed by MOV SP, 0200h.
        for load in [&[0x8E, 0xD0][..], &[0x17][..]] {
            let mut code = load.to_vec();
            code.extend([0xBC, 0x00, 0x02, 0x90]);
            let (mut cpu, mut mem) = machine_with_stack(&code);
            let mut line = RequestLine::default();
            set_vector(&mut mem, 0x08, 0xF000, 0x0800);
            cpu.flags = Flags::IF;
            cpu.regs.set16(Reg16::AX, 0x5000);
            mem.write_u16(0x40100, 0x5000);

            assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
            assert_eq!(cpu.regs.seg(SegReg::SS), 0x5000);

            // A request that arrives now has to wait while SP is loaded.
            line.request = Some(0x08);
            assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
            assert_eq!(cpu.regs.get16(Reg16::SP), 0x0200);
            assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);

            // Then it lands on the new stack.
            assert_eq!(cpu.step_instruction(&mut mem, &mut line), Ok(()));
            assert_eq!(cpu.ip, 0x0800, "{load:02X?}");
            assert_eq!(cpu.regs.get16(Reg16::SP), 0x01FA);
            assert_eq!(mem.read_u16(0x501FC), 0x1000);
        }
    }

    #[test]
    fn the_trap_flag_interrupts_after_each_instruction() {
        let (mut cpu, mut mem) = machine_with_stack(&[0x90]);
        set_vector(&mut mem, 1, 0xF000, 0x0100);
        cpu.flags = Flags::TF | Flags::CF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0100);
        // The routine itself is not single-stepped.
        assert_eq!(cpu.flags, Flags::CF);

        // It returns past the NOP, with the trap flag in the saved flags.
        let sp = cpu.regs.get16(Reg16::SP);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp), 0x0101);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp.wrapping_add(4)), 0xF103);
    }

    #[test]
    fn one_instruction_runs_after_the_trap_flag_is_set() {
        // POPF, NOP, NOP, where POPF turns the trap flag on.
        let (mut cpu, mut mem) = machine_with_stack(&[0x9D, 0x90, 0x90]);
        set_vector(&mut mem, 1, 0xF000, 0x0100);
        mem.write_u16(0x40100, Flags::TF.bits());

        // POPF itself is not followed by a trap.
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
        assert_eq!(cpu.ip, 0x0101);

        // The NOP after it is.
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        let sp = cpu.regs.get16(Reg16::SP);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp), 0x0102);
    }

    #[test]
    fn the_trap_waits_out_a_segment_register_load() {
        // MOV SS, AX and MOV SP, 0200h with the trap flag set throughout.
        let (mut cpu, mut mem) = machine_with_stack(&[0x8E, 0xD0, 0xBC, 0x00, 0x02]);
        set_vector(&mut mem, 1, 0xF000, 0x0100);
        cpu.flags = Flags::TF;
        cpu.regs.set16(Reg16::AX, 0x5000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
        assert_eq!(cpu.ip, 0x0102);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(mem.read_u16(0x501FA), 0x0105);
    }

    #[test]
    fn a_refused_instruction_does_not_use_up_a_hold_off() {
        // POP SS, then an opcode that is not implemented.
        let (mut cpu, mut mem) = unimplemented_machine_with(&[0x17, 0x0F]);
        cpu.regs.set_seg(SegReg::SS, 0x4000);
        cpu.regs.set16(Reg16::SP, 0x0100);
        cpu.flags = Flags::IF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        let before = cpu.clone();
        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0x0F))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn the_adjustments_sit_in_the_gaps_of_the_arithmetic_block() {
        // DAA, DAS, AAA, and AAS, each fixing up AL = 0Ah.
        let cases = [
            (0x27, 0x0010),
            (0x2F, 0x0004),
            (0x37, 0x0100),
            (0x3F, 0xFF04),
        ];
        for (opcode, ax) in cases {
            let (mut cpu, mut mem) = machine_with(&[opcode]);
            cpu.regs.set16(Reg16::AX, 0x000A);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.get16(Reg16::AX), ax, "{opcode:02X}");
            // Each is a single byte with no operand.
            assert_eq!(cpu.ip, 0x0101);
        }
    }

    #[test]
    fn xchg_swaps_a_register_with_a_register_or_memory_operand() {
        // XCHG BL, CH (86 EB), then XCHG DX, [0010h] (87 16 10 00).
        let (mut cpu, mut mem) = machine_with(&[0x86, 0xEB, 0x87, 0x16, 0x10, 0x00]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0011);
        cpu.regs.set16(Reg16::CX, 0x2200);
        cpu.regs.set16(Reg16::DX, 0x3333);
        mem.write_u16(0x20010, 0x4444);
        cpu.flags = Flags::CF | Flags::ZF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0022);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0x1100);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x4444);
        assert_eq!(mem.read_u16(0x20010), 0x3333);
        assert_eq!(cpu.flags, Flags::CF | Flags::ZF);
    }

    #[test]
    fn xchg_swaps_ax_with_each_other_register() {
        // XCHG AX, CX through XCHG AX, DI.
        for encoding in 1..8u8 {
            let (mut cpu, mut mem) = machine_with(&[0x90 + encoding]);
            let register = Reg16::from_encoding(encoding);
            cpu.regs.set16(Reg16::AX, 0x1111);
            cpu.regs.set16(register, 0x2222);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.get16(Reg16::AX), 0x2222, "{register:?}");
            assert_eq!(cpu.regs.get16(register), 0x1111, "{register:?}");
        }
    }

    #[test]
    fn lea_loads_the_address_and_not_what_is_there() {
        // LEA AX, [BX+SI+12h] (8D 40 12).
        let (mut cpu, mut mem) = machine_with(&[0x8D, 0x40, 0x12]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x1000);
        cpu.regs.set16(Reg16::SI, 0x0200);
        mem.write_u16(0x21212, 0xDEAD);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1212);
    }

    #[test]
    fn lea_wraps_as_the_address_arithmetic_does() {
        // LEA DX, [BX+DI-1] (8D 51 FF) with BX+DI at zero.
        let (mut cpu, mut mem) = machine_with(&[0x8D, 0x51, 0xFF]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFFFF);
    }

    #[test]
    fn les_and_lds_load_a_far_pointer_from_memory() {
        // LES BX, [0010h] (C4 1E 10 00) and LDS SI, [0010h] (C5 36 10 00).
        for (code, register, segment) in [
            ([0xC4, 0x1E, 0x10, 0x00], Reg16::BX, SegReg::ES),
            ([0xC5, 0x36, 0x10, 0x00], Reg16::SI, SegReg::DS),
        ] {
            let (mut cpu, mut mem) = machine_with(&code);
            cpu.regs.set_seg(SegReg::DS, 0x2000);
            // The pointer 5000:1234, offset first.
            mem.write_u16(0x20010, 0x1234);
            mem.write_u16(0x20012, 0x5000);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.get16(register), 0x1234);
            assert_eq!(cpu.regs.seg(segment), 0x5000);
            assert_eq!(cpu.ip, 0x0104);
        }
    }

    #[test]
    fn the_register_forms_of_lea_les_and_lds_are_refused_cleanly() {
        for opcode in [0x8D, 0xC4, 0xC5] {
            let (mut cpu, mut mem) = machine_with(&[opcode, 0xC3]);
            let before = cpu.clone();

            assert_eq!(
                cpu.step(&mut mem),
                Err(StepError::UnimplementedOpcode(opcode))
            );
            assert_eq!(cpu, before);
        }
    }

    #[test]
    fn cbw_and_cwd_fill_the_high_half_with_the_sign() {
        // CBW (98), then CWD (99).
        let (mut cpu, mut mem) = machine_with(&[0x98, 0x99]);
        cpu.regs.set16(Reg16::AX, 0x1280);
        cpu.regs.set16(Reg16::DX, 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFF80);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFFFF);

        let (mut cpu, mut mem) = machine_with(&[0x98, 0x99]);
        cpu.regs.set16(Reg16::AX, 0xFF7F);
        cpu.regs.set16(Reg16::DX, 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x007F);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0000);
    }

    #[test]
    fn xlat_looks_al_up_in_the_table_at_bx() {
        // XLAT (D7), then ES: XLAT (26 D7).
        let (mut cpu, mut mem) = machine_with(&[0xD7, 0x26, 0xD7]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set_seg(SegReg::ES, 0x3000);
        cpu.regs.set16(Reg16::BX, 0x0100);
        cpu.regs.set16(Reg16::AX, 0x1205);
        mem.write_u8(0x20105, 0x41);
        mem.write_u8(0x30141, 0x7A);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // AH is not part of it.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1241);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x127A);
    }

    #[test]
    fn xlat_wraps_within_the_segment() {
        let (mut cpu, mut mem) = machine_with(&[0xD7]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0xFFFF);
        cpu.regs.set16(Reg16::AX, 0x0002);
        mem.write_u8(0x20001, 0x99);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x99);
    }

    #[test]
    fn aam_splits_al_into_two_decimal_digits() {
        // AAM (D4 0A) on 42.
        let (mut cpu, mut mem) = machine_with(&[0xD4, 0x0A]);
        cpu.regs.set16(Reg16::AX, 0xFF00 | 42);
        cpu.flags = Flags::CF | Flags::OF | Flags::AF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0402);
        // The flags describe AL, and the 8088 clears the rest.
        assert_eq!(cpu.flags, Flags::empty());
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn aam_uses_whatever_base_it_is_given() {
        // D4 10 splits AL into its two hexadecimal digits.
        let (mut cpu, mut mem) = machine_with(&[0xD4, 0x10]);
        cpu.regs.set16(Reg16::AX, 0x00A7);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0A07);
    }

    #[test]
    fn aam_with_a_base_of_zero_raises_the_divide_error() {
        let (mut cpu, mut mem) = machine_with_stack(&[0xD4, 0x00]);
        set_vector(&mut mem, 0, 0xF000, 0x0D00);
        cpu.regs.set16(Reg16::AX, 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0x0D00);
        // AX is as it was, AH included.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
        let sp = cpu.regs.get16(Reg16::SP);
        assert_eq!(cpu.read_mem16(&mem, SegReg::SS, sp), 0x0102);
    }

    #[test]
    fn aad_reads_its_base_from_the_second_byte() {
        // AAD (D5 0A) on the digits 4 and 2.
        let (mut cpu, mut mem) = machine_with(&[0xD5, 0x0A]);
        cpu.regs.set16(Reg16::AX, 0x0402);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 42);
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn d6_fills_al_with_the_carry_flag_on_the_8088() {
        let (mut cpu, mut mem) = machine_with(&[0xD6, 0xD6]);
        cpu.regs.set16(Reg16::AX, 0x1234);
        cpu.flags = Flags::CF | Flags::ZF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x12FF);
        assert_eq!(cpu.flags, Flags::CF | Flags::ZF);

        cpu.flags = Flags::ZF;
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1200);
    }

    #[test]
    fn d6_is_refused_on_the_80186() {
        let (mut cpu, mut mem) = unimplemented_machine_with(&[0xD6]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0xD6))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn esc_skips_over_its_operand_and_does_nothing_else() {
        // D8 through DF, each with a memory operand and a 16-bit
        // displacement: four bytes in all.
        for opcode in 0xD8..=0xDFu8 {
            let (mut cpu, mut mem) = machine_with(&[opcode, 0x87, 0x34, 0x12]);
            let mut expected = cpu.clone();
            expected.ip = 0x0104;

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu, expected, "{opcode:02X}");
        }
    }

    #[test]
    fn mov_copies_between_registers() {
        // MOV CL, AH (88 E1) then MOV DX, BX (89 DA).
        let (mut cpu, mut mem) = machine_with(&[0x88, 0xE1, 0x89, 0xDA]);
        cpu.regs.set16(Reg16::AX, 0x7F00);
        cpu.regs.set16(Reg16::BX, 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::CL), 0x7F);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x1234);
    }

    #[test]
    fn mov_stores_a_register_to_memory() {
        // MOV [BX+SI], DL (88 10) then MOV [BX+SI+2], CX (89 48 02).
        let (mut cpu, mut mem) = machine_with(&[0x88, 0x10, 0x89, 0x48, 0x02]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0100);
        cpu.regs.set16(Reg16::SI, 0x0020);
        cpu.regs.set16(Reg16::DX, 0x00AB);
        cpu.regs.set16(Reg16::CX, 0xBEEF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20120), 0xAB);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20122), 0xBEEF);
    }

    #[test]
    fn mov_loads_a_register_from_memory() {
        // MOV BH, [DI] (8A 3D) then MOV SP, [0x0400] (8B 26 00 04).
        let (mut cpu, mut mem) = machine_with(&[0x8A, 0x3D, 0x8B, 0x26, 0x00, 0x04]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::DI, 0x0010);
        mem.write_u8(0x20010, 0x5A);
        mem.write_u16(0x20400, 0xFFEE);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::BH), 0x5A);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0xFFEE);
    }

    #[test]
    fn an_address_through_bp_uses_the_stack_segment() {
        // MOV AL, [BP+0] (8A 46 00).
        let (mut cpu, mut mem) = machine_with(&[0x8A, 0x46, 0x00]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set_seg(SegReg::SS, 0x4000);
        cpu.regs.set16(Reg16::BP, 0x0050);
        mem.write_u8(0x20050, 0x11);
        mem.write_u8(0x40050, 0x22);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x22);
    }

    #[test]
    fn mov_copies_a_segment_register_out() {
        // MOV AX, ES (8C C0) then MOV [0x0400], SS (8C 16 00 04).
        let (mut cpu, mut mem) = machine_with(&[0x8C, 0xC0, 0x8C, 0x16, 0x00, 0x04]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set_seg(SegReg::ES, 0x3000);
        cpu.regs.set_seg(SegReg::SS, 0x4000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x3000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20400), 0x4000);
    }

    #[test]
    fn mov_loads_a_segment_register() {
        // MOV DS, AX (8E D8) then MOV ES, [0x0400] (8E 06 00 04).
        let (mut cpu, mut mem) = machine_with(&[0x8E, 0xD8, 0x8E, 0x06, 0x00, 0x04]);
        cpu.regs.set16(Reg16::AX, 0x2000);
        mem.write_u16(0x20400, 0x5000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::DS), 0x2000);

        // The second instruction reads through the DS just loaded.
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::ES), 0x5000);
    }

    #[test]
    fn mov_to_cs_changes_where_the_next_instruction_comes_from() {
        // MOV CS, AX (8E C8). The 8088 allows this; IP carries on.
        let (mut cpu, mut mem) = machine_with(&[0x8E, 0xC8]);
        cpu.regs.set16(Reg16::AX, 0x3000);
        mem.load(0x30102, &[0xB0, 0x77]); // MOV AL, 0x77 in the new segment.

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x3000);
        assert_eq!(cpu.ip, 0x0102);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x77);
    }

    #[test]
    fn the_segment_register_field_ignores_its_top_bit() {
        // 8C E0 has reg 100, which the 8088 treats as reg 000: ES.
        let (mut cpu, mut mem) = machine_with(&[0x8C, 0xE0]);
        cpu.regs.set_seg(SegReg::ES, 0x3000);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x3000);
    }

    #[test]
    fn mov_stores_an_immediate_to_memory() {
        // MOV BYTE [BX+1], 0x5A (C6 47 01 5A) then
        // MOV WORD [0x0400], 0x1234 (C7 06 00 04 34 12).
        let (mut cpu, mut mem) =
            machine_with(&[0xC6, 0x47, 0x01, 0x5A, 0xC7, 0x06, 0x00, 0x04, 0x34, 0x12]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::BX, 0x0100);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20101), 0x5A);
        assert_eq!(cpu.ip, 0x0104);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20400), 0x1234);
        assert_eq!(cpu.ip, 0x010A);
    }

    #[test]
    fn mov_stores_an_immediate_to_a_register_through_modrm() {
        // MOV DL, 0x5A (C6 C2 5A) then MOV SI, 0x1234 (C7 C6 34 12).
        let (mut cpu, mut mem) = machine_with(&[0xC6, 0xC2, 0x5A, 0xC7, 0xC6, 0x34, 0x12]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::DL), 0x5A);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x1234);
    }

    #[test]
    fn mov_reads_the_accumulator_from_a_direct_address() {
        // MOV AL, [0x0200] then MOV AX, [0x0300], with DS = 0x2000.
        let (mut cpu, mut mem) = machine_with(&[0xA0, 0x00, 0x02, 0xA1, 0x00, 0x03]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::AX, 0xFFFF);
        mem.write_u8(0x20200, 0x7A);
        mem.write_u16(0x20300, 0xBEEF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFF7A);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xBEEF);
    }

    #[test]
    fn mov_writes_the_accumulator_to_a_direct_address() {
        // MOV [0x0200], AL then MOV [0x0300], AX, with DS = 0x2000.
        let (mut cpu, mut mem) = machine_with(&[0xA2, 0x00, 0x02, 0xA3, 0x00, 0x03]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set16(Reg16::AX, 0x1234);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20200), 0x34);
        assert_eq!(mem.read_u8(0x20201), 0x00);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x20300), 0x1234);
    }

    #[test]
    fn a_segment_override_redirects_a_direct_address() {
        // ES: MOV AL, [0x0200]. DS holds a different byte at that offset.
        let (mut cpu, mut mem) = machine_with(&[0x26, 0xA0, 0x00, 0x02]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        cpu.regs.set_seg(SegReg::ES, 0x3000);
        mem.write_u8(0x20200, 0x11);
        mem.write_u8(0x30200, 0x22);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x22);
    }

    #[test]
    fn the_last_segment_override_wins() {
        // ES: SS: MOV AL, [0x0200].
        let (mut cpu, mut mem) = machine_with(&[0x26, 0x36, 0xA0, 0x00, 0x02]);
        cpu.regs.set_seg(SegReg::ES, 0x3000);
        cpu.regs.set_seg(SegReg::SS, 0x4000);
        mem.write_u8(0x30200, 0x22);
        mem.write_u8(0x40200, 0x33);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x33);
    }

    #[test]
    fn a_word_at_the_end_of_a_segment_wraps_to_its_start() {
        // MOV AX, [0xFFFF] with DS = 0x2000: bytes at 2FFFF and 20000.
        let (mut cpu, mut mem) = machine_with(&[0xA1, 0xFF, 0xFF, 0xA3, 0xFF, 0xFF]);
        cpu.regs.set_seg(SegReg::DS, 0x2000);
        mem.write_u8(0x2FFFF, 0xCD);
        mem.write_u8(0x20000, 0xAB);
        mem.write_u8(0x30000, 0xEE);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xABCD);

        // And the write goes to the same two places.
        cpu.regs.set16(Reg16::AX, 0x1234);
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x2FFFF), 0x34);
        assert_eq!(mem.read_u8(0x20000), 0x12);
        assert_eq!(mem.read_u8(0x30000), 0xEE);
    }

    #[test]
    fn prefixes_are_consumed_along_with_the_instruction() {
        // ES override, LOCK, DS override, then NOP.
        let (mut cpu, mut mem) = machine_with(&[0x26, 0xF0, 0x3E, 0x90]);
        let mut expected = cpu.clone();
        expected.ip = 0x0104;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu, expected);
    }

    #[test]
    fn an_unimplemented_opcode_behind_prefixes_is_named_and_undone() {
        let (mut cpu, mut mem) = unimplemented_machine_with(&[0x2E, 0x36, 0x0F]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0x0F))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn the_instruction_pointer_wraps_within_the_code_segment() {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.ip = 0xFFFF;
        let mut mem = Memory::new();
        mem.write_u8(0x1FFFF, 0x90);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x0000);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1000);
    }

    /// An 80186 about to execute `code` at `1000:0100`, with a stack at
    /// `4000:0100`, DS at `2000`, and ES at `3000`.
    fn machine_186_with(code: &[u8]) -> (Cpu, Memory) {
        let (mut cpu, mem) = machine_with_strings(code);
        cpu.model = CpuModel::Intel80186;
        (cpu, mem)
    }

    #[test]
    fn pusha_pushes_every_register_with_sp_as_it_was_before() {
        // PUSHA (60).
        let (mut cpu, mut mem) = machine_186_with(&[0x60]);
        for n in 0..8u8 {
            if Reg16::from_encoding(n) != Reg16::SP {
                cpu.regs
                    .set16(Reg16::from_encoding(n), 0x1100 + u16::from(n));
            }
        }
        cpu.flags = every_flag_but_trap();

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00F0);
        // AX went on first, so it is highest in memory.
        let expected = [
            0x1100, 0x1101, 0x1102, 0x1103, 0x0100, 0x1105, 0x1106, 0x1107,
        ];
        for (n, value) in expected.into_iter().enumerate() {
            assert_eq!(mem.read_u16(0x400FE - 2 * n as u32), value, "register {n}");
        }
        assert_eq!(cpu.flags, every_flag_but_trap());
        assert_eq!(cpu.ip, 0x0101);
    }

    #[test]
    fn popa_restores_every_register_but_sp() {
        // PUSHA, then POPA (61) after the registers have been wiped and
        // the stored SP has been overwritten.
        let (mut cpu, mut mem) = machine_186_with(&[0x60, 0x61]);
        for n in 0..8u8 {
            if Reg16::from_encoding(n) != Reg16::SP {
                cpu.regs
                    .set16(Reg16::from_encoding(n), 0x1100 + u16::from(n));
            }
        }
        let before = cpu.clone();

        assert_eq!(cpu.step(&mut mem), Ok(()));
        for n in 0..8u8 {
            if Reg16::from_encoding(n) != Reg16::SP {
                cpu.regs.set16(Reg16::from_encoding(n), 0);
            }
        }
        // The fifth word pushed is the one stored for SP.
        mem.write_u16(0x400F6, 0xDEAD);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs, before.regs);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn push_takes_a_word_immediate() {
        // PUSH 1234h (68 34 12).
        let (mut cpu, mut mem) = machine_186_with(&[0x68, 0x34, 0x12]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
        assert_eq!(mem.read_u16(0x400FE), 0x1234);
        assert_eq!(cpu.ip, 0x0103);
    }

    #[test]
    fn push_sign_extends_a_byte_immediate() {
        // PUSH -2 (6A FE), then PUSH 7Fh (6A 7F).
        let (mut cpu, mut mem) = machine_186_with(&[0x6A, 0xFE, 0x6A, 0x7F]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x400FE), 0xFFFE);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x400FC), 0x007F);
        assert_eq!(cpu.ip, 0x0104);
    }

    #[test]
    fn imul_multiplies_an_operand_by_a_word_immediate_into_a_register() {
        // IMUL BX, CX, 0300h (69 D9 00 03).
        let (mut cpu, mut mem) = machine_186_with(&[0x69, 0xD9, 0x00, 0x03]);
        cpu.regs.set16(Reg16::AX, 0xAAAA);
        cpu.regs.set16(Reg16::DX, 0xBBBB);
        cpu.regs.set16(Reg16::CX, 0x0005);
        cpu.flags = Flags::CF | Flags::OF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0F00);
        // The source is unchanged, and so are AX and DX, which the
        // one-operand form would have used.
        assert_eq!(cpu.regs.get16(Reg16::CX), 0x0005);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xAAAA);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0xBBBB);
        assert!(!cpu.flags.intersects(Flags::CF | Flags::OF));
        assert_eq!(cpu.ip, 0x0104);
    }

    #[test]
    fn imul_sign_extends_a_byte_immediate() {
        // IMUL DX, DX, -3 (6B D2 FD).
        let (mut cpu, mut mem) = machine_186_with(&[0x6B, 0xD2, 0xFD]);
        cpu.regs.set16(Reg16::DX, 0x0007);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::DX), (-21i16) as u16);
        assert!(!cpu.flags.intersects(Flags::CF | Flags::OF));
        assert_eq!(cpu.ip, 0x0103);
    }

    #[test]
    fn imul_sets_carry_and_overflow_when_the_product_needs_more_than_a_word() {
        // IMUL AX, AX, 0200h (69 C0 00 02).
        let (mut cpu, mut mem) = machine_186_with(&[0x69, 0xC0, 0x00, 0x02]);
        cpu.regs.set16(Reg16::AX, 0x0123);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // 0123h * 0200h = 24600h. The low word is all that is kept.
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x4600);
        assert!(cpu.flags.contains(Flags::CF | Flags::OF));
    }

    #[test]
    fn imul_reads_its_immediate_after_the_displacement() {
        // IMUL SI, [BX+10h], 10 (6B 77 10 0A).
        let (mut cpu, mut mem) = machine_186_with(&[0x6B, 0x77, 0x10, 0x0A]);
        cpu.regs.set16(Reg16::BX, 0x0200);
        mem.write_u16(0x20210, 0x0064);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::SI), 1000);
        assert_eq!(mem.read_u16(0x20210), 0x0064);
        assert_eq!(cpu.ip, 0x0104);
    }

    #[test]
    fn bound_does_nothing_while_the_index_is_within_its_limits() {
        // BOUND SI, [BX] (62 37), with limits -2 and 10.
        for index in [-2i16, 0, 10] {
            let (mut cpu, mut mem) = machine_186_with(&[0x62, 0x37]);
            cpu.regs.set16(Reg16::BX, 0x0200);
            cpu.regs.set16(Reg16::SI, index as u16);
            mem.write_u16(0x20200, (-2i16) as u16);
            mem.write_u16(0x20202, 10);
            let mut expected = cpu.clone();
            expected.ip = 0x0102;

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu, expected, "index {index}");
        }
    }

    #[test]
    fn bound_raises_interrupt_5_when_the_index_is_outside_its_limits() {
        // The comparison is signed, so FFFDh is -3, below -2, and not a
        // large number above 10.
        for index in [-3i16, 11] {
            let (mut cpu, mut mem) = machine_186_with(&[0x62, 0x37]);
            set_vector(&mut mem, 5, 0xF000, 0x1234);
            cpu.regs.set16(Reg16::BX, 0x0200);
            cpu.regs.set16(Reg16::SI, index as u16);
            mem.write_u16(0x20200, (-2i16) as u16);
            mem.write_u16(0x20202, 10);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000, "index {index}");
            assert_eq!(cpu.ip, 0x1234);
        }
    }

    #[test]
    fn bound_hands_the_routine_its_own_address_prefixes_included() {
        // ES: BOUND SI, [BX] (26 62 37), with the limits in ES.
        let (mut cpu, mut mem) = machine_186_with(&[0x26, 0x62, 0x37]);
        set_vector(&mut mem, 5, 0xF000, 0x1234);
        cpu.regs.set16(Reg16::BX, 0x0200);
        cpu.regs.set16(Reg16::SI, 5);
        // In DS the index would pass. In ES it does not.
        mem.write_u16(0x20200, 0);
        mem.write_u16(0x20202, 10);
        mem.write_u16(0x30200, 0);
        mem.write_u16(0x30202, 4);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.ip, 0x1234);
        // Flags, then CS, then the address of the prefix.
        assert_eq!(mem.read_u16(0x400FC), 0x1000);
        assert_eq!(mem.read_u16(0x400FA), 0x0100);
    }

    #[test]
    fn bound_with_its_limits_in_a_register_is_not_implemented() {
        // 62 with a register operand (62 F3).
        let (mut cpu, mut mem) = machine_186_with(&[0x62, 0xF3]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0x62))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn enter_saves_bp_and_makes_room_for_locals() {
        // ENTER 8, 0 (C8 08 00 00).
        let (mut cpu, mut mem) = machine_186_with(&[0xC8, 0x08, 0x00, 0x00]);
        cpu.regs.set16(Reg16::BP, 0x0180);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x400FE), 0x0180);
        assert_eq!(cpu.regs.get16(Reg16::BP), 0x00FE);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00F6);
        assert_eq!(cpu.ip, 0x0104);
    }

    #[test]
    fn enter_at_level_one_adds_its_own_frame_pointer() {
        // ENTER 4, 1 (C8 04 00 01).
        let (mut cpu, mut mem) = machine_186_with(&[0xC8, 0x04, 0x00, 0x01]);
        cpu.regs.set16(Reg16::BP, 0x0180);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x400FE), 0x0180);
        assert_eq!(mem.read_u16(0x400FC), 0x00FE);
        assert_eq!(cpu.regs.get16(Reg16::BP), 0x00FE);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00F8);
    }

    #[test]
    fn enter_at_a_deeper_level_copies_the_callers_frame_pointers() {
        // ENTER 2, 3 (C8 02 00 03). The caller's frame at SS:0180 has
        // two frame pointers stored below it.
        let (mut cpu, mut mem) = machine_186_with(&[0xC8, 0x02, 0x00, 0x03]);
        cpu.regs.set16(Reg16::BP, 0x0180);
        mem.write_u16(0x4017E, 0xAAAA);
        mem.write_u16(0x4017C, 0xBBBB);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x400FE), 0x0180);
        assert_eq!(mem.read_u16(0x400FC), 0xAAAA);
        assert_eq!(mem.read_u16(0x400FA), 0xBBBB);
        assert_eq!(mem.read_u16(0x400F8), 0x00FE);
        assert_eq!(cpu.regs.get16(Reg16::BP), 0x00FE);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00F6);
    }

    #[test]
    fn enter_uses_only_the_low_five_bits_of_the_level() {
        // ENTER 0, 20h (C8 00 00 20) is level 0.
        let (mut cpu, mut mem) = machine_186_with(&[0xC8, 0x00, 0x00, 0x20]);
        cpu.regs.set16(Reg16::BP, 0x0180);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BP), 0x00FE);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FE);
    }

    #[test]
    fn leave_undoes_enter() {
        // ENTER 8, 2 (C8 08 00 02), then LEAVE (C9).
        let (mut cpu, mut mem) = machine_186_with(&[0xC8, 0x08, 0x00, 0x02, 0xC9]);
        cpu.regs.set16(Reg16::BP, 0x0180);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BP), 0x0180);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
        assert_eq!(cpu.ip, 0x0105);
    }

    #[test]
    fn a_shift_takes_its_count_from_an_immediate() {
        // SHL AL, 3 (C0 E0 03), then SAR BX, 4 (C1 FB 04).
        let (mut cpu, mut mem) = machine_186_with(&[0xC0, 0xE0, 0x03, 0xC1, 0xFB, 0x04]);
        cpu.regs.set16(Reg16::AX, 0x1211);
        cpu.regs.set16(Reg16::BX, 0x8010);
        cpu.regs.set16(Reg16::CX, 0x00FF);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x1288);
        assert_eq!(cpu.ip, 0x0103);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0xF801);
        assert_eq!(cpu.ip, 0x0106);
        // CL has nothing to do with it.
        assert_eq!(cpu.regs.get16(Reg16::CX), 0x00FF);
    }

    #[test]
    fn a_shift_reads_its_count_after_the_displacement() {
        // ROL BYTE [BX+10h], 4 (C0 47 10 04).
        let (mut cpu, mut mem) = machine_186_with(&[0xC0, 0x47, 0x10, 0x04]);
        cpu.regs.set16(Reg16::BX, 0x0200);
        mem.write_u8(0x20210, 0x1F);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u8(0x20210), 0xF1);
        assert_eq!(cpu.ip, 0x0104);
    }

    #[test]
    fn an_immediate_shift_count_is_cut_to_five_bits() {
        // SHR AX, 21h (C1 E8 21) shifts by one. SHR AX, 20h (C1 E8 20)
        // shifts by none, and leaves the flags alone.
        let (mut cpu, mut mem) = machine_186_with(&[0xC1, 0xE8, 0x21, 0xC1, 0xE8, 0x20]);
        cpu.regs.set16(Reg16::AX, 0x0101);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0080);
        assert!(cpu.flags.contains(Flags::CF));

        let flags = cpu.flags;
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0080);
        assert_eq!(cpu.flags, flags);
    }

    #[test]
    fn ins_stores_what_the_port_in_dx_reads_at_es_di() {
        // INSB (6C), then INSW (6D).
        let (mut cpu, mut mem) = machine_186_with(&[0x6C, 0x6D]);
        let mut bus = RecordingBus::reading(0x5A);
        cpu.regs.set16(Reg16::DX, 0x03F8);
        cpu.regs.set16(Reg16::DI, 0x0020);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(mem.read_u8(0x30020), 0x5A);
        assert_eq!(mem.read_u8(0x30021), 0x00);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0021);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(mem.read_u16(0x30021), 0x5A5A);
        assert_eq!(cpu.regs.get16(Reg16::DI), 0x0023);

        assert_eq!(bus.reads, [0x03F8, 0x03F8, 0x03F9]);
        assert!(bus.writes.is_empty());
        assert_eq!(cpu.ip, 0x0102);
    }

    #[test]
    fn outs_writes_what_is_at_ds_si_to_the_port_in_dx() {
        // OUTSB (6E), then OUTSW (6F).
        let (mut cpu, mut mem) = machine_186_with(&[0x6E, 0x6F]);
        let mut bus = RecordingBus::reading(0xFF);
        cpu.regs.set16(Reg16::DX, 0x03F8);
        cpu.regs.set16(Reg16::SI, 0x0010);
        mem.load(0x20010, &[0x11, 0x22, 0x33]);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));

        assert_eq!(bus.writes, [(0x03F8, 0x11), (0x03F8, 0x22), (0x03F9, 0x33)]);
        assert!(bus.reads.is_empty());
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x0013);
    }

    #[test]
    fn outs_honors_a_segment_override_and_the_direction_flag() {
        // ES: OUTSB (26 6E) with the direction flag set.
        let (mut cpu, mut mem) = machine_186_with(&[0x26, 0x6E]);
        let mut bus = RecordingBus::reading(0xFF);
        cpu.regs.set16(Reg16::DX, 0x0080);
        cpu.regs.set16(Reg16::SI, 0x0010);
        cpu.flags = Flags::DF;
        mem.write_u8(0x20010, 0x11);
        mem.write_u8(0x30010, 0x22);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(bus.writes, [(0x0080, 0x22)]);
        assert_eq!(cpu.regs.get16(Reg16::SI), 0x000F);
    }

    #[test]
    fn rep_repeats_ins_and_outs_until_cx_is_zero() {
        // REP OUTSB (F3 6E), then REP INSB (F3 6C).
        let (mut cpu, mut mem) = machine_186_with(&[0xF3, 0x6E, 0xF3, 0x6C]);
        let mut bus = RecordingBus::reading(0x77);
        cpu.regs.set16(Reg16::DX, 0x0080);
        cpu.regs.set16(Reg16::SI, 0x0010);
        cpu.regs.set16(Reg16::DI, 0x0020);
        cpu.regs.set16(Reg16::CX, 3);
        mem.load(0x20010, &[0x11, 0x22, 0x33, 0x44]);

        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(bus.writes, [(0x0080, 0x11), (0x0080, 0x22), (0x0080, 0x33)]);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
        assert_eq!(cpu.ip, 0x0102);

        cpu.regs.set16(Reg16::CX, 2);
        assert_eq!(cpu.step_instruction(&mut mem, &mut bus), Ok(()));
        assert_eq!(bus.reads, [0x0080, 0x0080]);
        assert_eq!(mem.read_u16(0x30020), 0x7777);
        assert_eq!(mem.read_u8(0x30022), 0x00);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
    }

    #[test]
    fn an_unimplemented_opcode_leaves_the_processor_untouched() {
        let (mut cpu, mut mem) = unimplemented_machine_with(&[0x0F]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0x0F))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn a_long_run_of_prefixes_still_reaches_its_instruction() {
        // A code segment of nothing but segment overrides, with a single
        // NOP as its very last byte to be reached.
        let (mut cpu, mut mem) = machine_with(&[]);
        mem.load(0x10000, &vec![0x2E; 0x1_0000]);
        mem.write_u8(0x100FF, 0x90);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        // IP went all the way around and stopped just past the NOP.
        assert_eq!(cpu.ip, 0x0100);
    }

    #[test]
    fn a_code_segment_of_nothing_but_prefixes_is_reported() {
        let (mut cpu, mut mem) = machine_with(&[]);
        mem.load(0x10000, &vec![0xF3; 0x1_0000]);
        let before = cpu.clone();

        assert_eq!(cpu.step(&mut mem), Err(StepError::EndlessPrefixes));
        assert_eq!(cpu, before);
    }

    #[test]
    fn the_error_describes_endless_prefixes() {
        let message = StepError::EndlessPrefixes.to_string();
        assert_eq!(message, "the code segment holds nothing but prefixes");
    }

    #[test]
    fn the_error_names_the_opcode() {
        let message = StepError::UnimplementedOpcode(0x0F).to_string();
        assert_eq!(message, "opcode 0F is not implemented");
    }
}
