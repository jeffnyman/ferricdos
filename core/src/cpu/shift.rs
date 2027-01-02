//! Shifts and rotates.
//!
//! A shift slides the bits of a value left or right, dropping what falls
//! off the end. A rotate feeds what falls off back in at the other end,
//! either directly or by way of the carry flag. This follows the
//! descriptions of the shift and rotate instructions in Intel's
//! iAPX 86/88, 186/188 User's Manual.
//!
//! Intel leaves the overflow flag undefined when the count is more than
//! one, and the auxiliary carry undefined after any shift. What the 8088
//! really does with them, and the undocumented instruction in this group,
//! come from the notes on undefined flags that accompany the
//! SingleStepTests 8088 suite, which were worked out from the chip itself.

use super::alu::AluOp;
use super::modrm::Width;
use super::{Cpu, CpuModel, Flags};

/// One of the eight operations in the shift and rotate group.
///
/// They are numbered as the ModR/M reg field encodes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShiftOp {
    /// Rotate left. The bit that leaves the top comes back in at the bottom.
    Rol,
    /// Rotate right. The bit that leaves the bottom comes back in at the top.
    Ror,
    /// Rotate left through the carry flag, which acts as one extra bit.
    Rcl,
    /// Rotate right through the carry flag.
    Rcr,
    /// Shift left, filling with zeros. Each step doubles the value.
    Shl,
    /// Shift right, filling with zeros. Each step halves an unsigned value.
    Shr,
    /// Set every bit. This one is not documented. It sits in the slot the
    /// group leaves empty, and on the 8088 it fills the operand with ones.
    Setmo,
    /// Shift right, filling with copies of the sign bit. Each step halves
    /// a signed value, rounding down.
    Sar,
}

impl ShiftOp {
    /// The operation a 3-bit instruction field selects. Higher bits are
    /// ignored.
    pub(super) fn from_encoding(bits: u8) -> Self {
        match bits & 7 {
            0 => Self::Rol,
            1 => Self::Ror,
            2 => Self::Rcl,
            3 => Self::Rcr,
            4 => Self::Shl,
            5 => Self::Shr,
            6 => Self::Setmo,
            _ => Self::Sar,
        }
    }
}

impl Cpu {
    /// Shifts or rotates a value by `count` positions, sets the flags, and
    /// returns the result.
    ///
    /// A count of zero changes nothing, flags included.
    ///
    /// The work is done one position at a time, as the 8088 does it. That
    /// is slower than computing the answer directly, but it gets the flags
    /// right for any count without special cases: they are simply whatever
    /// the last step left.
    ///
    /// The 8088 uses the whole count, so it will dutifully shift a byte
    /// 255 times. The 80186 looks at only the low five bits.
    pub(super) fn shift(&mut self, op: ShiftOp, width: Width, value: u16, count: u8) -> u16 {
        let count = match self.model {
            CpuModel::Intel8088 => count,
            CpuModel::Intel80186 | CpuModel::Intel80286 => count & 0x1F,
        };

        let mut value = u32::from(value) & width.mask();
        for _ in 0..count {
            value = self.shift_once(op, width, value);
        }
        value as u16
    }

