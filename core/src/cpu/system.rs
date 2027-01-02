//! The 80286's system instructions, as far as real mode has them.
//!
//! The 80286 brought protected mode, and with it a set of registers
//! that describe the machine to the processor and instructions to load
//! and store them. They all begin with the byte `0F`, which was
//! `POP CS` on the 8088. A real-mode program has little use for them,
//! but they work there, because a program has to set the tables up
//! before it can switch modes. Some programs also use them to find out
//! what processor they are running on.
//!
//! This follows the instruction descriptions and the chapter on real
//! address mode in Intel's iAPX 286 Programmer's Reference Manual.
//! None of it is covered by the tests recorded from a real 80286, so
//! the unit tests below are all that check it.
//!
//! Protected mode itself is not here. Setting the bit that enters it
//! stops the processor with [`StepError::ProtectedMode`].

use super::exec::StepError;
use super::interrupt;
use super::modrm::Operand;
use super::{Cpu, SegReg};
use crate::memory::Memory;

/// The bits of the machine status word.
pub(super) mod status {
    /// Protection enable: the processor is in protected mode.
    pub const PROTECTION: u16 = 1 << 0;
    /// Monitor coprocessor: `WAIT` minds the task-switched bit.
    pub const MONITOR: u16 = 1 << 1;
    /// Emulate coprocessor: an `ESC` instruction raises an exception,
    /// so that software can do the coprocessor's work.
    pub const EMULATE: u16 = 1 << 2;
    /// Task switched. Only ever set by the processor in protected
    /// mode, but a program can set and clear it in real mode.
    pub const TASK_SWITCHED: u16 = 1 << 3;
    /// The bits that exist. The other twelve always read as ones.
    pub const ALL: u16 = 0x000F;
}

/// Where one of the processor's tables is and how long it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Table {
    /// The address of the table's first byte, in 24 bits.
    pub base: u32,
    /// The offset of the table's last byte.
    pub limit: u16,
}

impl Table {
    /// The interrupt table as the RESET signal leaves it: 256 real-mode
    /// vectors at address zero.
    pub(super) const REAL_MODE_INTERRUPTS: Self = Self {
        base: 0,
        limit: 0x03FF,
    };

    /// A table nothing has been said about. Intel leaves the
    /// descriptor table register undefined after a reset.
    pub(super) const UNSET: Self = Self { base: 0, limit: 0 };
}

impl Cpu {
    /// Executes an instruction that starts with `0F`, on an 80286.
    ///
    /// The second byte picks a group or an instruction:
    ///
    /// - `00` is a group that deals in selectors, which mean nothing
    ///   outside protected mode. So do `02` (`LAR`) and `03` (`LSL`).
    ///   All of them are invalid in real mode.
    /// - `01` is the group that loads and stores the table registers
    ///   and the machine status word.
    /// - `06` is `CLTS`.
    /// - `05` is `LOADALL`, which Intel never documented. It is
    ///   refused.
    /// - Anything else is invalid.
    pub(super) fn system_instruction(
        &mut self,
        mem: &mut Memory,
        segment_override: Option<SegReg>,
    ) -> Result<(), StepError> {
        match self.fetch_u8(mem) {
            0x01 => self.table_instruction(mem, segment_override),
            0x05 => Err(StepError::UnimplementedOpcode(0x0F)),
            0x06 => {
                self.status &= !status::TASK_SWITCHED;
                Ok(())
            }
            _ => {
                self.fault(interrupt::INVALID_OPCODE);
                Ok(())
            }
        }
    }

