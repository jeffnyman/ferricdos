//! Multiplication and division.
//!
//! These work on a double-width value split across two registers. For
//! bytes that is AX, with AH as the high half. For words it is DX and AX
//! together, with DX as the high half. Multiplying produces that value
//! and dividing consumes it. This follows the descriptions of `MUL`,
//! `IMUL`, `DIV`, and `IDIV` in Intel's iAPX 86/88, 186/188 User's Manual.

use super::modrm::Width;
use super::{Cpu, Flags, Reg8, Reg16};

impl Cpu {
    /// Multiplies the accumulator by an unsigned value, as `MUL` does.
    ///
    /// Carry and overflow are set together when the high half of the
    /// product is not zero, which tells the program that the product did
    /// not fit in the width it started with.
    pub(super) fn multiply_unsigned(&mut self, width: Width, value: u16) {
        let product = u32::from(self.accumulator(width)) * u32::from(value);
        self.set_double(width, product);

        let spilled = product > width.mask();
        self.flags.set(Flags::CF | Flags::OF, spilled);
    }

    /// Multiplies the accumulator by a signed value, as `IMUL` does.
    ///
    /// Carry and overflow are set together when the high half of the
    /// product is more than a copy of the low half's sign, which is the
    /// signed way of saying that the product did not fit.
    pub(super) fn multiply_signed(&mut self, width: Width, value: u16) {
        let a = sign_extend(width, u32::from(self.accumulator(width)));
        let b = sign_extend(width, u32::from(value));
        let product = a.wrapping_mul(b);
        self.set_double(width, product as u32);

        let low_half = sign_extend(width, product as u32 & width.mask());
        self.flags.set(Flags::CF | Flags::OF, product != low_half);
    }

    /// AL or AX, the single-width operand of a multiplication.
    fn accumulator(&self, width: Width) -> u16 {
        match width {
            Width::Byte => u16::from(self.regs.get8(Reg8::AL)),
            Width::Word => self.regs.get16(Reg16::AX),
        }
    }

    /// Stores a double-width value: in AX for bytes, in DX and AX for words.
    fn set_double(&mut self, width: Width, value: u32) {
        match width {
            Width::Byte => self.regs.set16(Reg16::AX, value as u16),
            Width::Word => {
                self.regs.set16(Reg16::AX, value as u16);
                self.regs.set16(Reg16::DX, (value >> 16) as u16);
            }
        }
    }
}

/// Reads a value of the given width as a signed number.
fn sign_extend(width: Width, value: u32) -> i32 {
    match width {
        Width::Byte => i32::from(value as u8 as i8),
        Width::Word => i32::from(value as u16 as i16),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    const SPILLED: Flags = Flags::CF.union(Flags::OF);

    fn cpu_with(ax: u16, dx: u16) -> Cpu {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set16(Reg16::AX, ax);
        cpu.regs.set16(Reg16::DX, dx);
        cpu
    }

    /// Carry and overflow, the only flags a multiplication defines.
    fn spill_flags(cpu: &Cpu) -> Flags {
        cpu.flags & SPILLED
    }

    #[test]
    fn a_byte_product_fills_ax() {
        // AH is not an input, and it is overwritten.
        let mut cpu = cpu_with(0xEE10, 0x1234);
        cpu.multiply_unsigned(Width::Byte, 0x10);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0100);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x1234);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }

    #[test]
    fn a_byte_product_that_fits_in_al_clears_carry_and_overflow() {
        let mut cpu = cpu_with(0x0005, 0);
        cpu.flags = SPILLED;
        cpu.multiply_unsigned(Width::Byte, 0x03);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x000F);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn a_word_product_fills_dx_and_ax() {
        let mut cpu = cpu_with(0xFFFF, 0x1234);
        cpu.multiply_unsigned(Width::Word, 0xFFFF);

        // FFFF * FFFF = FFFE0001.
        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFFFE);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0001);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }

    #[test]
    fn a_word_product_that_fits_in_ax_clears_dx() {
        let mut cpu = cpu_with(0x0100, 0x1234);
        cpu.multiply_unsigned(Width::Word, 0x0002);

        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0000);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0200);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn the_byte_operand_ignores_the_high_byte_it_was_passed() {
        let mut cpu = cpu_with(0x0002, 0);
        cpu.multiply_unsigned(Width::Byte, 0x0003);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0006);
    }

    #[test]
    fn a_signed_product_treats_both_operands_as_signed() {
        // -1 * -1 = 1.
        let mut cpu = cpu_with(0x00FF, 0);
        cpu.multiply_signed(Width::Byte, 0xFF);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0001);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn a_small_negative_product_fits_even_though_the_high_half_is_not_zero() {
        // 2 * -3 = -6. AH is all ones, but only as the sign of AL.
        let mut cpu = cpu_with(0x0002, 0);
        cpu.multiply_signed(Width::Byte, 0xFD);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFFA);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn a_signed_product_spills_when_the_low_half_has_the_wrong_sign() {
        // 16 * 8 = 128, which is positive but does not fit in a signed
        // byte. The high half is zero and the product still spilled.
        let mut cpu = cpu_with(0x0010, 0);
        cpu.multiply_signed(Width::Byte, 0x08);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0080);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }

    #[test]
    fn a_signed_word_product_fills_dx_and_ax() {
        // -2 * 0x4000 = -0x8000, which just fits.
        let mut cpu = cpu_with(0xFFFE, 0x1234);
        cpu.multiply_signed(Width::Word, 0x4000);

        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFFFF);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x8000);
        assert_eq!(spill_flags(&cpu), Flags::empty());

        // -0x8000 * -0x8000 = 0x40000000, which does not.
        let mut cpu = cpu_with(0x8000, 0);
        cpu.multiply_signed(Width::Word, 0x8000);

        assert_eq!(cpu.regs.get16(Reg16::DX), 0x4000);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0000);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }
}