    /// Shifts or rotates a value by one position.
    fn shift_once(&mut self, op: ShiftOp, width: Width, value: u32) -> u32 {
        let top = width.bits() - 1;
        let carry_in = u32::from(self.flags.contains(Flags::CF));
        let top_bit = value >> top & 1;
        let bottom_bit = value & 1;

        match op {
            ShiftOp::Rol | ShiftOp::Rcl => {
                let fill = if op == ShiftOp::Rol {
                    top_bit
                } else {
                    carry_in
                };
                let result = (value << 1 | fill) & width.mask();
                self.flags.set(Flags::CF, top_bit != 0);
                // Overflow: the sign bit is not what it was. The old sign
                // bit is now in the carry flag.
                self.flags.set(Flags::OF, result >> top & 1 != top_bit);
                result
            }
            ShiftOp::Ror | ShiftOp::Rcr => {
                let fill = if op == ShiftOp::Ror {
                    bottom_bit
                } else {
                    carry_in
                };
                let result = value >> 1 | fill << top;
                self.flags.set(Flags::CF, bottom_bit != 0);
                // Overflow: the sign bit is not what it was. The old sign
                // bit is now one place down.
                self.flags.set(Flags::OF, fill != top_bit);
                result
            }
            // Shifting left one place is adding a value to itself, and the
            // 8088 sets every flag exactly as that addition would.
            ShiftOp::Shl => {
                let value = value as u16;
                u32::from(self.alu(AluOp::Add, width, value, value))
            }
            ShiftOp::Shr | ShiftOp::Sar => {
                let fill = if op == ShiftOp::Sar { top_bit } else { 0 };
                let result = value >> 1 | fill << top;
                self.flags.set(Flags::CF, bottom_bit != 0);
                // Overflow: the sign bit is not what it was. SAR keeps the
                // sign, so it can never overflow.
                self.flags.set(Flags::OF, fill != top_bit);
                self.flags.remove(Flags::AF);
                self.set_result_flags(width, result);
                result
            }
            // All ones, with the flags an OR that produced it would leave.
            ShiftOp::Setmo => u32::from(self.alu(AluOp::Or, width, 0xFFFF, 0xFFFF)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ShiftOp::*;
    use Width::{Byte, Word};

    const CF: Flags = Flags::CF;
    const PF: Flags = Flags::PF;
    const AF: Flags = Flags::AF;
    const ZF: Flags = Flags::ZF;
    const SF: Flags = Flags::SF;
    const OF: Flags = Flags::OF;
    const NONE: Flags = Flags::empty();

    /// Runs one operation on an 8088 starting from the given flags, and
    /// returns the result with the flags it left.
    fn run(op: ShiftOp, width: Width, value: u16, count: u8, flags: Flags) -> (u16, Flags) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.flags = flags;
        let result = cpu.shift(op, width, value, count);
        (result, cpu.flags)
    }

    #[test]
    fn operations_are_numbered_as_instructions_encode_them() {
        let order = [Rol, Ror, Rcl, Rcr, Shl, Shr, Setmo, Sar];
        for (bits, op) in order.into_iter().enumerate() {
            assert_eq!(ShiftOp::from_encoding(bits as u8), op);
        }
        assert_eq!(ShiftOp::from_encoding(0b1111_1100), Shl);
    }

    #[test]
    fn a_count_of_zero_changes_nothing() {
        let flags = CF | OF | AF | ZF;
        for op in [Rol, Ror, Rcl, Rcr, Shl, Shr, Setmo, Sar] {
            assert_eq!(run(op, Byte, 0x81, 0, flags), (0x81, flags), "{op:?}");
        }
    }

    #[test]
    fn shl_moves_the_top_bit_into_carry() {
        // 81 -> 02. The sign changed, so overflow is set.
        assert_eq!(run(Shl, Byte, 0x81, 1, NONE), (0x02, CF | OF));
        // 40 -> 80. Nothing fell off, but the sign changed.
        assert_eq!(run(Shl, Byte, 0x40, 1, CF), (0x80, OF | SF));
        // 01 -> 02. Nothing to report.
        assert_eq!(run(Shl, Byte, 0x01, 1, CF | OF), (0x02, NONE));
    }

    #[test]
    fn shl_sets_auxiliary_carry_as_an_addition_would() {
        // 08 + 08 = 10 carries out of the low four bits.
        assert_eq!(run(Shl, Byte, 0x08, 1, NONE), (0x10, AF));
    }

    #[test]
    fn shl_by_several_leaves_the_flags_of_the_last_step() {
        // 0001 shifted 15 places is 8000. The last step took 4000 to 8000.
        assert_eq!(run(Shl, Word, 0x0001, 15, NONE), (0x8000, OF | SF | PF));
        // One more pushes the bit out into carry.
        assert_eq!(
            run(Shl, Word, 0x0001, 16, NONE),
            (0x0000, CF | OF | ZF | PF)
        );
        // And after that there is nothing left to shift.
        assert_eq!(run(Shl, Word, 0x0001, 17, NONE), (0x0000, ZF | PF));
    }

    #[test]
    fn shr_moves_the_bottom_bit_into_carry_and_fills_with_zero() {
        // 81 -> 40. Overflow reports that the sign bit was lost.
        assert_eq!(run(Shr, Byte, 0x81, 1, NONE), (0x40, CF | OF));
        // 02 -> 01.
        assert_eq!(run(Shr, Byte, 0x02, 1, CF | OF), (0x01, NONE));
        // 8000 -> 4000 for a word. The low byte is zero, so parity is even.
        assert_eq!(run(Shr, Word, 0x8000, 1, NONE), (0x4000, OF | PF));
    }

    #[test]
    fn shr_by_several_always_clears_overflow() {
        // By the second step the sign bit is already gone.
        assert_eq!(run(Shr, Byte, 0x80, 2, OF), (0x20, NONE));
    }

    #[test]
    fn right_shifts_clear_auxiliary_carry() {
        assert_eq!(run(Shr, Byte, 0x10, 1, AF), (0x08, NONE));
        assert_eq!(run(Sar, Byte, 0x10, 1, AF), (0x08, NONE));
    }

    #[test]
    fn sar_fills_with_the_sign_bit() {
        // -127 halves to -64, rounding down. C0 has two bits set.
        assert_eq!(run(Sar, Byte, 0x81, 1, OF), (0xC0, CF | SF | PF));
        // A positive number shifts like SHR.
        assert_eq!(run(Sar, Byte, 0x40, 1, NONE), (0x20, NONE));
        // The sign bit of a word is bit 15.
        assert_eq!(run(Sar, Word, 0x8000, 1, NONE), (0xC000, SF | PF));
    }

    #[test]
    fn sar_of_a_negative_number_ends_at_minus_one() {
        assert_eq!(run(Sar, Byte, 0x80, 7, NONE), (0xFF, SF | PF));
        assert_eq!(run(Sar, Byte, 0x80, 200, NONE), (0xFF, CF | SF | PF));
    }

    #[test]
    fn the_8088_uses_the_whole_count_and_the_80186_only_five_bits() {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        assert_eq!(cpu.shift(Shl, Word, 0x0001, 33), 0x0000);

        // 33 is 1 once only five bits count.
        let mut cpu = Cpu::new(CpuModel::Intel80186);
        assert_eq!(cpu.shift(Shl, Word, 0x0001, 33), 0x0002);

        // And 32 is no shift at all, so the flags stay as they were.
        let mut cpu = Cpu::new(CpuModel::Intel80186);
        cpu.flags = CF | ZF;
        assert_eq!(cpu.shift(Shl, Word, 0x0001, 32), 0x0001);
        assert_eq!(cpu.flags, CF | ZF);
    }

    #[test]
    fn rol_brings_the_top_bit_around_to_the_bottom() {
        // 81 -> 03. The bit also goes to carry, and the sign changed.
        assert_eq!(run(Rol, Byte, 0x81, 1, NONE), (0x03, CF | OF));
        // 40 -> 80.
        assert_eq!(run(Rol, Byte, 0x40, 1, CF), (0x80, OF));
        // 8001 -> 0003 for a word.
        assert_eq!(run(Rol, Word, 0x8001, 1, NONE), (0x0003, CF | OF));
    }

    #[test]
    fn ror_brings_the_bottom_bit_around_to_the_top() {
        // 01 -> 80.
        assert_eq!(run(Ror, Byte, 0x01, 1, NONE), (0x80, CF | OF));
        // 80 -> 40. The sign changed.
        assert_eq!(run(Ror, Byte, 0x80, 1, CF), (0x40, OF));
        // 03 -> 81, then 81 -> C0. On the second step the sign stays put.
        assert_eq!(run(Ror, Byte, 0x03, 2, NONE), (0xC0, CF));
    }

    #[test]
    fn rotating_by_the_width_gives_the_value_back() {
        assert_eq!(run(Rol, Byte, 0xA5, 8, NONE).0, 0xA5);
        assert_eq!(run(Ror, Byte, 0xA5, 8, NONE).0, 0xA5);
        assert_eq!(run(Rol, Word, 0x1234, 16, NONE).0, 0x1234);
        assert_eq!(run(Ror, Word, 0x1234, 16, NONE).0, 0x1234);
    }

    #[test]
    fn rcl_rotates_through_the_carry_flag() {
        // The top bit goes out to carry and nothing comes in.
        assert_eq!(run(Rcl, Byte, 0x80, 1, NONE), (0x00, CF | OF));
        // The old carry comes in at the bottom.
        assert_eq!(run(Rcl, Byte, 0x00, 1, CF), (0x01, NONE));
        assert_eq!(run(Rcl, Word, 0x4000, 1, CF), (0x8001, OF));
    }

    #[test]
    fn rcr_rotates_through_the_carry_flag() {
        // The bottom bit goes out to carry and nothing comes in.
        assert_eq!(run(Rcr, Byte, 0x01, 1, NONE), (0x00, CF));
        // The old carry comes in at the top, which changes the sign.
        assert_eq!(run(Rcr, Byte, 0x00, 1, CF), (0x80, OF));
        assert_eq!(run(Rcr, Word, 0x0002, 1, CF), (0x8001, OF));
    }

    #[test]
    fn rotating_through_carry_takes_one_more_step_to_come_back() {
        // The carry flag is a ninth bit, so nine steps make a full turn.
        // The carry flag comes back around too.
        for carry in [NONE, CF] {
            let (result, flags) = run(Rcl, Byte, 0xA5, 9, carry);
            assert_eq!((result, flags & CF), (0xA5, carry));
            let (result, flags) = run(Rcr, Byte, 0xA5, 9, carry);
            assert_eq!((result, flags & CF), (0xA5, carry));
            let (result, flags) = run(Rcl, Word, 0x1234, 17, carry);
            assert_eq!((result, flags & CF), (0x1234, carry));
        }
    }

    #[test]
    fn rotates_leave_the_result_flags_alone() {
        let untouched = SF | ZF | AF | PF;
        for op in [Rol, Ror, Rcl, Rcr] {
            let (_, flags) = run(op, Byte, 0x00, 1, untouched);
            assert_eq!(flags, untouched, "{op:?}");
        }
    }

    #[test]
    fn setmo_sets_every_bit() {
        assert_eq!(
            run(Setmo, Byte, 0x12, 1, CF | OF | AF | ZF),
            (0xFF, SF | PF)
        );
        assert_eq!(run(Setmo, Word, 0x0000, 1, NONE), (0xFFFF, SF | PF));
        // Any count but zero does the same.
        assert_eq!(run(Setmo, Byte, 0x12, 5, NONE), (0xFF, SF | PF));
    }
}
