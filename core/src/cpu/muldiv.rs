//! Multiplication and division.
//!
//! These work on a double-width value split across two registers. For
//! bytes that is AX, with AH as the high half. For words it is DX and AX
//! together, with DX as the high half. Multiplying produces that value
//! and dividing consumes it. This follows the descriptions of `MUL`,
//! `IMUL`, `DIV`, and `IDIV` in Intel's iAPX 86/88, 186/188 User's Manual.
//!
//! Intel leaves most of the flags undefined after these instructions. What
//! the 8088 really does with them comes from the notes on undefined flags
//! that accompany the SingleStepTests 8088 suite, which were worked out
//! from the chip itself.

use super::modrm::Width;
use super::{Cpu, Flags, Reg8, Reg16};

impl Cpu {
    /// Multiplies the accumulator by an unsigned value, as `MUL` does.
    ///
    /// Carry and overflow are set together when the high half of the
    /// product is not zero, which tells the program that the product did
    /// not fit in the width it started with.
    ///
    /// Intel leaves the other arithmetic flags undefined. The 8088 sets
    /// sign, zero, and parity from the high half of the product and clears
    /// the auxiliary carry.
    pub(super) fn multiply_unsigned(&mut self, width: Width, value: u16, negate: bool) {
        let mut product = u32::from(self.accumulator(width)) * u32::from(value);
        if negate {
            product = product.wrapping_neg();
        }
        self.set_double(width, product);

        let high = product >> width.bits() & width.mask();
        self.set_result_flags(width, high);
        self.flags.remove(Flags::AF);
        self.flags.set(Flags::CF | Flags::OF, high != 0);
    }

