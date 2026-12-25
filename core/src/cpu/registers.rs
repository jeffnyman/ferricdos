//! The general and segment registers of the 8086 family.
//!
//! The register numbering is the one the instruction encoding uses, taken
//! from the instruction format tables in Intel's iAPX 86/88, 186/188 User's
//! Manual. Keeping that order means a register field pulled out of an
//! instruction can index the register file directly.

/// A 16-bit general register, numbered as instructions encode it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reg16 {
    AX = 0,
    CX = 1,
    DX = 2,
    BX = 3,
    SP = 4,
    BP = 5,
    SI = 6,
    DI = 7,
}

impl Reg16 {
    /// The register a 3-bit instruction field selects. Higher bits are ignored.
    pub fn from_encoding(bits: u8) -> Self {
        match bits & 7 {
            0 => Self::AX,
            1 => Self::CX,
            2 => Self::DX,
            3 => Self::BX,
            4 => Self::SP,
            5 => Self::BP,
            6 => Self::SI,
            _ => Self::DI,
        }
    }
}

/// An 8-bit register: one half of AX, CX, DX, or BX.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reg8 {
    AL = 0,
    CL = 1,
    DL = 2,
    BL = 3,
    AH = 4,
    CH = 5,
    DH = 6,
    BH = 7,
}

impl Reg8 {
    /// The register a 3-bit instruction field selects. Higher bits are ignored.
    pub fn from_encoding(bits: u8) -> Self {
        match bits & 7 {
            0 => Self::AL,
            1 => Self::CL,
            2 => Self::DL,
            3 => Self::BL,
            4 => Self::AH,
            5 => Self::CH,
            6 => Self::DH,
            _ => Self::BH,
        }
    }

    /// The 16-bit register this one is half of.
    fn parent(self) -> usize {
        self as usize & 3
    }

    /// Whether this is the high half (AH, CH, DH, BH).
    fn is_high(self) -> bool {
        self as u8 & 4 != 0
    }
}

/// A segment register, numbered as instructions encode it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SegReg {
    ES = 0,
    CS = 1,
    SS = 2,
    DS = 3,
}

impl SegReg {
    /// The register a 2-bit instruction field selects. Higher bits are ignored.
    pub fn from_encoding(bits: u8) -> Self {
        match bits & 3 {
            0 => Self::ES,
            1 => Self::CS,
            2 => Self::SS,
            _ => Self::DS,
        }
    }
}

/// The eight general registers and four segment registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Registers {
    general: [u16; 8],
    segment: [u16; 4],
}

impl Registers {
    /// Reads a 16-bit general register.
    pub fn get16(&self, reg: Reg16) -> u16 {
        self.general[reg as usize]
    }

    /// Writes a 16-bit general register.
    pub fn set16(&mut self, reg: Reg16, value: u16) {
        self.general[reg as usize] = value;
    }

    /// Reads an 8-bit register.
    pub fn get8(&self, reg: Reg8) -> u8 {
        let [low, high] = self.general[reg.parent()].to_le_bytes();
        if reg.is_high() { high } else { low }
    }

    /// Writes an 8-bit register, leaving the other half of its parent alone.
    pub fn set8(&mut self, reg: Reg8, value: u8) {
        let parent = &mut self.general[reg.parent()];
        let [low, high] = parent.to_le_bytes();
        *parent = if reg.is_high() {
            u16::from_le_bytes([low, value])
        } else {
            u16::from_le_bytes([value, high])
        };
    }

    /// Reads a segment register.
    pub fn seg(&self, reg: SegReg) -> u16 {
        self.segment[reg as usize]
    }

    /// Writes a segment register.
    pub fn set_seg(&mut self, reg: SegReg, value: u16) {
        self.segment[reg as usize] = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_bit_registers_hold_what_was_written() {
        let mut regs = Registers::default();
        for n in 0..8u8 {
            regs.set16(Reg16::from_encoding(n), 0x1000 + u16::from(n));
        }
        for n in 0..8u8 {
            assert_eq!(regs.get16(Reg16::from_encoding(n)), 0x1000 + u16::from(n));
        }
    }

    #[test]
    fn byte_registers_are_halves_of_the_word_registers() {
        let mut regs = Registers::default();
        regs.set16(Reg16::AX, 0x1234);
        regs.set16(Reg16::CX, 0x5678);
        regs.set16(Reg16::DX, 0x9ABC);
        regs.set16(Reg16::BX, 0xDEF0);

        assert_eq!(regs.get8(Reg8::AL), 0x34);
        assert_eq!(regs.get8(Reg8::AH), 0x12);
        assert_eq!(regs.get8(Reg8::CL), 0x78);
        assert_eq!(regs.get8(Reg8::CH), 0x56);
        assert_eq!(regs.get8(Reg8::DL), 0xBC);
        assert_eq!(regs.get8(Reg8::DH), 0x9A);
        assert_eq!(regs.get8(Reg8::BL), 0xF0);
        assert_eq!(regs.get8(Reg8::BH), 0xDE);
    }

    #[test]
    fn writing_one_half_leaves_the_other_alone() {
        let mut regs = Registers::default();
        regs.set16(Reg16::BX, 0xAAAA);

        regs.set8(Reg8::BL, 0x11);
        assert_eq!(regs.get16(Reg16::BX), 0xAA11);

        regs.set8(Reg8::BH, 0x22);
        assert_eq!(regs.get16(Reg16::BX), 0x2211);
    }

    #[test]
    fn byte_writes_never_touch_the_pointer_and_index_registers() {
        let mut regs = Registers::default();
        for n in 0..8u8 {
            regs.set8(Reg8::from_encoding(n), 0xFF);
        }
        for reg in [Reg16::SP, Reg16::BP, Reg16::SI, Reg16::DI] {
            assert_eq!(regs.get16(reg), 0);
        }
    }

    #[test]
    fn segment_registers_hold_what_was_written() {
        let mut regs = Registers::default();
        for n in 0..4u8 {
            regs.set_seg(SegReg::from_encoding(n), 0x2000 + u16::from(n));
        }
        assert_eq!(regs.seg(SegReg::ES), 0x2000);
        assert_eq!(regs.seg(SegReg::CS), 0x2001);
        assert_eq!(regs.seg(SegReg::SS), 0x2002);
        assert_eq!(regs.seg(SegReg::DS), 0x2003);
    }

    #[test]
    fn encodings_ignore_bits_above_the_field() {
        assert_eq!(Reg16::from_encoding(0b1111_1011), Reg16::BX);
        assert_eq!(Reg8::from_encoding(0b1111_1100), Reg8::AH);
        assert_eq!(SegReg::from_encoding(0b1111_1110), SegReg::SS);
    }
}
