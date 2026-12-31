//! The shape of a frame in time.
//!
//! A picture is more than the dots that are shown. The beam draws a
//! line, runs on past the right edge, and flies back; at the bottom it
//! runs on past the last line and then goes back to the top. So a line
//! is longer than the part of it on the screen, and a frame has more
//! lines than the picture does. How much longer is set by the CRT
//! controller's timing registers, and how fast the dots go by is set by
//! which of the card's two crystals the miscellaneous output register
//! picks. Together they give the number of frames in a second: about
//! seventy in the modes with 350 or 400 lines, and about sixty in the
//! ones with 480.
//!
//! This follows the FreeVGA Project's "CRT Controller Registers" page
//! (horizontal total, end horizontal display, vertical total, overflow,
//! vertical retrace start and end, vertical display end), "Sequencer
//! Registers" (clocking mode) and "External Registers" (the clock
//! select bits of the miscellaneous output register).
//!
//! Three things the registers can ask for are not done:
//!
//! - The horizontal retrace and both blanking periods are not kept
//!   track of. The status register reports only whether the picture is
//!   being drawn, and the vertical retrace.
//! - The two clock select settings that pick a clock from outside the
//!   card are taken as the 25.175 MHz one. A plain VGA has nothing
//!   plugged in there.
//! - Registers that have not been set, or that describe a frame the
//!   vertical retrace never starts in, are not obeyed: the adapter
//!   keeps the timing of the 80-column text mode instead, so that
//!   frames always go by.

/// How many cycles of the processor's clock the two dot counts below
/// are for.
///
/// The processor's clock is a third of the PC's 14.31818 MHz crystal,
/// which is exactly 105/22 MHz. The adapter has two crystals of its
/// own, 25.175 MHz and 28.322 MHz. That makes 25.175 * 22 / 105 or
/// 28.322 * 22 / 105 dots to a cycle, a little over five or a little
/// under six, and 52,500 cycles is the smallest count that makes both
/// come out in whole dots.
pub const PER_CYCLES: u64 = 52_500;
const DOTS_AT_25_MHZ: u64 = 276_925;
const DOTS_AT_28_MHZ: u64 = 311_542;

/// The two bits of the miscellaneous output register that choose the
/// clock, and the value of them that chooses the faster crystal.
const MISC_CLOCK_SHIFT: u8 = 2;
const MISC_CLOCK_MASK: u8 = 0b11;
const CLOCK_28_MHZ: u8 = 1;

/// In the sequencer's clocking mode register: a character is eight
/// dots wide and not nine, and each dot lasts two ticks of the clock.
const CLOCKING_8_DOTS: u8 = 0x01;
const CLOCKING_HALF_DOT_CLOCK: u8 = 0x08;

/// The CRT controller's timing registers.
const HORIZONTAL_TOTAL: usize = 0x00;
const HORIZONTAL_DISPLAY_END: usize = 0x01;
const VERTICAL_TOTAL: usize = 0x06;
const OVERFLOW: usize = 0x07;
const VERTICAL_RETRACE_START: usize = 0x10;
const VERTICAL_RETRACE_END: usize = 0x11;
const VERTICAL_DISPLAY_END: usize = 0x12;

/// The overflow register holds the ninth and tenth bits of three line
/// numbers that do not fit in a byte.
const OVERFLOW_TOTAL: (u8, u8) = (0x01, 0x20);
const OVERFLOW_DISPLAY_END: (u8, u8) = (0x02, 0x40);
const OVERFLOW_RETRACE_START: (u8, u8) = (0x04, 0x80);

/// The horizontal total register holds five less than the number of
/// characters in a line, and the vertical total two less than the
/// number of lines in a frame.
const HORIZONTAL_TOTAL_SHORT_BY: u64 = 5;
const VERTICAL_TOTAL_SHORT_BY: u64 = 2;

/// The vertical retrace end register holds only the low four bits of
/// the line on which the retrace ends.
const RETRACE_END_MASK: u64 = 0x0F;

/// How a frame is laid out in time. Lengths across are in ticks of the
/// dot clock, so a dot that lasts two ticks counts as two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How many ticks of the dot clock go by in [`PER_CYCLES`] cycles.
    pub dots: u64,
    /// How long a line is, counting the part off the edge of the
    /// screen, and how much of it is shown.
    pub line: u64,
    pub shown: u64,
    /// How many lines make a frame, and how many of them are shown.
    pub lines: u64,
    pub shown_lines: u64,
    /// The line on which the vertical retrace starts, and how many
    /// lines it lasts.
    pub retrace_start: u64,
    pub retrace_lines: u64,
}

