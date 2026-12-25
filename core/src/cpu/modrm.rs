//! The ModR/M byte: how an instruction names its operands.
//!
//! Most instructions with two operands follow the opcode with a byte that
//! says what the operands are. The layout and the table of addressing forms
//! come from the instruction format section of Intel's iAPX 86/88, 186/188
//! User's Manual.
//!
//! The byte has three fields:
//!
//! ```text
//!   7 6   5 4 3   2 1 0
//!   mod    reg     r/m
//! ```
//!
//! `reg` names a register, or selects among instructions that share an
//! opcode. `mod` and `r/m` together name the other operand, which is either
//! a second register or a location in memory.

use super::{Cpu, Reg8, Reg16, SegReg};
use crate::memory::Memory;

/// Whether an instruction works on bytes or on words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Width {
    Byte,
    Word,
}

impl Width {
    /// The width chosen by bit 0 of an opcode: clear for bytes, set for
    /// words. Most opcodes that come in both sizes are paired this way.
    pub(super) fn from_opcode(opcode: u8) -> Self {
        if opcode & 1 == 0 {
            Self::Byte
        } else {
            Self::Word
        }
    }

    /// How many bits a value of this width has.
    pub(super) fn bits(self) -> u32 {
        match self {
            Self::Byte => 8,
            Self::Word => 16,
        }
    }

    /// A mask that keeps the bits a value of this width has.
    pub(super) fn mask(self) -> u32 {
        match self {
            Self::Byte => 0xFF,
            Self::Word => 0xFFFF,
        }
    }

    /// The top bit of a value of this width, which is its sign.
    pub(super) fn sign_bit(self) -> u32 {
        match self {
            Self::Byte => 0x80,
            Self::Word => 0x8000,
        }
    }
}

/// The operand named by the `mod` and `r/m` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Operand {
    /// A register, by its encoding. Whether that means an 8-bit or a 16-bit
    /// register depends on the instruction.
    Register(u8),
    /// A location in memory.
    Memory { segment: SegReg, offset: u16 },
}

/// A decoded ModR/M byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ModRm {
    /// The `reg` field.
    pub reg: u8,
    /// The operand named by `mod` and `r/m`.
    pub operand: Operand,
}

impl Cpu {
    /// Reads a ModR/M byte and any displacement that follows it.
    ///
    /// A memory operand uses the segment override if the instruction had
    /// one. Otherwise it uses SS when the address is formed from BP, and DS
    /// in every other case.
    pub(super) fn fetch_modrm(&mut self, mem: &Memory, segment_override: Option<SegReg>) -> ModRm {
        let byte = self.fetch_u8(mem);
        let mode = byte >> 6;
        let reg = (byte >> 3) & 7;
        let rm = byte & 7;

        if mode == 3 {
            return ModRm {
                reg,
                operand: Operand::Register(rm),
            };
        }

        let bx = self.regs.get16(Reg16::BX);
        let bp = self.regs.get16(Reg16::BP);
        let si = self.regs.get16(Reg16::SI);
        let di = self.regs.get16(Reg16::DI);

        // With mod 00, r/m 110 is not [BP]. It is a bare 16-bit address.
        let direct = mode == 0 && rm == 6;

        let (base, default_segment) = match rm {
            0 => (bx.wrapping_add(si), SegReg::DS),
            1 => (bx.wrapping_add(di), SegReg::DS),
            2 => (bp.wrapping_add(si), SegReg::SS),
            3 => (bp.wrapping_add(di), SegReg::SS),
            4 => (si, SegReg::DS),
            5 => (di, SegReg::DS),
            6 if direct => (0, SegReg::DS),
            6 => (bp, SegReg::SS),
            _ => (bx, SegReg::DS),
        };

        let displacement = match mode {
            0 if direct => self.fetch_u16(mem),
            0 => 0,
            // One byte, sign-extended.
            1 => self.fetch_u8(mem) as i8 as u16,
            _ => self.fetch_u16(mem),
        };

        ModRm {
            reg,
            operand: Operand::Memory {
                segment: segment_override.unwrap_or(default_segment),
                // The sum wraps at 16 bits; it never reaches into the segment.
                offset: base.wrapping_add(displacement),
            },
        }
    }

    /// Reads a register of the given width, by its encoding.
    ///
    /// A byte comes back in the low half of the word.
    pub(super) fn reg(&self, width: Width, encoding: u8) -> u16 {
        match width {
            Width::Byte => u16::from(self.regs.get8(Reg8::from_encoding(encoding))),
            Width::Word => self.regs.get16(Reg16::from_encoding(encoding)),
        }
    }