    /// Executes a member of the `0F 01` group: `SGDT`, `SIDT`, `LGDT`,
    /// `LIDT`, `SMSW`, an empty slot, `LMSW` and another empty slot.
    ///
    /// The first four need six bytes of memory and are invalid with a
    /// register for an operand.
    fn table_instruction(
        &mut self,
        mem: &mut Memory,
        segment_override: Option<SegReg>,
    ) -> Result<(), StepError> {
        let modrm = self.fetch_modrm(mem, segment_override);
        match (modrm.reg, modrm.operand) {
            (0, Operand::Memory { segment, offset }) => {
                self.store_table(mem, segment, offset, self.descriptors);
            }
            (1, Operand::Memory { segment, offset }) => {
                self.store_table(mem, segment, offset, self.interrupts);
            }
            (2, Operand::Memory { segment, offset }) => {
                if let Some(table) = self.load_table(mem, segment, offset) {
                    self.descriptors = table;
                }
            }
            (3, Operand::Memory { segment, offset }) => {
                if let Some(table) = self.load_table(mem, segment, offset) {
                    self.interrupts = table;
                }
            }
            (4, operand) => self.write_operand16(mem, operand, self.machine_status()),
            (6, operand) => {
                let value = self.read_operand16(mem, operand);
                if self.faulted() {
                    return Ok(());
                }
                if value & status::PROTECTION != 0 {
                    return Err(StepError::ProtectedMode);
                }
                self.status = value & status::ALL;
            }
            _ => self.fault(interrupt::INVALID_OPCODE),
        }
        Ok(())
    }

    /// The machine status word as `SMSW` stores it. The twelve bits
    /// the 80286 has no use for read as ones.
    pub(super) fn machine_status(&self) -> u16 {
        self.status | !status::ALL
    }

    /// Whether the machine status word has one of its bits set.
    pub(super) fn status_has(&self, bit: u16) -> bool {
        self.status & bit != 0
    }

    /// Reads a table register's six bytes from memory: the limit, then
    /// the address. The address is 24 bits, and the sixth byte is
    /// ignored. Gives nothing if the read raised an exception.
    fn load_table(&self, mem: &Memory, segment: SegReg, offset: u16) -> Option<Table> {
        let limit = self.read_mem16(mem, segment, offset);
        let low = self.read_mem16(mem, segment, offset.wrapping_add(2));
        let high = self.read_mem8(mem, segment, offset.wrapping_add(4));
        (!self.faulted()).then_some(Table {
            base: u32::from(high) << 16 | u32::from(low),
            limit,
        })
    }

