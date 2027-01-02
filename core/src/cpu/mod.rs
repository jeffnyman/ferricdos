//! The processor.
//!
//! The reset state comes from the description of the RESET signal in
//! Intel's iAPX 86/88, 186/188 User's Manual.

use std::cell::Cell;

mod adjust;
mod alu;
mod control;
mod exec;
pub mod flags;
#[cfg(test)]
mod intel80286;
mod interrupt;
mod modrm;
mod muldiv;
pub mod registers;
mod shift;
mod stack;
mod string;
mod system;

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
    /// The Intel 80286, as in the IBM PC AT, in real mode. It reaches
    /// sixteen megabytes of memory and stops an instruction that goes
    /// wrong with an exception.
    Intel80286,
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
    /// Whether a non-maskable interrupt is waiting to be accepted.
    nmi_request: bool,
    /// Whether the instruction that just ran keeps interrupts out until
    /// the next one has run too.
    hold_off: bool,
    /// The low four bits of the 80286's machine status word.
    status: u16,
    /// The 80286's global descriptor table register.
    descriptors: system::Table,
    /// The 80286's interrupt table register.
    interrupts: system::Table,
    /// Notes on the instruction being executed.
    work: Work,
}

/// What the processor keeps track of while it executes one
/// instruction. None of it means anything once the instruction is
/// over, so it is no part of the processor's state, and two processors
/// are the same whatever is here.
#[derive(Debug, Clone)]
struct Work {
    /// The registers and flags to go back to if the instruction runs
    /// into an exception. See [`Cpu::settle`].
    undo: (Registers, Flags),
    /// How many bytes of the instruction have been read so far.
    fetched: u16,
    /// The exception the instruction has run into, on a processor
    /// that has them. See [`Cpu::fault`].
    fault: Cell<Option<u8>>,
}

impl PartialEq for Work {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Work {}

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
            nmi_request: false,
            hold_off: false,
            status: 0,
            descriptors: system::Table::UNSET,
            interrupts: system::Table::REAL_MODE_INTERRUPTS,
            work: Work {
                undo: (Registers::default(), Flags::empty()),
                fetched: 0,
                fault: Cell::new(None),
            },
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
        self.nmi_request = false;
        self.hold_off = false;
        self.status = 0;
        self.descriptors = system::Table::UNSET;
        self.interrupts = system::Table::REAL_MODE_INTERRUPTS;
        self.work.undo = (self.regs, self.flags);
        self.work.fetched = 0;
        self.work.fault.set(None);
    }

    /// Whether this processor stops an instruction that cannot be
    /// carried out and raises an exception that points back at it. The
    /// 80286 was the first that did.
    pub(crate) fn has_exceptions(&self) -> bool {
        self.model == CpuModel::Intel80286
    }

    /// The flags as a program sees them, as `PUSHF` would store them.
    ///
    /// The four bits above the overflow flag mean nothing on an 8088
    /// and read as ones. The 80286 gave three of them meanings that
    /// only matter in protected mode, and in real mode all four read
    /// as zeros. Telling the two processors apart by those bits is
    /// the method Intel's application note AP-485 gives.
    pub fn flags_image(&self) -> u16 {
        match self.model {
            CpuModel::Intel8088 | CpuModel::Intel80186 => self.flags.image(),
            CpuModel::Intel80286 => self.flags.image() & 0x0FFF,
        }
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