impl Default for Timing {
    /// The 80-column text mode: 900 dots to a line, of which 720 are
    /// shown, and 449 lines to a frame, of which 400 are shown, on the
    /// 28.322 MHz clock.
    fn default() -> Self {
        Self {
            dots: DOTS_AT_28_MHZ,
            line: 900,
            shown: 720,
            lines: 449,
            shown_lines: 400,
            retrace_start: 412,
            retrace_lines: 2,
        }
    }
}

impl Timing {
    /// Works the timing out from the miscellaneous output register, the
    /// sequencer's clocking mode register and the CRT controller's
    /// registers.
    pub fn from_registers(misc_output: u8, clocking: u8, crtc: &[u8]) -> Self {
        let overflow = crtc[OVERFLOW];
        let with_overflow = |low: usize, (bit_8, bit_9): (u8, u8)| {
            let mut value = u64::from(crtc[low]);
            if overflow & bit_8 != 0 {
                value |= 0x100;
            }
            if overflow & bit_9 != 0 {
                value |= 0x200;
            }
            value
        };

        let horizontal_total = u64::from(crtc[HORIZONTAL_TOTAL]);
        let vertical_total = with_overflow(VERTICAL_TOTAL, OVERFLOW_TOTAL);
        if horizontal_total == 0 || vertical_total == 0 {
            return Self::default();
        }

        let cell = if clocking & CLOCKING_8_DOTS != 0 {
            8
        } else {
            9
        };
        let stretch = if clocking & CLOCKING_HALF_DOT_CLOCK != 0 {
            2
        } else {
            1
        };
        let character = cell * stretch;

        let lines = vertical_total + VERTICAL_TOTAL_SHORT_BY;
        let retrace_start = with_overflow(VERTICAL_RETRACE_START, OVERFLOW_RETRACE_START);
        if retrace_start >= lines {
            return Self::default();
        }

        // The retrace ends on the first line after its start whose low
        // four bits match the register. Nothing I have read says what
        // happens when the start's own low bits match; I take it that
        // the retrace then lasts the full sixteen lines.
        let retrace_end = u64::from(crtc[VERTICAL_RETRACE_END]) & RETRACE_END_MASK;
        let retrace_lines = match retrace_end.wrapping_sub(retrace_start) & RETRACE_END_MASK {
            0 => RETRACE_END_MASK + 1,
            lines => lines,
        };

        let clock = misc_output >> MISC_CLOCK_SHIFT & MISC_CLOCK_MASK;
        Self {
            dots: if clock == CLOCK_28_MHZ {
                DOTS_AT_28_MHZ
            } else {
                DOTS_AT_25_MHZ
            },
            line: (horizontal_total + HORIZONTAL_TOTAL_SHORT_BY) * character,
            // Both ends are the number of the last one shown, so there
            // is one more than they say.
            shown: (u64::from(crtc[HORIZONTAL_DISPLAY_END]) + 1) * character,
            lines,
            shown_lines: with_overflow(VERTICAL_DISPLAY_END, OVERFLOW_DISPLAY_END) + 1,
            retrace_start,
            retrace_lines,
        }
    }

    /// How many ticks of the dot clock make a frame.
    pub fn frame(&self) -> u64 {
        self.line * self.lines
    }

