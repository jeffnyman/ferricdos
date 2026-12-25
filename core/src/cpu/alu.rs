//! Arithmetic and logic, and the flags they produce.
//!
//! The meaning of each flag and which instructions affect it come from the
//! flag descriptions and the instruction set reference in Intel's
//! iAPX 86/88, 186/188 User's Manual.

use super::modrm::Width;
use super::{Cpu, Flags};

/// One of the eight two-operand arithmetic and logic operations.
///
/// They are numbered as instructions encode them. The same three bits pick
/// the operation whether they sit in the opcode or in a ModR/M byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AluOp {
    Add,
    Or,
    /// Add, plus one if the carry flag is set.
    Adc,
    /// Subtract, minus one more if the carry flag is set.
    Sbb,
    And,
    Sub,
    Xor,
    /// Subtract, but keep only the flags.
    Cmp,
}

impl AluOp {
    /// The operation a 3-bit instruction field selects. Higher bits are
    /// ignored.
    pub(super) fn from_encoding(bits: u8) -> Self {
        match bits & 7 {
            0 => Self::Add,
            1 => Self::Or,
            2 => Self::Adc,
            3 => Self::Sbb,
            4 => Self::And,
            5 => Self::Sub,
            6 => Self::Xor,
            _ => Self::Cmp,
        }
    }

    /// Whether the result is written back. Only `CMP` discards it.
    pub(super) fn stores_result(self) -> bool {
        self != Self::Cmp
    }
}

impl Cpu {
    /// Performs an operation on two values, sets the flags, and returns the
    /// result.
    ///
    /// For a byte operation only the low byte of each value is used and only
    /// the low byte of the result is meaningful.
    pub(super) fn alu(&mut self, op: AluOp, width: Width, a: u16, b: u16) -> u16 {
        let a = u32::from(a) & width.mask();
        let b = u32::from(b) & width.mask();
        let carry = u32::from(self.flags.contains(Flags::CF));

        match op {
            AluOp::Add => self.add(width, a, b, 0),
            AluOp::Adc => self.add(width, a, b, carry),
            AluOp::Sub | AluOp::Cmp => self.subtract(width, a, b, 0),
            AluOp::Sbb => self.subtract(width, a, b, carry),
            AluOp::And => self.logic(width, a & b),
            AluOp::Or => self.logic(width, a | b),
            AluOp::Xor => self.logic(width, a ^ b),
        }
    }

    /// Adds one, as `INC` does. Unlike `ADD`, this leaves the carry flag
    /// alone, so a loop can count without disturbing a carry it is using.
    pub(super) fn increment(&mut self, width: Width, value: u16) -> u16 {
        let carry = self.flags & Flags::CF;
        let result = self.alu(AluOp::Add, width, value, 1);
        self.flags.set(Flags::CF, !carry.is_empty());
        result
    }

    /// Subtracts one, as `DEC` does, leaving the carry flag alone.
    pub(super) fn decrement(&mut self, width: Width, value: u16) -> u16 {
        let carry = self.flags & Flags::CF;
        let result = self.alu(AluOp::Sub, width, value, 1);
        self.flags.set(Flags::CF, !carry.is_empty());
        result
    }

    fn add(&mut self, width: Width, a: u32, b: u32, carry: u32) -> u16 {
        let sum = a + b + carry;
        let result = sum & width.mask();

        // Carry: the true sum did not fit.
        self.flags.set(Flags::CF, sum > width.mask());
        // Auxiliary carry: a carry out of bit 3. Bit 4 of the result differs
        // from the plain XOR of the operands' bit 4 exactly when one came in.
        self.flags.set(Flags::AF, (a ^ b ^ result) & 0x10 != 0);
        // Overflow: both operands have the same sign and the result does not.
        self.flags.set(
            Flags::OF,
            (a ^ result) & (b ^ result) & width.sign_bit() != 0,
        );
        self.set_result_flags(width, result);

        result as u16
    }

