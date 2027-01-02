//! The decimal and ASCII adjustments.
//!
//! The 8086 has no decimal arithmetic of its own. Instead a program does
//! ordinary binary arithmetic on decimal digits and then runs one of these
//! instructions to repair the result. `DAA` and `DAS` work on packed
//! decimal, with two digits to a byte. `AAA`, `AAS`, `AAM`, and `AAD` work
//! on unpacked decimal, with one digit to a byte, which is one step away
//! from ASCII text. This follows the descriptions of the six instructions
//! in Intel's iAPX 86/88, 186/188 User's Manual.
//!
//! Intel leaves several flags undefined after each of them. What the 8088
//! really does comes from the notes on undefined flags that accompany the
//! SingleStepTests 8088 suite, which were worked out from the chip itself.

use super::alu::AluOp;
use super::modrm::Width;
use super::{Cpu, Flags, Reg8};

impl Cpu {
    /// Repairs AL after adding two packed decimal numbers, as `DAA` does.
    ///
    /// Each digit that went past 9, or carried into the next, gets 6 added
    /// to push it back into range.
    pub(super) fn decimal_adjust_after_add(&mut self) {
        let (low, high) = self.decimal_corrections();
        let al = self.regs.get8(Reg8::AL);
        let result = self.adjust_al(AluOp::Add, al, low | high);
        self.regs.set8(Reg8::AL, result);
    }

    /// Repairs AL after subtracting two packed decimal numbers, as `DAS`
    /// does. The same digits are corrected as for addition, by subtracting.
    pub(super) fn decimal_adjust_after_subtract(&mut self) {
        let (low, high) = self.decimal_corrections();
        let al = self.regs.get8(Reg8::AL);
        // On the 80286, taking 6 from a low digit that has less than
        // 6 borrows from beyond AL, and that sets the carry flag too,
        // as Intel's description of the instruction has it.
        if self.has_exceptions() && low != 0 && al < 6 {
            self.flags.insert(Flags::CF);
        }
        let result = self.adjust_al(AluOp::Sub, al, low | high);
        self.regs.set8(Reg8::AL, result);
    }

    /// Works out which digits of AL need correcting, and sets the carry
    /// and auxiliary carry flags to say so.
    ///
    /// Returns the correction for the low digit, 6 or 0, and for the high
    /// digit, 60h or 0.
    fn decimal_corrections(&mut self) -> (u8, u8) {
        let al = self.regs.get8(Reg8::AL);

        let half_carry = self.flags.contains(Flags::AF);
        let low = al & 0x0F > 9 || half_carry;
        // Intel gives 99h as the most the high digit test lets through.
        // On the 8088 it is 9Fh when the auxiliary carry flag came in set.
        // The 80286 does as Intel says.
        let limit = if half_carry && !self.has_exceptions() {
            0x9F
        } else {
            0x99
        };
        let high = al > limit || self.flags.contains(Flags::CF);
        self.flags.set(Flags::AF, low);
        self.flags.set(Flags::CF, high);

        (if low { 0x06 } else { 0 }, if high { 0x60 } else { 0 })
    }

    /// Adds a correction to AL or subtracts it, setting the sign, zero,
    /// parity, and overflow flags from that arithmetic while leaving the
    /// two carries as the caller set them.
    fn adjust_al(&mut self, op: AluOp, al: u8, correction: u8) -> u8 {
        let carries = self.flags & (Flags::CF | Flags::AF);
        let result = self.alu(op, Width::Byte, u16::from(al), u16::from(correction));
        self.flags.remove(Flags::CF | Flags::AF);
        self.flags.insert(carries);
        result as u8
    }

    /// Repairs AX after adding two unpacked decimal digits, as `AAA` does.
    ///
    /// If the digit in AL went past 9, the excess is carried into AH. AL is
    /// left holding a single digit, with its high four bits cleared.
    pub(super) fn ascii_adjust_after_add(&mut self) {
        self.ascii_adjust(AluOp::Add);
    }

    /// Repairs AX after subtracting two unpacked decimal digits, as `AAS`
    /// does. A digit that went below 0 borrows from AH.
    pub(super) fn ascii_adjust_after_subtract(&mut self) {
        self.ascii_adjust(AluOp::Sub);
    }

