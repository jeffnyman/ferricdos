//! The FLAGS register of the 8086 family.
//!
//! The bit positions follow the flag register description in Intel's
//! iAPX 86/88, 186/188 User's Manual. The bits that always read as set come
//! from Intel application note AP-485, which uses them to tell these
//! processors apart from later ones.

use bitflags::bitflags;

bitflags! {
    /// The nine flags an 8086-family processor defines.
    ///
    /// Only the defined flags are stored. The fixed bits that surround them
    /// are added back by [`Flags::image`] when the register is observed.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Flags: u16 {
        /// Carry.
        const CF = 1 << 0;
        /// Parity of the low byte of a result.
        const PF = 1 << 2;
        /// Auxiliary carry, out of bit 3.
        const AF = 1 << 4;
        /// Zero.
        const ZF = 1 << 6;
        /// Sign.
        const SF = 1 << 7;
        /// Trap, which single-steps the processor.
        const TF = 1 << 8;
        /// Interrupt enable.
        const IF = 1 << 9;
        /// Direction of string operations.
        const DF = 1 << 10;
        /// Overflow.
        const OF = 1 << 11;
    }
}

impl Flags {
    /// Bits that read as 1 no matter what was written: bit 1 and bits 12-15.
    const ALWAYS_SET: u16 = 0xF002;

    /// Builds the flags from a 16-bit value, as `POPF` or `IRET` would.
    ///
    /// Bits that do not correspond to a defined flag are dropped.
    pub fn from_image(image: u16) -> Self {
        Self::from_bits_truncate(image)
    }

    /// The 16-bit value a program sees, as `PUSHF` would store it.
    pub fn image(self) -> u16 {
        self.bits() | Self::ALWAYS_SET
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_flags_still_show_the_fixed_bits() {
        assert_eq!(Flags::empty().image(), 0xF002);
    }

    #[test]
    fn every_flag_set_gives_a_full_image() {
        assert_eq!(Flags::all().image(), 0xFFD7);
    }

    #[test]
    fn undefined_bits_are_dropped_on_load() {
        // Bits 3 and 5 are not flags, so writing them has no effect.
        assert_eq!(Flags::from_image(0x0028), Flags::empty());
        assert_eq!(Flags::from_image(0xFFFF), Flags::all());
    }

    #[test]
    fn image_round_trips_the_defined_flags() {
        let flags = Flags::CF | Flags::ZF | Flags::DF;
        assert_eq!(Flags::from_image(flags.image()), flags);
    }

    #[test]
    fn flags_sit_at_their_documented_positions() {
        assert_eq!(Flags::CF.bits(), 0x0001);
        assert_eq!(Flags::PF.bits(), 0x0004);
        assert_eq!(Flags::AF.bits(), 0x0010);
        assert_eq!(Flags::ZF.bits(), 0x0040);
        assert_eq!(Flags::SF.bits(), 0x0080);
        assert_eq!(Flags::TF.bits(), 0x0100);
        assert_eq!(Flags::IF.bits(), 0x0200);
        assert_eq!(Flags::DF.bits(), 0x0400);
        assert_eq!(Flags::OF.bits(), 0x0800);
    }
}