    fn subtract(&mut self, width: Width, a: u32, b: u32, borrow: u32) -> u16 {
        let result = a.wrapping_sub(b).wrapping_sub(borrow) & width.mask();

        // Carry here means borrow: more was taken away than was there.
        self.flags.set(Flags::CF, a < b + borrow);
        self.flags.set(Flags::AF, (a ^ b ^ result) & 0x10 != 0);
        // Overflow: the operands differ in sign and the result's sign is not
        // the first operand's.
        self.flags
            .set(Flags::OF, (a ^ b) & (a ^ result) & width.sign_bit() != 0);
        self.set_result_flags(width, result);

        result as u16
    }

    /// Finishes `AND`, `OR`, and `XOR`, which can neither carry nor overflow.
    fn logic(&mut self, width: Width, result: u32) -> u16 {
        // Intel leaves the auxiliary carry undefined here. Results recorded
        // from a real 8088 show that the chip clears it.
        self.flags.remove(Flags::CF | Flags::OF | Flags::AF);
        self.set_result_flags(width, result);

        result as u16
    }

    /// Sets the three flags that depend only on the result.
    pub(super) fn set_result_flags(&mut self, width: Width, result: u32) {
        self.flags.set(Flags::ZF, result == 0);
        self.flags.set(Flags::SF, result & width.sign_bit() != 0);
        // Parity looks at the low byte only, even for a word result, and is
        // set when that byte has an even number of 1 bits.
        self.flags
            .set(Flags::PF, (result as u8).count_ones() % 2 == 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// Runs one operation and returns the result with the arithmetic flags.
    fn run(op: AluOp, width: Width, a: u16, b: u16, carry_in: bool) -> (u16, Flags) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.flags.set(Flags::CF, carry_in);
        let result = cpu.alu(op, width, a, b);
        (result, cpu.flags)
    }

    use AluOp::*;
    use Width::{Byte, Word};

    const CF: Flags = Flags::CF;
    const PF: Flags = Flags::PF;
    const AF: Flags = Flags::AF;
    const ZF: Flags = Flags::ZF;
    const SF: Flags = Flags::SF;
    const OF: Flags = Flags::OF;

    #[test]
    fn operations_are_numbered_as_instructions_encode_them() {
        let order = [Add, Or, Adc, Sbb, And, Sub, Xor, Cmp];
        for (bits, op) in order.into_iter().enumerate() {
            assert_eq!(AluOp::from_encoding(bits as u8), op);
        }
        assert_eq!(AluOp::from_encoding(0b1111_1101), Sub);
    }

    #[test]
    fn only_cmp_discards_its_result() {
        for op in [Add, Or, Adc, Sbb, And, Sub, Xor] {
            assert!(op.stores_result());
        }
        assert!(!Cmp.stores_result());
    }

    #[test]
    fn a_plain_addition_sets_no_flags() {
        // 1 + 1 = 2, which has a single 1 bit, so parity is odd.
        assert_eq!(run(Add, Byte, 1, 1, false), (2, Flags::empty()));
    }

    #[test]
    fn add_carries_out_of_a_byte() {
        // FF + 01 = 00, carrying out of both bit 3 and bit 7.
        assert_eq!(run(Add, Byte, 0xFF, 0x01, false), (0x00, CF | AF | ZF | PF));
    }

    #[test]
    fn add_carries_out_of_a_word() {
        assert_eq!(
            run(Add, Word, 0xFFFF, 0x0001, false),
            (0x0000, CF | AF | ZF | PF)
        );
    }

    #[test]
    fn add_overflows_when_two_positives_make_a_negative() {
        // 7F + 01 = 80: no carry, but the sign flipped.
        assert_eq!(run(Add, Byte, 0x7F, 0x01, false), (0x80, OF | SF | AF));
        assert_eq!(
            run(Add, Word, 0x7FFF, 0x0001, false),
            (0x8000, OF | SF | AF | PF)
        );
    }

    #[test]
    fn add_overflows_when_two_negatives_make_a_positive() {
        // 80 + 80 = 00 with a carry out.
        assert_eq!(run(Add, Byte, 0x80, 0x80, false), (0x00, OF | CF | ZF | PF));
    }

    #[test]
    fn add_ignores_the_incoming_carry() {
        assert_eq!(run(Add, Byte, 1, 1, true), (2, Flags::empty()));
    }

    #[test]
    fn adc_adds_the_incoming_carry() {
        assert_eq!(run(Adc, Byte, 1, 1, true), (3, PF));
        assert_eq!(run(Adc, Byte, 1, 1, false), (2, Flags::empty()));
    }

    #[test]
    fn adc_carries_when_only_the_carry_tips_it_over() {
        // FF + 00 + 1 = 00.
        assert_eq!(run(Adc, Byte, 0xFF, 0x00, true), (0x00, CF | AF | ZF | PF));
        // FF + FF + 1 = FF.
        assert_eq!(run(Adc, Byte, 0xFF, 0xFF, true), (0xFF, CF | AF | SF | PF));
        assert_eq!(
            run(Adc, Word, 0xFFFF, 0xFFFF, true),
            (0xFFFF, CF | AF | SF | PF)
        );
    }

    #[test]
    fn a_plain_subtraction() {
        assert_eq!(run(Sub, Byte, 5, 3, false), (2, Flags::empty()));
    }

    #[test]
    fn sub_borrows_when_the_second_operand_is_larger() {
        // 00 - 01 = FF, borrowing into both bit 3 and bit 7.
        assert_eq!(run(Sub, Byte, 0x00, 0x01, false), (0xFF, CF | AF | SF | PF));
        assert_eq!(
            run(Sub, Word, 0x0000, 0x0001, false),
            (0xFFFF, CF | AF | SF | PF)
        );
    }

    #[test]
    fn sub_of_equal_values_is_zero() {
        assert_eq!(run(Sub, Word, 0x1234, 0x1234, false), (0, ZF | PF));
    }

    #[test]
    fn sub_overflows_when_a_negative_minus_a_positive_is_positive() {
        // 80 - 01 = 7F.
        assert_eq!(run(Sub, Byte, 0x80, 0x01, false), (0x7F, OF | AF));
        assert_eq!(
            run(Sub, Word, 0x8000, 0x0001, false),
            (0x7FFF, OF | AF | PF)
        );
    }

    #[test]
    fn sub_overflows_when_a_positive_minus_a_negative_is_negative() {
        // 7F - FF = 80, with a borrow.
        assert_eq!(run(Sub, Byte, 0x7F, 0xFF, false), (0x80, OF | CF | SF));
    }

    #[test]
    fn sbb_subtracts_the_incoming_carry() {
        assert_eq!(run(Sbb, Byte, 5, 3, true), (1, Flags::empty()));
        assert_eq!(run(Sbb, Byte, 5, 3, false), (2, Flags::empty()));
    }

    #[test]
    fn sbb_borrows_when_only_the_carry_tips_it_over() {
        // 00 - 00 - 1 = FF.
        assert_eq!(run(Sbb, Byte, 0x00, 0x00, true), (0xFF, CF | AF | SF | PF));
        // 00 - FF - 1 = 00, still a borrow.
        assert_eq!(run(Sbb, Byte, 0x00, 0xFF, true), (0x00, CF | AF | ZF | PF));
        assert_eq!(
            run(Sbb, Word, 0x0000, 0xFFFF, true),
            (0x0000, CF | AF | ZF | PF)
        );
    }

    #[test]
    fn cmp_sets_the_same_flags_as_sub() {
        for (a, b) in [(5, 3), (0x00, 0x01), (0x80, 0x01), (0x42, 0x42)] {
            assert_eq!(run(Cmp, Byte, a, b, true), run(Sub, Byte, a, b, true));
        }
    }

    #[test]
    fn the_logic_operations_compute_bitwise_results() {
        assert_eq!(run(And, Byte, 0b1100, 0b1010, false).0, 0b1000);
        assert_eq!(run(Or, Byte, 0b1100, 0b1010, false).0, 0b1110);
        assert_eq!(run(Xor, Byte, 0b1100, 0b1010, false).0, 0b0110);
        assert_eq!(run(And, Word, 0xFF00, 0x0FF0, false).0, 0x0F00);
        assert_eq!(run(Or, Word, 0xFF00, 0x0FF0, false).0, 0xFFF0);
        assert_eq!(run(Xor, Word, 0xFF00, 0x0FF0, false).0, 0xF0F0);
    }

    #[test]
    fn the_logic_operations_clear_carry_overflow_and_auxiliary_carry() {
        for op in [And, Or, Xor] {
            let mut cpu = Cpu::new(CpuModel::Intel8088);
            cpu.flags = CF | OF | AF;
            cpu.alu(op, Byte, 0x01, 0x03);
            assert!(!cpu.flags.intersects(CF | OF | AF), "{op:?}");
        }
    }

    #[test]
    fn the_logic_operations_set_zero_sign_and_parity() {
        assert_eq!(run(Xor, Word, 0x1234, 0x1234, false), (0, ZF | PF));
        assert_eq!(run(Or, Byte, 0x80, 0x00, false), (0x80, SF));
        assert_eq!(run(And, Word, 0x8003, 0xFFFF, false), (0x8003, SF | PF));
    }

    #[test]
    fn parity_considers_only_the_low_byte_of_a_word() {
        // Low byte 01 has one bit set (odd); the high byte does not count.
        assert_eq!(run(Or, Word, 0x0101, 0, false), (0x0101, Flags::empty()));
        // Low byte 03 has two bits set (even), whatever the high byte holds.
        assert_eq!(run(Or, Word, 0x0103, 0, false), (0x0103, PF));
    }

    #[test]
    fn a_byte_operation_ignores_the_high_bytes_of_its_inputs() {
        assert_eq!(
            run(Add, Byte, 0xAB01, 0xCD01, false),
            run(Add, Byte, 0x0001, 0x0001, false)
        );
    }

    /// Runs `INC` or `DEC` and returns the result with the arithmetic flags.
    fn step(decrement: bool, width: Width, value: u16, carry_in: bool) -> (u16, Flags) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.flags.set(Flags::CF, carry_in);
        let result = if decrement {
            cpu.decrement(width, value)
        } else {
            cpu.increment(width, value)
        };
        (result, cpu.flags)
    }