    fn ascii_adjust(&mut self, op: AluOp) {
        let al = self.regs.get8(Reg8::AL);
        let ah = self.regs.get8(Reg8::AH);

        let adjust = al & 0x0F > 9 || self.flags.contains(Flags::AF);
        self.flags.set(Flags::AF | Flags::CF, adjust);

        let correction = if adjust { 6 } else { 0 };
        let result = self.adjust_al(op, al, correction);
        if adjust {
            // The 8088 corrects AL and AH apart. The 80286 corrects
            // AX as one number, so a carry or borrow out of AL
            // reaches AH as well. Its recorded tests show this.
            let carried = u8::from(self.has_exceptions());
            let ah = match op {
                AluOp::Add => ah
                    .wrapping_add(1)
                    .wrapping_add(carried & u8::from(al > 0xF9)),
                _ => ah.wrapping_sub(1).wrapping_sub(carried & u8::from(al < 6)),
            };
            self.regs.set8(Reg8::AH, ah);
        }
        self.regs.set8(Reg8::AL, result & 0x0F);
    }

    /// Combines the two unpacked digits in AH and AL into one binary
    /// number in AL, as `AAD` does, ready to be divided.
    ///
    /// `base` is the number base, which the instruction carries as its
    /// second byte. Assemblers always write 10, but the processor will use
    /// whatever is there.
    pub(super) fn ascii_adjust_before_divide(&mut self, base: u8) {
        let al = self.regs.get8(Reg8::AL);
        let tens = self.regs.get8(Reg8::AH).wrapping_mul(base);

        let result = self.alu(AluOp::Add, Width::Byte, u16::from(al), u16::from(tens));
        self.regs.set8(Reg8::AL, result as u8);
        self.regs.set8(Reg8::AH, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::{CpuModel, Reg16};

    fn cpu_with(ax: u16, flags: Flags) -> Cpu {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.regs.set16(Reg16::AX, ax);
        cpu.flags = flags;
        cpu
    }

    /// Adds two bytes into AL the way `ADD AL, value` would.
    fn add_al(cpu: &mut Cpu, value: u8) {
        let al = cpu.regs.get8(Reg8::AL);
        let sum = cpu.alu(AluOp::Add, Width::Byte, u16::from(al), u16::from(value));
        cpu.regs.set8(Reg8::AL, sum as u8);
    }

    /// Subtracts a byte from AL the way `SUB AL, value` would.
    fn sub_al(cpu: &mut Cpu, value: u8) {
        let al = cpu.regs.get8(Reg8::AL);
        let difference = cpu.alu(AluOp::Sub, Width::Byte, u16::from(al), u16::from(value));
        cpu.regs.set8(Reg8::AL, difference as u8);
    }

    #[test]
    fn daa_repairs_a_low_digit_that_went_past_nine() {
        // 15 + 27 = 42 in decimal. In binary, 15h + 27h = 3Ch.
        let mut cpu = cpu_with(0x0015, Flags::empty());
        add_al(&mut cpu, 0x27);
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x3C);

        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x42);
        assert!(cpu.flags.contains(Flags::AF));
        assert!(!cpu.flags.contains(Flags::CF));
    }