    /// Writes a table register's six bytes to memory.
    ///
    /// Intel calls the sixth byte undefined. Articles on telling
    /// processors apart say the 80286 stores `FF` there, and later
    /// processors the top of a 32-bit address, so that is what goes
    /// there. I have no recording of a real 80286 doing it.
    fn store_table(&self, mem: &mut Memory, segment: SegReg, offset: u16, table: Table) {
        // Look at all three words before writing any, so that an
        // exception leaves memory alone.
        for word in 0..3 {
            if self.runs_off_segment(offset.wrapping_add(word * 2)) {
                return;
            }
        }
        self.write_mem16(mem, segment, offset, table.limit);
        self.write_mem16(mem, segment, offset.wrapping_add(2), table.base as u16);
        self.write_mem8(
            mem,
            segment,
            offset.wrapping_add(4),
            (table.base >> 16) as u8,
        );
        self.write_mem8(mem, segment, offset.wrapping_add(5), 0xFF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuModel, Flags, Reg16};

    /// An 80286 about to execute `code` at `1000:0100`, with its stack
    /// at `2000:0100` and data at `3000:0000`.
    fn machine_with(code: &[u8]) -> (Cpu, Memory) {
        let mut cpu = Cpu::new(CpuModel::Intel80286);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.regs.set_seg(SegReg::SS, 0x2000);
        cpu.regs.set_seg(SegReg::DS, 0x3000);
        cpu.regs.set16(Reg16::SP, 0x0100);
        cpu.ip = 0x0100;
        let mut mem = Memory::new();
        mem.load(0x10100, code);
        (cpu, mem)
    }

    /// Points an interrupt vector at `F000:` plus the vector's number.
    fn point_vector(mem: &mut Memory, vector: u8) {
        mem.write_u16(u32::from(vector) * 4, u16::from(vector));
        mem.write_u16(u32::from(vector) * 4 + 2, 0xF000);
    }

    /// Checks that the processor raised an exception: that it is in
    /// the exception's routine, and that the return address on the
    /// stack is the instruction that caused it.
    fn assert_raised(cpu: &Cpu, mem: &Memory, vector: u8) {
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, u16::from(vector));
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x00FA);
        assert_eq!(mem.read_u16(0x200FA), 0x0100);
        assert_eq!(mem.read_u16(0x200FC), 0x1000);
    }

    #[test]
    fn the_status_word_reads_as_fff0_after_a_reset() {
        // SMSW AX.
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0xE0]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFF0);
        assert_eq!(cpu.ip, 0x0103);
    }

    #[test]
    fn the_status_word_can_be_stored_in_memory() {
        // SMSW [0010h].
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0x26, 0x10, 0x00]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x30010), 0xFFF0);
    }

    #[test]
    fn lmsw_loads_the_three_bits_below_protection() {
        // LMSW AX, then SMSW BX.
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0xF0, 0x0F, 0x01, 0xE3]);
        cpu.regs.set16(Reg16::AX, 0x123E);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::BX), 0xFFFE);
    }

    #[test]
    fn entering_protected_mode_stops_the_processor() {
        // LMSW AX with the protection bit set.
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0xF0]);
        cpu.regs.set16(Reg16::AX, 0x0001);
        let before = cpu.clone();

        assert_eq!(cpu.step(&mut mem), Err(StepError::ProtectedMode));
        assert_eq!(cpu, before);
    }

    #[test]
    fn clts_clears_the_task_switched_bit_and_nothing_else() {
        // LMSW AX, CLTS, SMSW BX.
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0xF0, 0x0F, 0x06, 0x0F, 0x01, 0xE3]);
        cpu.regs.set16(Reg16::AX, 0x000E);

        for _ in 0..3 {
            assert_eq!(cpu.step(&mut mem), Ok(()));
        }
        assert_eq!(cpu.regs.get16(Reg16::BX), 0xFFF6);
    }

    #[test]
    fn the_interrupt_table_starts_as_the_real_mode_vectors() {
        // SIDT [0010h].
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0x0E, 0x10, 0x00]);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(mem.read_u16(0x30010), 0x03FF);
        assert_eq!(mem.read_u16(0x30012), 0x0000);
        assert_eq!(mem.read_u8(0x30014), 0x00);
        assert_eq!(mem.read_u8(0x30015), 0xFF);
    }

    #[test]
    fn a_table_register_stores_what_was_loaded_into_it() {
        // LGDT [0010h], SGDT [0020h], LIDT [0010h], SIDT [0030h].
        let (mut cpu, mut mem) = machine_with(&[
            0x0F, 0x01, 0x16, 0x10, 0x00, 0x0F, 0x01, 0x06, 0x20, 0x00, 0x0F, 0x01, 0x1E, 0x10,
            0x00, 0x0F, 0x01, 0x0E, 0x30, 0x00,
        ]);
        // Limit 0027h, address 123456h, and a sixth byte to be ignored.
        mem.load(0x30010, &[0x27, 0x00, 0x56, 0x34, 0x12, 0x99]);

        for _ in 0..4 {
            assert_eq!(cpu.step(&mut mem), Ok(()));
        }
        for stored in [0x30020, 0x30030] {
            assert_eq!(mem.read_u16(stored), 0x0027);
            assert_eq!(mem.read_u16(stored + 2), 0x3456);
            assert_eq!(mem.read_u8(stored + 4), 0x12);
            assert_eq!(mem.read_u8(stored + 5), 0xFF);
        }
    }

    #[test]
    fn interrupts_are_found_through_the_interrupt_table_register() {
        // LIDT [0010h], INT 21h.
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0x1E, 0x10, 0x00, 0xCD, 0x21]);
        mem.load(0x30010, &[0xFF, 0x03, 0x00, 0x00, 0x04, 0x00]);
        // The vector in the moved table, at 040000h + 21h * 4.
        mem.write_u16(0x40084, 0x5678);
        mem.write_u16(0x40086, 0x9ABC);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x9ABC);
        assert_eq!(cpu.ip, 0x5678);
    }

    #[test]
    fn a_table_cannot_be_loaded_from_or_stored_in_a_register() {
        for reg in 0..4u8 {
            let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0xC0 | reg << 3]);
            point_vector(&mut mem, interrupt::INVALID_OPCODE);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_raised(&cpu, &mem, interrupt::INVALID_OPCODE);
        }
    }

    #[test]
    fn the_empty_slots_in_the_table_group_are_invalid() {
        for reg in [5u8, 7] {
            let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0xC0 | reg << 3]);
            point_vector(&mut mem, interrupt::INVALID_OPCODE);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            assert_raised(&cpu, &mem, interrupt::INVALID_OPCODE);
        }
    }

    #[test]
    fn instructions_that_deal_in_selectors_are_invalid_in_real_mode() {
        // SLDT AX, LAR AX,BX, LSL AX,BX, and ARPL AX,BX.
        for code in [
            &[0x0F, 0x00, 0xC0][..],
            &[0x0F, 0x02, 0xC3],
            &[0x0F, 0x03, 0xC3],
            &[0x63, 0xD8],
        ] {
            let (mut cpu, mut mem) = machine_with(code);
            point_vector(&mut mem, interrupt::INVALID_OPCODE);

            assert_eq!(cpu.step(&mut mem), Ok(()), "{code:02X?}");
            assert_raised(&cpu, &mem, interrupt::INVALID_OPCODE);
        }
    }

    #[test]
    fn a_table_that_runs_off_its_segment_is_not_stored() {
        // SGDT [FFFBh]: the third word would be at FFFFh.
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0x06, 0xFB, 0xFF]);
        point_vector(&mut mem, interrupt::GENERAL_PROTECTION);
        mem.write_u16(0x3FFFB, 0x1111);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_raised(&cpu, &mem, interrupt::GENERAL_PROTECTION);
        assert_eq!(mem.read_u16(0x3FFFB), 0x1111);
    }

    #[test]
    fn loadall_is_refused() {
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x05]);
        let before = cpu.clone();

        assert_eq!(
            cpu.step(&mut mem),
            Err(StepError::UnimplementedOpcode(0x0F))
        );
        assert_eq!(cpu, before);
    }

    #[test]
    fn a_coprocessor_instruction_raises_an_exception_when_one_is_to_be_emulated() {
        // LMSW AX with the emulate bit, then FLD1 (D9 E8).
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0x01, 0xF0, 0x90]);
        cpu.regs.set16(Reg16::AX, status::EMULATE);
        assert_eq!(cpu.step(&mut mem), Ok(()));

        cpu.ip = 0x0100;
        mem.load(0x10100, &[0xD9, 0xE8]);
        point_vector(&mut mem, interrupt::NO_COPROCESSOR);

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_raised(&cpu, &mem, interrupt::NO_COPROCESSOR);
    }

    #[test]
    fn wait_raises_an_exception_only_with_both_of_its_bits_set() {
        for (bits, raises) in [
            (0, false),
            (status::MONITOR, false),
            (status::TASK_SWITCHED, false),
            (status::MONITOR | status::TASK_SWITCHED, true),
        ] {
            let (mut cpu, mut mem) = machine_with(&[0x9B]);
            cpu.status = bits;
            point_vector(&mut mem, interrupt::NO_COPROCESSOR);

            assert_eq!(cpu.step(&mut mem), Ok(()));
            if raises {
                assert_raised(&cpu, &mem, interrupt::NO_COPROCESSOR);
            } else {
                assert_eq!(cpu.ip, 0x0101, "{bits:04X}");
            }
        }
    }

    #[test]
    fn an_exception_keeps_the_flags_it_found() {
        // An invalid instruction with every arithmetic flag set.
        let (mut cpu, mut mem) = machine_with(&[0x0F, 0xFF]);
        point_vector(&mut mem, interrupt::INVALID_OPCODE);
        cpu.flags = Flags::CF | Flags::ZF | Flags::IF;

        assert_eq!(cpu.step(&mut mem), Ok(()));
        assert_eq!(
            mem.read_u16(0x200FE),
            (Flags::CF | Flags::ZF | Flags::IF).image() & 0x0FFF
        );
        assert_eq!(cpu.flags, Flags::CF | Flags::ZF);
    }
}