    /// Whether the vertical retrace is on while the beam is on `line`.
    pub fn in_retrace(&self, line: u64) -> bool {
        // The retrace may run on past the bottom of the frame and into
        // the top of the next one.
        (line + self.lines - self.retrace_start) % self.lines < self.retrace_lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CRT controller as the BIOS sets it for the 80-column text
    /// mode, mode 03h.
    const TEXT: [u8; 25] = [
        0x5F, 0x4F, 0x50, 0x82, 0x55, 0x81, 0xBF, 0x1F, 0x00, 0x4F, 0x0D, 0x0E, 0x00, 0x00, 0x00,
        0x00, 0x9C, 0x8E, 0x8F, 0x28, 0x1F, 0x96, 0xB9, 0xA3, 0xFF,
    ];

    /// The same for 640x480 in sixteen colors, mode 12h.
    const LINES_480: [u8; 25] = [
        0x5F, 0x4F, 0x50, 0x82, 0x54, 0x80, 0x0B, 0x3E, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xEA, 0x8C, 0xDF, 0x28, 0x00, 0xE7, 0x04, 0xE3, 0xFF,
    ];

    /// The same for 320x200 in sixteen colors, mode 0Dh, where every
    /// dot lasts two ticks of the clock.
    const DOTS_320: [u8; 25] = [
        0x2D, 0x27, 0x28, 0x90, 0x2B, 0x80, 0xBF, 0x1F, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x9C, 0x8E, 0x8F, 0x14, 0x00, 0x96, 0xB9, 0xE3, 0xFF,
    ];

    /// How many frames go by in a hundred seconds.
    fn frames_in_100_seconds(timing: &Timing) -> u64 {
        // At 105/22 MHz, a hundred seconds is 10,500,000,000 / 22
        // cycles.
        10_500_000_000 * timing.dots / 22 / PER_CYCLES / timing.frame()
    }

    #[test]
    fn registers_that_were_never_set_give_the_text_mode() {
        assert_eq!(Timing::from_registers(0, 0, &[0; 25]), Timing::default());
    }

    #[test]
    fn the_text_mode_as_the_bios_sets_it_is_what_was_assumed() {
        assert_eq!(Timing::from_registers(0x67, 0x00, &TEXT), Timing::default());
    }

    #[test]
    fn the_text_mode_comes_seventy_times_a_second() {
        let timing = Timing::from_registers(0x67, 0x00, &TEXT);
        assert_eq!(frames_in_100_seconds(&timing), 7_008);
    }

    #[test]
    fn a_480_line_mode_comes_sixty_times_a_second() {
        let timing = Timing::from_registers(0xE3, 0x01, &LINES_480);

        assert_eq!(timing.dots, DOTS_AT_25_MHZ);
        assert_eq!((timing.line, timing.shown), (800, 640));
        assert_eq!((timing.lines, timing.shown_lines), (525, 480));
        assert_eq!((timing.retrace_start, timing.retrace_lines), (490, 2));
        assert_eq!(frames_in_100_seconds(&timing), 5_994);
    }

    #[test]
    fn a_dot_that_lasts_two_ticks_counts_as_two() {
        let timing = Timing::from_registers(0x63, 0x09, &DOTS_320);

        assert_eq!((timing.line, timing.shown), (800, 640));
        assert_eq!((timing.lines, timing.shown_lines), (449, 400));
        assert_eq!(frames_in_100_seconds(&timing), 7_008);
    }

    #[test]
    fn the_clock_bits_choose_between_the_two_crystals() {
        let dots = |misc| Timing::from_registers(misc, 0, &TEXT).dots;

        assert_eq!(dots(0b0000), DOTS_AT_25_MHZ);
        assert_eq!(dots(0b0100), DOTS_AT_28_MHZ);
        // Nothing is plugged in where the other two settings look.
        assert_eq!(dots(0b1000), DOTS_AT_25_MHZ);
        assert_eq!(dots(0b1100), DOTS_AT_25_MHZ);
    }

    #[test]
    fn a_frame_with_no_retrace_in_it_is_not_obeyed() {
        let mut crtc = TEXT;
        // The retrace would start on line 924 of 449.
        crtc[OVERFLOW] |= 0x80;

        assert_eq!(Timing::from_registers(0x67, 0, &crtc), Timing::default());
    }

    #[test]
    fn the_retrace_lasts_until_the_low_bits_of_the_line_match() {
        let mut crtc = TEXT;
        crtc[VERTICAL_RETRACE_END] = 0x83;
        let timing = Timing::from_registers(0x67, 0, &crtc);

        // From line 412, which is 19Ch, to line 419, which is 1A3h.
        assert_eq!(timing.retrace_lines, 7);
        assert!(!timing.in_retrace(411));
        assert!(timing.in_retrace(412));
        assert!(timing.in_retrace(418));
        assert!(!timing.in_retrace(419));
    }

    #[test]
    fn a_retrace_can_run_on_into_the_top_of_the_next_frame() {
        let mut crtc = TEXT;
        // Start on line 446 of 449, 1BEh, and end where the low bits
        // are 2: four lines on, which is line 1 of the next frame.
        crtc[VERTICAL_RETRACE_START] = 0xBE;
        crtc[VERTICAL_RETRACE_END] = 0x82;
        let timing = Timing::from_registers(0x67, 0, &crtc);

        assert_eq!(timing.retrace_lines, 4);
        assert!(timing.in_retrace(448));
        assert!(timing.in_retrace(0));
        assert!(!timing.in_retrace(1));
    }
}