    #[test]
    fn daa_repairs_a_low_digit_that_carried() {
        // 19 + 28 = 47. In binary, 19h + 28h = 41h, with a carry out of
        // the low digit that only the auxiliary carry flag remembers.
        let mut cpu = cpu_with(0x0019, Flags::empty());
        add_al(&mut cpu, 0x28);
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x41);

        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x47);
    }

    #[test]
    fn daa_carries_out_of_the_high_digit() {
        // 75 + 50 = 125, which is 25 and a carry.
        let mut cpu = cpu_with(0x0075, Flags::empty());
        add_al(&mut cpu, 0x50);
        assert_eq!(cpu.regs.get8(Reg8::AL), 0xC5);

        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x25);
        assert!(cpu.flags.contains(Flags::CF));
        assert!(!cpu.flags.contains(Flags::AF));
    }

    #[test]
    fn the_8088_lets_a_high_digit_through_up_to_9f_after_a_half_carry() {
        // 9Ah gets 6 added for its low digit either way. Whether the high
        // digit is then corrected depends on the auxiliary carry coming in.
        let mut cpu = cpu_with(0x009A, Flags::empty());
        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x00);
        assert!(cpu.flags.contains(Flags::CF));

        let mut cpu = cpu_with(0x009A, Flags::AF);
        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0xA0);
        assert!(!cpu.flags.contains(Flags::CF));

        // A0h is past the limit in both cases.
        let mut cpu = cpu_with(0x00A0, Flags::AF);
        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x06);
        assert!(cpu.flags.contains(Flags::CF));

        // DAS has the same limit.
        let mut cpu = cpu_with(0x009A, Flags::AF);
        cpu.decimal_adjust_after_subtract();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x94);
        assert!(!cpu.flags.contains(Flags::CF));
    }

    #[test]
    fn daa_leaves_a_valid_result_alone() {
        // 12 + 34 = 46, with nothing to repair.
        let mut cpu = cpu_with(0x0012, Flags::empty());
        add_al(&mut cpu, 0x34);

        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x46);
        assert!(!cpu.flags.intersects(Flags::CF | Flags::AF));
    }

    #[test]
    fn daa_sets_the_result_flags_from_the_repaired_value() {
        // 99 + 01 = 100, which is 00 and a carry.
        let mut cpu = cpu_with(0x0099, Flags::empty());
        add_al(&mut cpu, 0x01);

        cpu.decimal_adjust_after_add();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x00);
        assert!(
            cpu.flags
                .contains(Flags::ZF | Flags::PF | Flags::CF | Flags::AF)
        );
        assert!(!cpu.flags.contains(Flags::SF));
    }

    #[test]
    fn das_repairs_a_low_digit_that_borrowed() {
        // 42 - 15 = 27. In binary, 42h - 15h = 2Dh.
        let mut cpu = cpu_with(0x0042, Flags::empty());
        sub_al(&mut cpu, 0x15);
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x2D);

        cpu.decimal_adjust_after_subtract();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x27);
        assert!(cpu.flags.contains(Flags::AF));
        assert!(!cpu.flags.contains(Flags::CF));
    }

    #[test]
    fn das_borrows_out_of_the_high_digit() {
        // 25 - 50 = -25, which is 75 and a borrow.
        let mut cpu = cpu_with(0x0025, Flags::empty());
        sub_al(&mut cpu, 0x50);
        assert_eq!(cpu.regs.get8(Reg8::AL), 0xD5);

        cpu.decimal_adjust_after_subtract();
        assert_eq!(cpu.regs.get8(Reg8::AL), 0x75);
        assert!(cpu.flags.contains(Flags::CF));
    }

    #[test]
    fn aaa_carries_a_digit_past_nine_into_ah() {
        // 8 + 5 = 13: a 3 in AL and one more in AH.
        let mut cpu = cpu_with(0x0208, Flags::empty());
        add_al(&mut cpu, 0x05);

        cpu.ascii_adjust_after_add();
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0303);
        assert!(cpu.flags.contains(Flags::CF | Flags::AF));
    }

    #[test]
    fn aaa_works_on_ascii_digits_directly() {
        // '8' + '5' = 6Dh. The high four bits are thrown away, which is
        // what lets a program add the character codes themselves.
        let mut cpu = cpu_with(0x0038, Flags::empty());
        add_al(&mut cpu, 0x35);

        cpu.ascii_adjust_after_add();
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0103);
    }

    #[test]
    fn aaa_leaves_a_single_digit_alone() {
        let mut cpu = cpu_with(0x0203, Flags::empty());
        add_al(&mut cpu, 0x04);

        cpu.ascii_adjust_after_add();
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0207);
        assert!(!cpu.flags.intersects(Flags::CF | Flags::AF));
    }

    #[test]
    fn aas_borrows_from_ah_when_the_digit_went_below_zero() {
        // 13 - 5 = 8: AH holds the ten, and AL goes 3 - 5 = FEh.
        let mut cpu = cpu_with(0x0103, Flags::empty());
        sub_al(&mut cpu, 0x05);

        cpu.ascii_adjust_after_subtract();
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0008);
        assert!(cpu.flags.contains(Flags::CF | Flags::AF));
    }

    #[test]
    fn aas_leaves_a_single_digit_alone() {
        let mut cpu = cpu_with(0x0109, Flags::empty());
        sub_al(&mut cpu, 0x04);

        cpu.ascii_adjust_after_subtract();
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0105);
        assert!(!cpu.flags.intersects(Flags::CF | Flags::AF));
    }

    #[test]
    fn aad_turns_two_digits_into_one_binary_number() {
        // The digits 4 and 2 become 42.
        let mut cpu = cpu_with(0x0402, Flags::empty());

        cpu.ascii_adjust_before_divide(10);
        assert_eq!(cpu.regs.get16(Reg16::AX), 42);
        assert!(!cpu.flags.intersects(Flags::ZF | Flags::SF));
    }

    #[test]
    fn aad_uses_whatever_base_it_is_given() {
        // In base 16, the digits 4 and 2 are 42h.
        let mut cpu = cpu_with(0x0402, Flags::empty());

        cpu.ascii_adjust_before_divide(16);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0042);
    }

    #[test]
    fn aad_keeps_only_a_byte() {
        // 25 * 10 + 9 = 259, which wraps to 3 with a carry.
        let mut cpu = cpu_with(0x1909, Flags::empty());

        cpu.ascii_adjust_before_divide(10);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0003);
        assert!(cpu.flags.contains(Flags::CF));
    }
}
