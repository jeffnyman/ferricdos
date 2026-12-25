//! Conditions for conditional jumps.
//!
//! The sixteen conditions and the flags each one tests come from the
//! conditional jump table in Intel's iAPX 86/88, 186/188 User's Manual.

use super::{Cpu, Flags};

impl Cpu {
    /// Whether a condition holds, given its 4-bit encoding.
    ///
    /// The upper three bits choose one of eight tests on the flags. The
    /// lowest bit inverts it, so the conditions come in opposite pairs.
    pub(super) fn condition(&self, code: u8) -> bool {
        let flag = |flag| self.flags.contains(flag);
        // Signed "less than": the sign of the result is wrong only when the
        // subtraction overflowed, so the two flags disagree.
        let less = flag(Flags::SF) != flag(Flags::OF);

        let holds = match (code >> 1) & 7 {
            0 => flag(Flags::OF),
            1 => flag(Flags::CF),
            2 => flag(Flags::ZF),
            3 => flag(Flags::CF) || flag(Flags::ZF),
            4 => flag(Flags::SF),
            5 => flag(Flags::PF),
            6 => less,
            _ => less || flag(Flags::ZF),
        };

        holds != (code & 1 == 1)
    }

    /// Moves `IP` by a signed displacement, wrapping within the code segment.
    pub(super) fn jump_relative(&mut self, displacement: u16) {
        self.ip = self.ip.wrapping_add(displacement);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    fn holds(code: u8, flags: Flags) -> bool {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.flags = flags;
        cpu.condition(code)
    }

    const NONE: Flags = Flags::empty();

    #[test]
    fn the_single_flag_conditions() {
        // (code, flag): the condition holds when the flag is set, and the
        // next code up holds when it is clear.
        let pairs = [
            (0x0, Flags::OF), // JO / JNO
            (0x2, Flags::CF), // JB / JAE
            (0x4, Flags::ZF), // JE / JNE
            (0x8, Flags::SF), // JS / JNS
            (0xA, Flags::PF), // JP / JNP
        ];

        for (code, flag) in pairs {
            assert!(holds(code, flag), "code {code:X}");
            assert!(!holds(code, NONE), "code {code:X}");
            assert!(!holds(code + 1, flag), "code {:X}", code + 1);
            assert!(holds(code + 1, NONE), "code {:X}", code + 1);
            // No other flag has any say.
            assert!(!holds(code, Flags::all() - flag), "code {code:X}");
        }
    }

    #[test]
    fn below_or_equal_and_above() {
        // JBE (6) holds if carry or zero is set; JA (7) if neither is.
        assert!(holds(0x6, Flags::CF));
        assert!(holds(0x6, Flags::ZF));
        assert!(holds(0x6, Flags::CF | Flags::ZF));
        assert!(!holds(0x6, NONE));

        assert!(holds(0x7, NONE));
        assert!(!holds(0x7, Flags::CF));
        assert!(!holds(0x7, Flags::ZF));
    }

    #[test]
    fn less_and_greater_or_equal() {
        // JL (C) holds when sign and overflow differ; JGE (D) when they match.
        assert!(holds(0xC, Flags::SF));
        assert!(holds(0xC, Flags::OF));
        assert!(!holds(0xC, NONE));
        assert!(!holds(0xC, Flags::SF | Flags::OF));

        assert!(holds(0xD, NONE));
        assert!(holds(0xD, Flags::SF | Flags::OF));
        assert!(!holds(0xD, Flags::SF));
        assert!(!holds(0xD, Flags::OF));
    }

    #[test]
    fn less_or_equal_and_greater() {
        // JLE (E) holds when zero is set or sign and overflow differ.
        assert!(holds(0xE, Flags::ZF));
        assert!(holds(0xE, Flags::SF));
        assert!(holds(0xE, Flags::OF));
        assert!(holds(0xE, Flags::ZF | Flags::SF | Flags::OF));
        assert!(!holds(0xE, NONE));
        assert!(!holds(0xE, Flags::SF | Flags::OF));

        // JG (F) is the opposite.
        assert!(holds(0xF, NONE));
        assert!(holds(0xF, Flags::SF | Flags::OF));
        assert!(!holds(0xF, Flags::ZF));
        assert!(!holds(0xF, Flags::SF));
    }

    #[test]
    fn every_condition_is_the_opposite_of_its_neighbor() {
        // Walk every combination of the five flags the conditions test.
        let tested = [Flags::OF, Flags::CF, Flags::ZF, Flags::SF, Flags::PF];
        for bits in 0..32u8 {
            let mut flags = NONE;
            for (position, flag) in tested.into_iter().enumerate() {
                if bits & (1 << position) != 0 {
                    flags |= flag;
                }
            }
            for code in (0..16).step_by(2) {
                assert_ne!(holds(code, flags), holds(code + 1, flags));
            }
        }
    }

    #[test]
    fn only_the_low_four_bits_of_the_code_matter() {
        assert!(holds(0x74, Flags::ZF));
        assert!(holds(0x75, NONE));
    }

    #[test]
    fn a_relative_jump_wraps_within_the_code_segment() {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        cpu.ip = 0xFFF0;
        cpu.jump_relative(0x0020);
        assert_eq!(cpu.ip, 0x0010);

        // A negative displacement, as a sign-extended word.
        cpu.jump_relative(0xFFE0);
        assert_eq!(cpu.ip, 0xFFF0);
    }
}
