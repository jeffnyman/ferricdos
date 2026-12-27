//! The time of day.
//!
//! An XT has no clock chip. What it has is the timer's first counter,
//! which the BIOS sets to interrupt 18.2 times a second, and a routine
//! that adds one to a count in the BIOS data area each time it does.
//! That count of ticks since midnight is the only time the machine
//! knows. The operating system asks for the date and time when it
//! starts, sets the count from the answer, and works the time out from
//! the count from then on.
//!
//! This follows the descriptions of interrupts 8 and 1Ah in IBM's
//! Technical Reference for the Personal Computer XT and in Ralf Brown's
//! Interrupt List.
//!
//! One thing the real routine does is left out. It also counts down to
//! switching off the diskette drive's motor, and there is no diskette
//! drive.

use super::data_area;
use crate::memory::Memory;

/// How many ticks there are in 24 hours. The timer divides its clock
/// of 1,193,182 Hz by 65,536, which gives 18.2065 ticks a second, and
/// IBM's BIOS takes a day of those to be this many.
const TICKS_PER_DAY: u32 = 0x0018_00B0;

/// Interrupt 8: counts one tick of the timer.
///
/// When the count reaches a full day it starts again from zero, and
/// the midnight flag is set for the operating system to notice.
///
/// This is only the part of the routine that touches the data area.
/// Calling interrupt 1Ch and ending the interrupt are done by real
/// code in the ROM after this returns.
pub(super) fn tick(mem: &mut Memory) {
    let mut count = tick_count(mem).wrapping_add(1);
    if count >= TICKS_PER_DAY {
        count = 0;
        mem.write_u8(data_area::address(data_area::MIDNIGHT_FLAG), 1);
    }
    set_tick_count(mem, count);
}

/// Reads the 32-bit tick count, which is stored low word first.
fn tick_count(mem: &Memory) -> u32 {
    let low = mem.read_u16(data_area::address(data_area::TICK_COUNT));
    let high = mem.read_u16(data_area::address(data_area::TICK_COUNT + 2));
    u32::from(high) << 16 | u32::from(low)
}

/// Writes the 32-bit tick count.
fn set_tick_count(mem: &mut Memory, count: u32) {
    mem.write_u16(data_area::address(data_area::TICK_COUNT), count as u16);
    mem.write_u16(
        data_area::address(data_area::TICK_COUNT + 2),
        (count >> 16) as u16,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tick_adds_one_to_the_count() {
        let mut mem = Memory::new();

        tick(&mut mem);
        tick(&mut mem);

        assert_eq!(mem.read_u16(0x0046C), 2);
        assert_eq!(mem.read_u16(0x0046E), 0);
        assert_eq!(mem.read_u8(0x00470), 0);
    }

    #[test]
    fn the_count_carries_from_the_low_word_into_the_high_word() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0x0001_FFFF);

        tick(&mut mem);

        assert_eq!(mem.read_u16(0x0046C), 0x0000);
        assert_eq!(mem.read_u16(0x0046E), 0x0002);
    }

    #[test]
    fn the_last_tick_of_the_day_starts_the_count_over_and_sets_the_flag() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0x0018_00AE);

        // One tick short of a day: nothing special yet.
        tick(&mut mem);
        assert_eq!(tick_count(&mem), 0x0018_00AF);
        assert_eq!(mem.read_u8(0x00470), 0);

        tick(&mut mem);
        assert_eq!(tick_count(&mem), 0);
        assert_eq!(mem.read_u8(0x00470), 1);
    }

    #[test]
    fn a_count_a_program_set_past_a_day_starts_over_on_the_next_tick() {
        let mut mem = Memory::new();
        set_tick_count(&mut mem, 0xFFFF_FFFF);

        tick(&mut mem);

        assert_eq!(tick_count(&mem), 0);
        assert_eq!(mem.read_u8(0x00470), 0);
    }
}
