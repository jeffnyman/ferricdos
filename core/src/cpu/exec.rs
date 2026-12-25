//! Instruction execution.
//!
//! Opcode assignments follow the instruction set tables in Intel's
//! iAPX 86/88, 186/188 User's Manual.

use std::fmt;

use super::{Cpu, SegReg};
use crate::memory::{Memory, physical_address};

/// Why the processor could not execute an instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepError {
    /// The instruction starts with an opcode the interpreter does not
    /// handle yet. The processor is left exactly as it was.
    UnimplementedOpcode(u8),
}

impl fmt::Display for StepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnimplementedOpcode(opcode) => {
                write!(f, "opcode {opcode:02X} is not implemented")
            }
        }
    }
}

impl std::error::Error for StepError {}

impl Cpu {
    /// Executes the instruction at `CS:IP`.
    pub(crate) fn step(&mut self, mem: &mut Memory) -> Result<(), StepError> {
        let start_ip = self.ip;

        // Prefixes come first, in any number and any order. If more than one
        // segment override is given, the last one is the one that counts.
        let mut _segment_override = None;
        let opcode = loop {
            match self.fetch_u8(mem) {
                0x26 => _segment_override = Some(SegReg::ES),
                0x2E => _segment_override = Some(SegReg::CS),
                0x36 => _segment_override = Some(SegReg::SS),
                0x3E => _segment_override = Some(SegReg::DS),
                // LOCK holds the bus for the instruction that follows. With
                // nothing else on the bus to lock out, it has no effect.
                0xF0 => {}
                opcode => break opcode,
            }
        };

        match opcode {
            // NOP, which is really XCHG AX, AX.
            0x90 => Ok(()),
            _ => {
                self.ip = start_ip;
                Err(StepError::UnimplementedOpcode(opcode))
            }
        }
    }

    /// Reads the byte at `CS:IP` and moves `IP` past it.
    ///
    /// `IP` wraps within the code segment: after offset `FFFF` comes `0000`.
    fn fetch_u8(&mut self, mem: &Memory) -> u8 {
        let address = physical_address(self.regs.seg(SegReg::CS), self.ip);
        self.ip = self.ip.wrapping_add(1);
        mem.read_u8(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// A processor about to execute `code` at `1000:0100`.
    fn machine_with(code: &[u8]) -> (Cpu, Memory) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.ip = 0x0100;
        let mut mem = Memory::new();
        mem.load(0x10100, code);
        (cpu, mem)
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
        let (mut cpu, mut mem) = machine_with(&[0x2E, 0x36, 0xD6]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0xD6))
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

    #[test]
    fn an_unimplemented_opcode_leaves_the_processor_untouched() {
        // D6 is an undocumented opcode, so it will be among the last added.
        let (mut cpu, mut mem) = machine_with(&[0xD6]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0xD6))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn the_error_names_the_opcode() {
        let message = StepError::UnimplementedOpcode(0x0F).to_string();
        assert_eq!(message, "opcode 0F is not implemented");
    }
}