    /// Writes a register of the given width, by its encoding.
    ///
    /// For a byte register, only the low half of `value` is used.
    pub(super) fn set_reg(&mut self, width: Width, encoding: u8, value: u16) {
        match width {
            Width::Byte => self.regs.set8(Reg8::from_encoding(encoding), value as u8),
            Width::Word => self.regs.set16(Reg16::from_encoding(encoding), value),
        }
    }

    /// Reads an operand of the given width.
    pub(super) fn read_operand(&self, mem: &Memory, width: Width, operand: Operand) -> u16 {
        match width {
            Width::Byte => u16::from(self.read_operand8(mem, operand)),
            Width::Word => self.read_operand16(mem, operand),
        }
    }

    /// Writes an operand of the given width.
    pub(super) fn write_operand(
        &mut self,
        mem: &mut Memory,
        width: Width,
        operand: Operand,
        value: u16,
    ) {
        match width {
            Width::Byte => self.write_operand8(mem, operand, value as u8),
            Width::Word => self.write_operand16(mem, operand, value),
        }
    }

    /// Reads an operand as a byte.
    pub(super) fn read_operand8(&self, mem: &Memory, operand: Operand) -> u8 {
        match operand {
            Operand::Register(encoding) => self.regs.get8(Reg8::from_encoding(encoding)),
            Operand::Memory { segment, offset } => self.read_mem8(mem, segment, offset),
        }
    }

    /// Reads an operand as a word.
    pub(super) fn read_operand16(&self, mem: &Memory, operand: Operand) -> u16 {
        match operand {
            Operand::Register(encoding) => self.regs.get16(Reg16::from_encoding(encoding)),
            Operand::Memory { segment, offset } => self.read_mem16(mem, segment, offset),
        }
    }

    /// Writes a byte to an operand.
    pub(super) fn write_operand8(&mut self, mem: &mut Memory, operand: Operand, value: u8) {
        match operand {
            Operand::Register(encoding) => self.regs.set8(Reg8::from_encoding(encoding), value),
            Operand::Memory { segment, offset } => self.write_mem8(mem, segment, offset, value),
        }
    }

    /// Writes a word to an operand.
    pub(super) fn write_operand16(&mut self, mem: &mut Memory, operand: Operand, value: u16) {
        match operand {
            Operand::Register(encoding) => self.regs.set16(Reg16::from_encoding(encoding), value),
            Operand::Memory { segment, offset } => self.write_mem16(mem, segment, offset, value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// Decodes `bytes` as a ModR/M byte plus displacement, with the index
    /// and base registers set to recognizable values. Returns the result and
    /// how many bytes were consumed.
    fn decode(bytes: &[u8], segment_override: Option<SegReg>) -> (ModRm, u16) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set_seg(SegReg::CS, 0x1000);
        cpu.ip = 0;
        cpu.regs.set16(Reg16::BX, 0x1000);
        cpu.regs.set16(Reg16::BP, 0x2000);
        cpu.regs.set16(Reg16::SI, 0x0030);
        cpu.regs.set16(Reg16::DI, 0x0004);

        let mut mem = Memory::new();
        mem.load(0x10000, bytes);

        let modrm = cpu.fetch_modrm(&mem, segment_override);
        (modrm, cpu.ip)
    }

    fn memory(segment: SegReg, offset: u16) -> Operand {
        Operand::Memory { segment, offset }
    }

    #[test]
    fn bit_zero_of_an_opcode_chooses_the_width() {
        assert_eq!(Width::from_opcode(0x00), Width::Byte);
        assert_eq!(Width::from_opcode(0x01), Width::Word);
        assert_eq!(Width::from_opcode(0x3C), Width::Byte);
        assert_eq!(Width::from_opcode(0x3D), Width::Word);
    }

    #[test]
    fn registers_are_read_and_written_at_either_width() {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set16(Reg16::BX, 0x1234);

        // Encoding 3 is BL as a byte and BX as a word.
        assert_eq!(cpu.reg(Width::Byte, 3), 0x0034);
        assert_eq!(cpu.reg(Width::Word, 3), 0x1234);

        // A byte write uses only the low half of the value given.
        cpu.set_reg(Width::Byte, 3, 0xFF56);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x1256);

        cpu.set_reg(Width::Word, 3, 0xABCD);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0xABCD);
    }

