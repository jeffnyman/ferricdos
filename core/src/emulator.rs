//! The emulator: one complete machine.

use crate::cpu::{Cpu, CpuModel, StepError};
use crate::io::Ports;
use crate::memory::Memory;

/// How to build an [`Emulator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    /// Which processor the machine has.
    pub cpu_model: CpuModel,
}

/// One emulated machine.
///
/// Everything the machine consists of lives inside this struct. Nothing is
/// global, so any number of emulators can exist side by side without
/// affecting one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emulator {
    cpu: Cpu,
    mem: Memory,
    ports: Ports,
}

impl Emulator {
    /// Builds a machine with its processor reset and its memory zeroed.
    pub fn new(config: Config) -> Self {
        Self {
            cpu: Cpu::new(config.cpu_model),
            mem: Memory::new(),
            ports: Ports::new(),
        }
    }

    /// Resets the processor, as the reset button on a PC would.
    ///
    /// Memory keeps its contents, as it does on real hardware.
    pub fn reset(&mut self) {
        self.cpu.reset();
    }

    /// Executes one instruction.
    ///
    /// If the processor accepts an interrupt request instead, entering the
    /// interrupt routine is the whole step. If the processor is halted and
    /// no interrupt wakes it, nothing happens.
    ///
    /// If the instruction is one the interpreter does not handle yet, this
    /// returns an error and leaves the machine exactly as it was.
    pub fn step_instruction(&mut self) -> Result<(), StepError> {
        self.cpu.step_instruction(&mut self.mem, &mut self.ports)
    }

    /// The processor.
    pub fn cpu(&self) -> &Cpu {
        &self.cpu
    }

    /// The processor, for changing its state.
    pub fn cpu_mut(&mut self) -> &mut Cpu {
        &mut self.cpu
    }

    /// The machine's memory.
    pub fn mem(&self) -> &Memory {
        &self.mem
    }

    /// The machine's memory, for changing its contents.
    pub fn mem_mut(&mut self) -> &mut Memory {
        &mut self.mem
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{Flags, Reg16, SegReg};

    #[test]
    fn a_new_machine_is_reset_with_empty_memory() {
        let emu = Emulator::new(Config::default());
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0xFFFF);
        assert_eq!(emu.cpu().ip, 0);
        assert_eq!(emu.mem().read_u8(0xFFFF0), 0);
    }

    #[test]
    fn the_configured_processor_model_is_used() {
        let emu = Emulator::new(Config {
            cpu_model: CpuModel::Intel80186,
        });
        assert_eq!(emu.cpu().model(), CpuModel::Intel80186);
    }

    #[test]
    fn reset_restores_the_processor_but_keeps_memory() {
        let mut emu = Emulator::new(Config::default());
        emu.cpu_mut().regs.set16(Reg16::AX, 0x1234);
        emu.cpu_mut().ip = 0x0100;
        emu.mem_mut().write_u8(0x00500, 0x99);

        emu.reset();

        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 0);
        assert_eq!(emu.cpu().ip, 0);
        assert_eq!(emu.mem().read_u8(0x00500), 0x99);
    }

    #[test]
    fn stepping_executes_the_instruction_at_the_instruction_pointer() {
        let mut emu = Emulator::new(Config::default());
        // The processor resets to FFFF:0000, which is address FFFF0.
        emu.mem_mut().write_u8(0xFFFF0, 0x90);

        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().ip, 1);
    }

    #[test]
    fn an_interrupt_request_reaches_the_processor() {
        let mut emu = Emulator::new(Config::default());
        // Interrupt 8 leads to 2000:0010.
        emu.mem_mut().write_u16(0x00020, 0x0010);
        emu.mem_mut().write_u16(0x00022, 0x2000);
        emu.cpu_mut().flags = Flags::IF;
        emu.cpu_mut().request_interrupt(0x08);

        assert_eq!(emu.step_instruction(), Ok(()));
        assert_eq!(emu.cpu().regs.seg(SegReg::CS), 0x2000);
        assert_eq!(emu.cpu().ip, 0x0010);
    }

    #[test]
    fn the_processor_reaches_the_ports_through_the_machine() {
        let mut emu = Emulator::new(Config::default());
        // IN AL, 60h (E4 60) at the reset address.
        emu.mem_mut().write_u8(0xFFFF0, 0xE4);
        emu.mem_mut().write_u8(0xFFFF1, 0x60);
        emu.cpu_mut().regs.set16(Reg16::AX, 0x1200);

        assert_eq!(emu.step_instruction(), Ok(()));
        // Nothing is plugged in, so the port reads as all ones.
        assert_eq!(emu.cpu().regs.get16(Reg16::AX), 0x12FF);
    }

    #[test]
    fn two_machines_do_not_share_state() {
        let mut first = Emulator::new(Config::default());
        let second = Emulator::new(Config::default());

        first.cpu_mut().regs.set16(Reg16::BX, 0xFFFF);
        first.mem_mut().write_u8(0x00010, 0x42);

        assert_eq!(second.cpu().regs.get16(Reg16::BX), 0);
        assert_eq!(second.mem().read_u8(0x00010), 0);
    }
}
