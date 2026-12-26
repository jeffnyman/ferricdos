//! The processor.
//!
//! The reset state comes from the description of the RESET signal in
//! Intel's iAPX 86/88, 186/188 User's Manual.

mod adjust;
mod alu;
mod control;
mod exec;
pub mod flags;
mod interrupt;
mod modrm;
mod muldiv;
pub mod registers;
mod shift;
mod stack;
mod string;

pub use exec::StepError;
pub use flags::Flags;
pub use registers::{Reg8, Reg16, Registers, SegReg};

/// Which processor is being emulated.
///
/// The 8088 and the 80186 give different meanings to some opcodes and
/// differ in a few details, such as how shift counts are treated, so the
/// interpreter needs to know which one it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuModel {
    /// The Intel 8088, as in the original IBM PC.
    #[default]
    Intel8088,
    /// The Intel 80186, which adds instructions such as `PUSHA` and `ENTER`.
    Intel80186,
}

/// The state of the processor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cpu {
    /// The general and segment registers.
    pub regs: Registers,
    /// The instruction pointer, an offset into the code segment.
    pub ip: u16,
    /// The flags.
    pub flags: Flags,
    model: CpuModel,
    halted: bool,
    /// The number of a maskable interrupt waiting to be accepted.
    interrupt_request: Option<u8>,
    /// Whether a non-maskable interrupt is waiting to be accepted.
    nmi_request: bool,
    /// Whether the instruction that just ran keeps interrupts out until
    /// the next one has run too.
    hold_off: bool,
}

impl Cpu {
    /// Segment the processor starts executing in after a reset.
    const RESET_CS: u16 = 0xFFFF;

    /// Creates a processor in its reset state.
    pub fn new(model: CpuModel) -> Self {
        let mut cpu = Self {
            regs: Registers::default(),
            ip: 0,
            flags: Flags::empty(),
            model,
            halted: false,
            interrupt_request: None,
            nmi_request: false,
            hold_off: false,
        };
        cpu.reset();
        cpu
    }

    /// Puts the processor back in the state the RESET signal leaves it in.
    ///
    /// Execution resumes at `FFFF:0000`, sixteen bytes below the top of the
    /// first megabyte, with the flags and the other segment registers
    /// cleared. Real hardware leaves the general registers undefined; they
    /// are cleared here so that a reset always gives the same state.
    pub fn reset(&mut self) {
        self.regs = Registers::default();
        self.regs.set_seg(SegReg::CS, Self::RESET_CS);
        self.ip = 0;
        self.flags = Flags::empty();
        self.halted = false;
        self.interrupt_request = None;
        self.nmi_request = false;
        self.hold_off = false;
    }

    /// Which processor this is.
    pub fn model(&self) -> CpuModel {
        self.model
    }

    /// Whether the processor has stopped and is waiting for an interrupt.
    pub fn is_halted(&self) -> bool {
        self.halted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_processor_starts_at_the_reset_vector() {
        let cpu = Cpu::new(CpuModel::Intel8088);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xFFFF);
        assert_eq!(cpu.ip, 0);
        assert_eq!(cpu.flags.image(), 0xF002);
        assert_eq!(cpu.regs.seg(SegReg::DS), 0);
        assert_eq!(cpu.regs.seg(SegReg::ES), 0);
        assert_eq!(cpu.regs.seg(SegReg::SS), 0);
        assert!(!cpu.is_halted());
    }

    #[test]
    fn reset_discards_whatever_the_processor_was_doing() {
        let mut cpu = Cpu::new(CpuModel::Intel80186);
        cpu.regs.set16(Reg16::AX, 0x1234);
        cpu.regs.set_seg(SegReg::DS, 0x4000);
        cpu.ip = 0x0100;
        cpu.flags = Flags::CF | Flags::IF;
        cpu.halted = true;
        cpu.request_interrupt(0x08);
        cpu.request_nmi();
        cpu.hold_off = true;

        cpu.reset();

        assert_eq!(cpu, Cpu::new(CpuModel::Intel80186));
    }

    #[test]
    fn reset_keeps_the_processor_model() {
        let mut cpu = Cpu::new(CpuModel::Intel80186);
        cpu.reset();
        assert_eq!(cpu.model(), CpuModel::Intel80186);
    }
}