    #[test]
    fn the_three_fields_are_split_out() {
        // mod 11, reg 101, r/m 010.
        let (modrm, length) = decode(&[0b11_101_010], None);
        assert_eq!(modrm.reg, 5);
        assert_eq!(modrm.operand, Operand::Register(2));
        assert_eq!(length, 1);
    }

    #[test]
    fn each_addressing_form_without_a_displacement() {
        let expected = [
            memory(SegReg::DS, 0x1030), // [BX+SI]
            memory(SegReg::DS, 0x1004), // [BX+DI]
            memory(SegReg::SS, 0x2030), // [BP+SI]
            memory(SegReg::SS, 0x2004), // [BP+DI]
            memory(SegReg::DS, 0x0030), // [SI]
            memory(SegReg::DS, 0x0004), // [DI]
            memory(SegReg::DS, 0x5678), // [0x5678], not [BP]
            memory(SegReg::DS, 0x1000), // [BX]
        ];

        for (rm, expected) in expected.into_iter().enumerate() {
            let (modrm, length) = decode(&[rm as u8, 0x78, 0x56], None);
            assert_eq!(modrm.operand, expected, "r/m {rm}");
            assert_eq!(length, if rm == 6 { 3 } else { 1 }, "r/m {rm}");
        }
    }

    #[test]
    fn each_addressing_form_with_a_byte_displacement() {
        let expected = [
            memory(SegReg::DS, 0x1040), // [BX+SI+0x10]
            memory(SegReg::DS, 0x1014), // [BX+DI+0x10]
            memory(SegReg::SS, 0x2040), // [BP+SI+0x10]
            memory(SegReg::SS, 0x2014), // [BP+DI+0x10]
            memory(SegReg::DS, 0x0040), // [SI+0x10]
            memory(SegReg::DS, 0x0014), // [DI+0x10]
            memory(SegReg::SS, 0x2010), // [BP+0x10]
            memory(SegReg::DS, 0x1010), // [BX+0x10]
        ];

        for (rm, expected) in expected.into_iter().enumerate() {
            let (modrm, length) = decode(&[0b01_000_000 | rm as u8, 0x10], None);
            assert_eq!(modrm.operand, expected, "r/m {rm}");
            assert_eq!(length, 2, "r/m {rm}");
        }
    }

    #[test]
    fn each_addressing_form_with_a_word_displacement() {
        let expected = [
            memory(SegReg::DS, 0x2264), // [BX+SI+0x1234]
            memory(SegReg::DS, 0x2238), // [BX+DI+0x1234]
            memory(SegReg::SS, 0x3264), // [BP+SI+0x1234]
            memory(SegReg::SS, 0x3238), // [BP+DI+0x1234]
            memory(SegReg::DS, 0x1264), // [SI+0x1234]
            memory(SegReg::DS, 0x1238), // [DI+0x1234]
            memory(SegReg::SS, 0x3234), // [BP+0x1234]
            memory(SegReg::DS, 0x2234), // [BX+0x1234]
        ];

        for (rm, expected) in expected.into_iter().enumerate() {
            let (modrm, length) = decode(&[0b10_000_000 | rm as u8, 0x34, 0x12], None);
            assert_eq!(modrm.operand, expected, "r/m {rm}");
            assert_eq!(length, 3, "r/m {rm}");
        }
    }

    #[test]
    fn a_byte_displacement_is_sign_extended() {
        // [BX-2].
        let (modrm, _) = decode(&[0b01_000_111, 0xFE], None);
        assert_eq!(modrm.operand, memory(SegReg::DS, 0x0FFE));
    }

    #[test]
    fn the_offset_wraps_at_sixteen_bits() {
        // [BX+0xF800] with BX = 0x1000.
        let (modrm, _) = decode(&[0b10_000_111, 0x00, 0xF8], None);
        assert_eq!(modrm.operand, memory(SegReg::DS, 0x0800));
    }

    #[test]
    fn an_override_replaces_either_default_segment() {
        // [BX], which defaults to DS.
        let (modrm, _) = decode(&[0b00_000_111], Some(SegReg::ES));
        assert_eq!(modrm.operand, memory(SegReg::ES, 0x1000));

        // [BP+0], which defaults to SS.
        let (modrm, _) = decode(&[0b01_000_110, 0x00], Some(SegReg::CS));
        assert_eq!(modrm.operand, memory(SegReg::CS, 0x2000));
    }

    #[test]
    fn a_register_operand_ignores_any_override() {
        let (modrm, _) = decode(&[0b11_000_011], Some(SegReg::ES));
        assert_eq!(modrm.operand, Operand::Register(3));
    }
}