    #[test]
    fn increment_and_decrement_change_the_value_by_one() {
        assert_eq!(step(false, Byte, 0x41, false), (0x42, PF));
        assert_eq!(step(true, Byte, 0x42, false), (0x41, PF));
        assert_eq!(step(false, Word, 0x1000, false), (0x1001, Flags::empty()));
        assert_eq!(step(true, Word, 0x1001, false), (0x1000, PF));
    }

    #[test]
    fn increment_wraps_to_zero_without_setting_carry() {
        assert_eq!(step(false, Byte, 0xFF, false), (0x00, ZF | AF | PF));
        assert_eq!(step(false, Word, 0xFFFF, false), (0x0000, ZF | AF | PF));
    }

    #[test]
    fn decrement_wraps_below_zero_without_setting_carry() {
        assert_eq!(step(true, Byte, 0x00, false), (0xFF, SF | AF | PF));
        assert_eq!(step(true, Word, 0x0000, false), (0xFFFF, SF | AF | PF));
    }

    #[test]
    fn increment_and_decrement_keep_a_carry_that_was_already_set() {
        assert_eq!(step(false, Byte, 0x01, true), (0x02, CF));
        assert_eq!(step(true, Byte, 0x03, true), (0x02, CF));
        // Even across the wrap, where ADD and SUB would have changed it.
        assert_eq!(step(false, Byte, 0xFF, true), (0x00, CF | ZF | AF | PF));
        assert_eq!(step(true, Byte, 0x00, true), (0xFF, CF | SF | AF | PF));
    }

    #[test]
    fn increment_and_decrement_still_report_signed_overflow() {
        assert_eq!(step(false, Byte, 0x7F, false), (0x80, OF | SF | AF));
        assert_eq!(step(true, Byte, 0x80, false), (0x7F, OF | AF));
        assert_eq!(
            step(false, Word, 0x7FFF, false),
            (0x8000, OF | SF | AF | PF)
        );
        assert_eq!(step(true, Word, 0x8000, false), (0x7FFF, OF | AF | PF));
    }

    #[test]
    fn flags_the_operation_does_not_define_are_left_alone() {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.flags = Flags::TF | Flags::IF | Flags::DF;
        cpu.alu(Add, Word, 1, 2);
        assert!(cpu.flags.contains(Flags::TF | Flags::IF | Flags::DF));
    }
}