    /// Multiplies the accumulator by a signed value, as `IMUL` does.
    ///
    /// Carry and overflow are set together when the high half of the
    /// product is more than a copy of the low half's sign, which is the
    /// signed way of saying that the product did not fit.
    ///
    /// `negate` flips the sign of the product, which is what a repeat
    /// prefix in front of `IMUL` does on the 8088.
    ///
    /// Intel leaves the other arithmetic flags undefined. The 8088 makes
    /// its test by adding the low half's sign bit to the high half, which
    /// gives zero exactly when the product fit, and the flags are left
    /// describing that sum.
    pub(super) fn multiply_signed(&mut self, width: Width, value: u16, negate: bool) {
        let a = sign_extend(width, u32::from(self.accumulator(width)));
        let b = sign_extend(width, u32::from(value));
        let mut product = a.wrapping_mul(b);
        if negate {
            product = product.wrapping_neg();
        }
        self.set_double(width, product as u32);

        let low = product as u32 & width.mask();
        let high = product as u32 >> width.bits() & width.mask();
        let low_sign = u32::from(low & width.sign_bit() != 0);
        let sum = (high + low_sign) & width.mask();

        self.set_result_flags(width, sum);
        self.flags
            .set(Flags::AF, low_sign != 0 && high & 0xF == 0xF);
        self.flags.set(Flags::CF | Flags::OF, sum != 0);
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
        cpu.multiply_unsigned(Width::Byte, 0x10, false);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0100);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x1234);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }

    #[test]
    fn a_byte_product_that_fits_in_al_clears_carry_and_overflow() {
        let mut cpu = cpu_with(0x0005, 0);
        cpu.flags = SPILLED;
        cpu.multiply_unsigned(Width::Byte, 0x03, false);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x000F);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn a_word_product_fills_dx_and_ax() {
        let mut cpu = cpu_with(0xFFFF, 0x1234);
        cpu.multiply_unsigned(Width::Word, 0xFFFF, false);

        // FFFF * FFFF = FFFE0001.
        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFFFE);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0001);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }

    #[test]
    fn a_word_product_that_fits_in_ax_clears_dx() {
        let mut cpu = cpu_with(0x0100, 0x1234);
        cpu.multiply_unsigned(Width::Word, 0x0002, false);

        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0000);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0200);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn the_byte_operand_ignores_the_high_byte_it_was_passed() {
        let mut cpu = cpu_with(0x0002, 0);
        cpu.multiply_unsigned(Width::Byte, 0x0003, false);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0006);
    }

    #[test]
    fn an_unsigned_product_leaves_flags_describing_its_high_half() {
        // 10h * 10h = 0100h. The high half is 01: not zero, not negative,
        // and with an odd number of bits.
        let mut cpu = cpu_with(0x0010, 0);
        cpu.flags = Flags::AF | Flags::ZF | Flags::SF | Flags::PF;
        cpu.multiply_unsigned(Width::Byte, 0x10, false);
        assert_eq!(cpu.flags, SPILLED);

        // 5 * 3 = 000Fh. The high half is zero.
        let mut cpu = cpu_with(0x0005, 0);
        cpu.flags = Flags::AF | Flags::SF;
        cpu.multiply_unsigned(Width::Byte, 0x03, false);
        assert_eq!(cpu.flags, Flags::ZF | Flags::PF);

        // FFFFh * FFFFh = FFFE0001h. The high half is negative.
        let mut cpu = cpu_with(0xFFFF, 0);
        cpu.multiply_unsigned(Width::Word, 0xFFFF, false);
        assert_eq!(cpu.flags, SPILLED | Flags::SF);
    }

    #[test]
    fn a_signed_product_leaves_flags_describing_its_fit_test() {
        // 2 * -3 = FFFAh. The high half FF plus the low half's sign bit
        // wraps to zero, carrying out of the low four bits on the way.
        let mut cpu = cpu_with(0x0002, 0);
        cpu.flags = Flags::SF;
        cpu.multiply_signed(Width::Byte, 0xFD, false);
        assert_eq!(cpu.flags, Flags::ZF | Flags::PF | Flags::AF);

        // 16 * 8 = 0080h. The high half 00 plus the sign bit is 01.
        let mut cpu = cpu_with(0x0010, 0);
        cpu.multiply_signed(Width::Byte, 0x08, false);
        assert_eq!(cpu.flags, SPILLED);
    }

    #[test]
    fn a_product_can_be_negated() {
        // 255 * 1 = 00FFh, negated to FF01h.
        let mut cpu = cpu_with(0x00FF, 0);
        cpu.multiply_unsigned(Width::Byte, 0x01, true);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFF01);
        assert_eq!(spill_flags(&cpu), SPILLED);

        // 2 * 3 = 6, negated to -6.
        let mut cpu = cpu_with(0x0002, 0);
        cpu.multiply_signed(Width::Byte, 0x03, true);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFFA);
        assert_eq!(spill_flags(&cpu), Flags::empty());

        // The same for words, across DX and AX.
        let mut cpu = cpu_with(0x0002, 0x1234);
        cpu.multiply_signed(Width::Word, 0x0003, true);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFFFF);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFFA);
    }

    #[test]
    fn a_signed_product_treats_both_operands_as_signed() {
        // -1 * -1 = 1.
        let mut cpu = cpu_with(0x00FF, 0);
        cpu.multiply_signed(Width::Byte, 0xFF, false);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0001);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn a_small_negative_product_fits_even_though_the_high_half_is_not_zero() {
        // 2 * -3 = -6. AH is all ones, but only as the sign of AL.
        let mut cpu = cpu_with(0x0002, 0);
        cpu.multiply_signed(Width::Byte, 0xFD, false);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFFA);
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }

    #[test]
    fn a_signed_product_spills_when_the_low_half_has_the_wrong_sign() {
        // 16 * 8 = 128, which is positive but does not fit in a signed
        // byte. The high half is zero and the product still spilled.
        let mut cpu = cpu_with(0x0010, 0);
        cpu.multiply_signed(Width::Byte, 0x08, false);

        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0080);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }

    #[test]
    fn a_signed_word_product_fills_dx_and_ax() {
        // -2 * 0x4000 = -0x8000, which just fits.
        let mut cpu = cpu_with(0xFFFE, 0x1234);
        cpu.multiply_signed(Width::Word, 0x4000, false);

        assert_eq!(cpu.regs.get16(Reg16::DX), 0xFFFF);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x8000);
        assert_eq!(spill_flags(&cpu), Flags::empty());

        // -0x8000 * -0x8000 = 0x40000000, which does not.
        let mut cpu = cpu_with(0x8000, 0);
        cpu.multiply_signed(Width::Word, 0x8000, false);

        assert_eq!(cpu.regs.get16(Reg16::DX), 0x4000);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0000);
        assert_eq!(spill_flags(&cpu), SPILLED);
    }
}
