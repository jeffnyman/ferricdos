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

use super::alu::AluOp;
use super::modrm::Width;
use super::{Cpu, Flags, Reg8, Reg16};

/// A division that has no answer the processor can store: the divisor was
/// zero, or the quotient was too big for the register that receives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DivideError;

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

    /// Multiplies two signed words and returns the low word of the
    /// product, as the 80186's three-operand `IMUL` does.
    ///
    /// Carry and overflow are set together when the product does not fit
    /// in a signed word, so that the low word alone is not the answer.
    ///
    /// Intel leaves the other arithmetic flags undefined, and there is no
    /// record here of what the 80186 does with them. They are left as
    /// they were.
    pub(super) fn multiply_by_immediate(&mut self, value: u16, immediate: u16) -> u16 {
        let product = i32::from(value as i16) * i32::from(immediate as i16);
        let fits = product == i32::from(product as i16);
        self.flags.set(Flags::CF | Flags::OF, !fits);
        product as u16
    }

    /// Divides the double-width accumulator by a value, as `DIV` and
    /// `IDIV` do. The quotient goes in the low half and the remainder in
    /// the high half. A signed quotient is rounded toward zero, so the
    /// remainder has the sign of the dividend.
    ///
    /// Returns an error, with the registers unchanged, if the divisor is
    /// zero or the quotient does not fit in the low half. For a signed
    /// division the quotient has to fit with room for its sign, and the
    /// 8088 also refuses the most negative value: a byte quotient runs
    /// from -127 to 127. The 80286 allows it, and goes about signed
    /// division differently enough to have [its own
    /// routine](Cpu::divide_signed_80286).
    ///
    /// `negate_quotient` flips the sign of a signed quotient, which is
    /// what a repeat prefix in front of `IDIV` does on the 8088.
    ///
    /// The division is done one bit at a time, the way the processor's
    /// microcode does it, because that is where the flags come from. Each
    /// step shifts the next bit of the dividend into a running remainder
    /// and compares it with the divisor by subtracting, and the flags are
    /// whatever the last such comparison left. Intel calls all six
    /// undefined. They are visible all the same, most plainly when a
    /// divide error pushes them on the stack.
    pub(super) fn divide(
        &mut self,
        width: Width,
        value: u16,
        signed: bool,
        negate_quotient: bool,
    ) -> Result<(), DivideError> {
        if signed && self.has_exceptions() {
            return self.divide_signed_80286(width, value);
        }

        let bits = width.bits();
        let radix = u64::from(width.mask()) + 1;
        let sign = u64::from(width.sign_bit());

        let mut dividend = u64::from(self.double(width));
        let mut divisor = u64::from(value) & u64::from(width.mask());

        // A signed division is an unsigned one on the magnitudes, with the
        // signs put back at the end.
        let dividend_negative = signed && dividend & (sign * radix) != 0;
        let divisor_negative = signed && divisor & sign != 0;
        if dividend_negative {
            dividend = radix * radix - dividend;
        }
        if divisor_negative {
            divisor = radix - divisor;
        }

        // If the high half is already as big as the divisor, the quotient
        // cannot fit. A zero divisor is caught here too.
        let mut remainder = dividend >> bits;
        let mut compared = remainder;
        if remainder >= divisor {
            if self.has_exceptions() {
                compared = Self::abandoned_80286(width, dividend, divisor);
            }
            self.alu(AluOp::Sub, width, compared as u16, divisor as u16);
            return Err(DivideError);
        }

        let mut quotient = 0u64;
        for bit in (0..bits).rev() {
            let trial = remainder << 1 | (dividend >> bit) & 1;
            // A trial that overflows the width is certainly big enough, so
            // the processor subtracts without stopping to set the flags.
            if trial < radix {
                compared = trial;
            }
            quotient <<= 1;
            if trial >= divisor {
                remainder = trial - divisor;
                quotient |= 1;
            } else {
                remainder = trial;
            }
        }

        self.alu(AluOp::Sub, width, compared as u16, divisor as u16);
        self.flags.set(Flags::CF, quotient < sign);

        if signed {
            if quotient >= sign {
                return Err(DivideError);
            }
            self.flags.remove(Flags::CF | Flags::OF);
            if dividend_negative ^ divisor_negative ^ negate_quotient {
                quotient = radix - quotient;
            }
            if dividend_negative {
                remainder = radix - remainder;
            }
        }

        self.set_halves(width, quotient as u16, remainder as u16);
        Ok(())
    }

    /// What the 80286 last compared with the divisor in an unsigned
    /// division it then gave up on. The flags it leaves, and pushes
    /// for the divide error's routine, are those of that comparison.
    ///
    /// The 80286 does not stop as soon as it could know the quotient
    /// will not fit. It runs the division through, less the last
    /// step: for each bit of the low half but the lowest, it takes the
    /// divisor from the running remainder if it can and shifts the
    /// bit in, keeping one bit more than the width. This is from the
    /// notes on division that come with the SingleStepTests 80286
    /// suite, which were worked out from the chip. The `AAM` tests in
    /// that suite bear it out: dividing by zero leaves the flags
    /// describing AL shifted right by one.
    fn abandoned_80286(width: Width, dividend: u64, divisor: u64) -> u64 {
        let bits = width.bits();
        let radix = u64::from(width.mask()) + 1;
        let mut remainder = dividend >> bits;
        for bit in (1..bits).rev() {
            if remainder >= divisor {
                remainder -= divisor;
            }
            remainder = (remainder << 1 | (dividend >> bit) & 1) % (radix * 2);
        }
        remainder % radix
    }

    /// Divides the double-width accumulator by a signed value as the
    /// 80286 does.
    ///
    /// Two things set it apart from the 8088. The most negative
    /// quotient, -128 or -32768, is allowed. And there is a flaw: some
    /// divisions whose quotient is far too large to fit do not raise
    /// the divide error, and instead leave the most negative quotient
    /// and a remainder that belongs to no real division. It happens
    /// when the operands' signs differ and the size of the dividend
    /// is 4000h (for bytes) plus 128 times the size of the divisor,
    /// plus something less than the divisor. A negative dividend
    /// needs that last part to be at least 1.
    ///
    /// Both are from the notes on division that come with the
    /// SingleStepTests 80286 suite, where four recorded byte
    /// divisions show the flaw. The word case is those notes'
    /// prediction, not something recorded.
    ///
    /// The flags are another matter. Intel calls them undefined, the
    /// suite does not compare them, and this leaves them alone.
    fn divide_signed_80286(&mut self, width: Width, value: u16) -> Result<(), DivideError> {
        let (dividend, divisor, limit) = match width {
            Width::Byte => (
                i64::from(self.double(width) as u16 as i16),
                i64::from(value as u8 as i8),
                1i64 << 7,
            ),
            Width::Word => (
                i64::from(self.double(width) as i32),
                i64::from(value as i16),
                1i64 << 15,
            ),
        };
        if divisor == 0 {
            return Err(DivideError);
        }

        // Rust's division rounds toward zero, as the processor's does.
        let quotient = dividend / divisor;
        if (-limit..limit).contains(&quotient) {
            let remainder = dividend - quotient * divisor;
            self.set_halves(width, quotient as u16, remainder as u16);
            return Ok(());
        }

        let size = divisor.abs();
        let left_over = dividend.abs() - (limit * limit + limit * size);
        let least = i64::from(dividend < 0);
        if (dividend < 0) != (divisor < 0) && (least..size).contains(&left_over) {
            let remainder = if dividend < 0 { -left_over } else { left_over };
            self.set_halves(width, (-limit) as u16, remainder as u16);
            return Ok(());
        }
        Err(DivideError)
    }

    /// The double-width operand of a division: AX for bytes, or DX and AX
    /// for words.
    fn double(&self, width: Width) -> u32 {
        match width {
            Width::Byte => u32::from(self.regs.get16(Reg16::AX)),
            Width::Word => {
                u32::from(self.regs.get16(Reg16::DX)) << 16 | u32::from(self.regs.get16(Reg16::AX))
            }
        }
    }

    /// Stores the two results of a division: the low half in AL or AX, and
    /// the high half in AH or DX.
    fn set_halves(&mut self, width: Width, low: u16, high: u16) {
        match width {
            Width::Byte => {
                self.regs.set8(Reg8::AL, low as u8);
                self.regs.set8(Reg8::AH, high as u8);
            }
            Width::Word => {
                self.regs.set16(Reg16::AX, low);
                self.regs.set16(Reg16::DX, high);
            }
        }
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

    /// Divides AX, or DX and AX, by a value with no sign tricks.
    fn divide(cpu: &mut Cpu, width: Width, value: u16, signed: bool) -> Result<(), DivideError> {
        cpu.divide(width, value, signed, false)
    }

    #[test]
    fn a_byte_division_leaves_the_quotient_in_al_and_the_remainder_in_ah() {
        // 100 / 7 = 14, remainder 2.
        let mut cpu = cpu_with(100, 0x1234);

        assert_eq!(divide(&mut cpu, Width::Byte, 7, false), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x020E);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x1234);
    }

    #[test]
    fn a_word_division_leaves_the_quotient_in_ax_and_the_remainder_in_dx() {
        // 00012345h / 1000h = 12h, remainder 345h.
        let mut cpu = cpu_with(0x2345, 0x0001);

        assert_eq!(divide(&mut cpu, Width::Word, 0x1000, false), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0012);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0345);
    }

    #[test]
    fn dividing_by_zero_is_an_error_and_changes_no_register() {
        for signed in [false, true] {
            for width in [Width::Byte, Width::Word] {
                let mut cpu = cpu_with(0x1234, 0x0056);

                assert_eq!(divide(&mut cpu, width, 0, signed), Err(DivideError));
                assert_eq!(cpu.regs.get16(Reg16::AX), 0x1234);
                assert_eq!(cpu.regs.get16(Reg16::DX), 0x0056);
            }
        }
    }

    #[test]
    fn an_unsigned_quotient_must_fit_in_the_low_half() {
        // 510 / 2 = 255, the largest byte.
        let mut cpu = cpu_with(0x01FE, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 2, false), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x00FF);

        // 512 / 2 = 256, one too many.
        let mut cpu = cpu_with(0x0200, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 2, false), Err(DivideError));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0200);

        // The same edge for words.
        let mut cpu = cpu_with(0xFFFE, 0x0001);
        assert_eq!(divide(&mut cpu, Width::Word, 2, false), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFFF);

        let mut cpu = cpu_with(0x0000, 0x0002);
        assert_eq!(divide(&mut cpu, Width::Word, 2, false), Err(DivideError));
    }

    #[test]
    fn a_signed_division_rounds_toward_zero() {
        // -7 / 2 = -3, remainder -1.
        let mut cpu = cpu_with(0xFFF9, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 2, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFFFD);

        // 7 / -2 = -3, remainder 1. The remainder follows the dividend.
        let mut cpu = cpu_with(0x0007, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 0xFE, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x01FD);

        // -7 / -2 = 3, remainder -1.
        let mut cpu = cpu_with(0xFFF9, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 0xFE, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFF03);
    }

    #[test]
    fn a_signed_word_division_reads_dx_and_ax_as_one_signed_number() {
        // -100000 / 1000 = -100. -100000 is FFFE7960h.
        let mut cpu = cpu_with(0x7960, 0xFFFE);

        assert_eq!(divide(&mut cpu, Width::Word, 1000, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFF9C);
        assert_eq!(cpu.regs.get16(Reg16::DX), 0x0000);
    }

    #[test]
    fn a_signed_byte_quotient_runs_from_minus_127_to_127() {
        // 254 / 2 = 127.
        let mut cpu = cpu_with(0x00FE, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 2, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x007F);

        // 256 / 2 = 128.
        let mut cpu = cpu_with(0x0100, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 2, true), Err(DivideError));

        // -254 / 2 = -127.
        let mut cpu = cpu_with(0xFF02, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 2, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0081);

        // -256 / 2 = -128. A signed byte can hold it, but the 8088 refuses.
        let mut cpu = cpu_with(0xFF00, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 2, true), Err(DivideError));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0xFF00);
    }

    #[test]
    fn the_most_negative_dividend_over_minus_one_is_an_error() {
        let mut cpu = cpu_with(0x0000, 0x8000);
        assert_eq!(
            divide(&mut cpu, Width::Word, 0xFFFF, true),
            Err(DivideError)
        );
    }

    #[test]
    fn a_signed_quotient_can_be_negated() {
        // 7 / 2 = 3 remainder 1, with the quotient flipped to -3. The
        // remainder is not flipped.
        let mut cpu = cpu_with(0x0007, 0);
        assert_eq!(cpu.divide(Width::Byte, 2, true, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x01FD);

        // An unsigned division ignores the request.
        let mut cpu = cpu_with(0x0007, 0);
        assert_eq!(cpu.divide(Width::Byte, 2, false, true), Ok(()));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0103);
    }

    #[test]
    fn dividing_by_zero_clears_carry_overflow_and_auxiliary_carry() {
        // The flags are those of comparing the high half, 80h, with zero.
        let mut cpu = cpu_with(0x8000, 0);
        cpu.flags = Flags::CF | Flags::OF | Flags::AF | Flags::ZF;

        assert_eq!(divide(&mut cpu, Width::Byte, 0, false), Err(DivideError));
        assert_eq!(cpu.flags, Flags::SF);
    }

    #[test]
    fn an_unsigned_division_sets_carry_when_the_quotient_has_no_top_bit() {
        // 9 / 3 = 3.
        let mut cpu = cpu_with(9, 0);
        assert_eq!(divide(&mut cpu, Width::Byte, 3, false), Ok(()));
        assert!(cpu.flags.contains(Flags::CF));

        // 400 / 2 = 200, which is C8h.
        let mut cpu = cpu_with(400, 0);
        cpu.flags = Flags::CF;
        assert_eq!(divide(&mut cpu, Width::Byte, 2, false), Ok(()));
        assert!(!cpu.flags.contains(Flags::CF));
    }

    #[test]
    fn a_signed_division_clears_carry_and_overflow() {
        let mut cpu = cpu_with(9, 0);
        cpu.flags = SPILLED;

        assert_eq!(divide(&mut cpu, Width::Byte, 3, true), Ok(()));
        assert_eq!(spill_flags(&cpu), Flags::empty());
    }
}
