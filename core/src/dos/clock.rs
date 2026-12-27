//! The date and the time.
//!
//! An XT has no clock that runs while it is switched off. What it has
//! is the BIOS's count of timer ticks since midnight, which starts at
//! zero. So DOS asks for the date and time once when it starts (on a
//! real machine, it asked the person at the keyboard), sets the
//! BIOS's count from the time, and remembers the date. From then on
//! the time of day is worked out from the count, and the date moves
//! on a day when the BIOS says its count has passed midnight.
//!
//! Here the question DOS asks at the start goes to the clock the
//! frontend supplied. After that the time moves only as the emulated
//! timer ticks, so it runs exactly as fast as the machine does, and
//! two runs from the same start see the same times.
//!
//! The four functions follow their descriptions in Ralf Brown's
//! Interrupt List:
//!
//! ```text
//! 2Ah  get the date
//! 2Bh  set the date
//! 2Ch  get the time
//! 2Dh  set the time
//! ```
//!
//! One weakness is inherited from the real thing. The BIOS keeps a
//! flag for midnight, not a count, so if two midnights pass before
//! anyone asks DOS for the date or time, DOS only notices one.

use super::Dos;
use crate::bios::clock as bios;
use crate::cpu::{Cpu, Reg8, Reg16};
use crate::host::DateTime;
use crate::memory::Memory;

/// How many hundredths of a second there are in a day.
const HUNDREDTHS_PER_DAY: u64 = 24 * 60 * 60 * 100;

const SECONDS_PER_DAY: i64 = 24 * 60 * 60;

/// The years DOS lets the date be set to.
const YEARS: std::ops::RangeInclusive<u16> = 1980..=2099;

/// What DOS remembers about the date. The time of day is the BIOS's
/// to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Clock {
    /// Today, as a count of days since the start of 1970.
    day: i64,
}

impl Default for Clock {
    /// The first day DOS knows: the start of 1980.
    fn default() -> Self {
        Clock {
            day: DateTime::EARLIEST.seconds_since_1970() / SECONDS_PER_DAY,
        }
    }
}

impl Clock {
    /// Sets the date and the time of day, as DOS does when it starts.
    pub fn start(&mut self, mem: &mut Memory, now: DateTime) {
        self.day = now.seconds_since_1970().div_euclid(SECONDS_PER_DAY);
        set_time_of_day(mem, now.hour, now.minute, now.second, now.hundredths);
    }

    /// The date and time now.
    pub fn now(&mut self, mem: &mut Memory) -> DateTime {
        if bios::take_midnight(mem) {
            self.day += 1;
        }
        let hundredths =
            u64::from(bios::ticks(mem)) * HUNDREDTHS_PER_DAY / u64::from(bios::TICKS_PER_DAY);
        // A count the BIOS would never reach on its own can still be
        // put there by a program. It reads as the last moment of the
        // day.
        let hundredths = hundredths.min(HUNDREDTHS_PER_DAY - 1);
        let seconds = self.day * SECONDS_PER_DAY + (hundredths / 100) as i64;
        DateTime {
            hundredths: (hundredths % 100) as u8,
            ..DateTime::from_seconds_since_1970(seconds)
        }
    }
}

/// Sets the BIOS's count of ticks from a time of day.
///
/// A tick is about five hundredths of a second, so most times fall
/// between two ticks. The count is set to the later one, so that the
/// time read back is never earlier than the time that was set.
fn set_time_of_day(mem: &mut Memory, hour: u8, minute: u8, second: u8, hundredths: u8) {
    let seconds = u64::from(hour) * 3600 + u64::from(minute) * 60 + u64::from(second);
    let hundredths = seconds * 100 + u64::from(hundredths);
    let per_day = u64::from(bios::TICKS_PER_DAY);
    let ticks = (hundredths * per_day).div_ceil(HUNDREDTHS_PER_DAY);
    bios::set_ticks(mem, ticks.min(per_day - 1) as u32);
}

/// Function 2Ah: returns the year in `CX`, the month in `DH`, the day
/// in `DL`, and the day of the week in `AL`, counting Sunday as 0.
pub(super) fn get_date(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory) {
    let now = dos.clock.now(mem);
    cpu.regs.set16(Reg16::CX, now.year);
    cpu.regs.set8(Reg8::DH, now.month);
    cpu.regs.set8(Reg8::DL, now.day);
    // The first day of 1970 was a Thursday.
    cpu.regs
        .set8(Reg8::AL, (dos.clock.day + 4).rem_euclid(7) as u8);
}

/// Function 2Bh: sets the date from the year in `CX`, the month in
/// `DH` and the day in `DL`. Returns 00h in `AL`, or FFh if that is
/// not a date.
pub(super) fn set_date(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory) {
    let date = DateTime {
        year: cpu.regs.get16(Reg16::CX),
        month: cpu.regs.get8(Reg8::DH),
        day: cpu.regs.get8(Reg8::DL),
        ..DateTime::EARLIEST
    };
    if !YEARS.contains(&date.year) || !date.is_valid() {
        cpu.regs.set8(Reg8::AL, 0xFF);
        return;
    }
    // Settle whether midnight has passed under the old date first.
    dos.clock.now(mem);
    dos.clock.day = date.seconds_since_1970() / SECONDS_PER_DAY;
    cpu.regs.set8(Reg8::AL, 0x00);
}

/// Function 2Ch: returns the hour in `CH`, the minute in `CL`, the
/// second in `DH` and hundredths of a second in `DL`.
pub(super) fn get_time(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory) {
    let now = dos.clock.now(mem);
    cpu.regs.set8(Reg8::CH, now.hour);
    cpu.regs.set8(Reg8::CL, now.minute);
    cpu.regs.set8(Reg8::DH, now.second);
    cpu.regs.set8(Reg8::DL, now.hundredths);
}

/// Function 2Dh: sets the time from the hour in `CH`, the minute in
/// `CL`, the second in `DH` and hundredths in `DL`. Returns 00h in
/// `AL`, or FFh if that is not a time.
pub(super) fn set_time(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory) {
    let hour = cpu.regs.get8(Reg8::CH);
    let minute = cpu.regs.get8(Reg8::CL);
    let second = cpu.regs.get8(Reg8::DH);
    let hundredths = cpu.regs.get8(Reg8::DL);
    if hour > 23 || minute > 59 || second > 59 || hundredths > 99 {
        cpu.regs.set8(Reg8::AL, 0xFF);
        return;
    }
    // Settle whether midnight has passed before the count is changed.
    dos.clock.now(mem);
    set_time_of_day(mem, hour, minute, second, hundredths);
    cpu.regs.set8(Reg8::AL, 0x00);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dos::testing::Machine;

    /// Half past two in the afternoon, on a Wednesday in June of 1994.
    const AFTERNOON: DateTime = DateTime {
        year: 1994,
        month: 6,
        day: 15,
        hour: 14,
        minute: 30,
        second: 45,
        hundredths: 50,
    };

    fn at(now: DateTime) -> Machine {
        let mut machine = Machine::new();
        machine.dos.clock.start(&mut machine.mem, now);
        machine
    }

    /// The date as (year, month, day, day of the week).
    fn date(machine: &mut Machine) -> (u16, u8, u8, u8) {
        machine.function(0x2A00);
        let regs = &machine.cpu.regs;
        (
            regs.get16(Reg16::CX),
            regs.get8(Reg8::DH),
            regs.get8(Reg8::DL),
            regs.get8(Reg8::AL),
        )
    }

    /// The time as (hour, minute, second, hundredths).
    fn time(machine: &mut Machine) -> (u8, u8, u8, u8) {
        machine.function(0x2C00);
        let regs = &machine.cpu.regs;
        (
            regs.get8(Reg8::CH),
            regs.get8(Reg8::CL),
            regs.get8(Reg8::DH),
            regs.get8(Reg8::DL),
        )
    }

    fn set_date(machine: &mut Machine, year: u16, month: u8, day: u8) -> u8 {
        machine.cpu.regs.set16(Reg16::CX, year);
        machine.cpu.regs.set8(Reg8::DH, month);
        machine.cpu.regs.set8(Reg8::DL, day);
        machine.function(0x2B00);
        machine.al()
    }

    fn set_time(machine: &mut Machine, hour: u8, minute: u8, second: u8, hundredths: u8) -> u8 {
        machine.cpu.regs.set8(Reg8::CH, hour);
        machine.cpu.regs.set8(Reg8::CL, minute);
        machine.cpu.regs.set8(Reg8::DH, second);
        machine.cpu.regs.set8(Reg8::DL, hundredths);
        machine.function(0x2D00);
        machine.al()
    }

    #[test]
    fn with_no_clock_supplied_it_is_the_start_of_1980() {
        let mut machine = Machine::new();
        // The first day of 1980 was a Tuesday.
        assert_eq!(date(&mut machine), (1980, 1, 1, 2));
        assert_eq!(time(&mut machine), (0, 0, 0, 0));
    }

    #[test]
    fn dos_starts_with_the_date_and_time_it_is_given() {
        let mut machine = at(AFTERNOON);
        assert_eq!(date(&mut machine), (1994, 6, 15, 3));
        let (hour, minute, second, _) = time(&mut machine);
        assert_eq!((hour, minute, second), (14, 30, 45));
    }

    #[test]
    fn the_time_read_back_is_never_before_the_time_set() {
        let mut machine = at(AFTERNOON);
        let (.., hundredths) = time(&mut machine);
        // Within a tick, which is under six hundredths of a second.
        assert!((50..56).contains(&hundredths), "{hundredths}");
    }

    #[test]
    fn the_time_is_kept_in_the_bioss_count_of_ticks() {
        let machine = at(DateTime {
            hour: 12,
            minute: 0,
            second: 0,
            hundredths: 0,
            ..AFTERNOON
        });
        // Noon is half of the 1,573,040 ticks in a day.
        assert_eq!(machine.mem.read_u16(0x0046C), 0x0058);
        assert_eq!(machine.mem.read_u16(0x0046E), 0x000C);
    }

    #[test]
    fn the_time_moves_on_as_the_timer_ticks() {
        let mut machine = at(AFTERNOON);
        let ticks = bios::ticks(&machine.mem);
        // 182 ticks is just under ten seconds.
        bios::set_ticks(&mut machine.mem, ticks + 182);
        let (hour, minute, second, _) = time(&mut machine);
        assert_eq!((hour, minute, second), (14, 30, 55));
    }

    #[test]
    fn the_date_moves_on_when_the_bios_says_midnight_has_passed() {
        let mut machine = at(DateTime {
            month: 12,
            day: 31,
            ..AFTERNOON
        });
        // What the BIOS does when its count reaches a day.
        bios::set_ticks(&mut machine.mem, 0);
        machine.mem.write_u8(0x00470, 1);

        // The last day of 1994 was a Saturday, so this is a Sunday.
        assert_eq!(date(&mut machine), (1995, 1, 1, 0));
        // Once is enough.
        assert_eq!(machine.mem.read_u8(0x00470), 0);
        assert_eq!(date(&mut machine), (1995, 1, 1, 0));
    }

    #[test]
    fn asking_the_time_notices_midnight_too() {
        let mut machine = at(AFTERNOON);
        bios::set_ticks(&mut machine.mem, 0);
        machine.mem.write_u8(0x00470, 1);
        assert_eq!(time(&mut machine), (0, 0, 0, 0));
        assert_eq!(date(&mut machine), (1994, 6, 16, 4));
    }

    #[test]
    fn the_date_can_be_set() {
        let mut machine = at(AFTERNOON);
        assert_eq!(set_date(&mut machine, 2000, 2, 29), 0x00);
        // A Tuesday.
        assert_eq!(date(&mut machine), (2000, 2, 29, 2));
        // The time is left as it was.
        let (hour, minute, ..) = time(&mut machine);
        assert_eq!((hour, minute), (14, 30));
    }

    #[test]
    fn a_date_that_is_not_one_is_refused() {
        let mut machine = at(AFTERNOON);
        for (year, month, day) in [
            (1979, 12, 31),
            (2100, 1, 1),
            (1994, 13, 1),
            (1994, 0, 1),
            (1994, 2, 29),
            (1994, 4, 31),
            (1994, 6, 0),
        ] {
            assert_eq!(
                set_date(&mut machine, year, month, day),
                0xFF,
                "{year}-{month}-{day}"
            );
        }
        assert_eq!(date(&mut machine), (1994, 6, 15, 3));
    }

    #[test]
    fn the_time_can_be_set() {
        let mut machine = at(AFTERNOON);
        assert_eq!(set_time(&mut machine, 23, 59, 59, 0), 0x00);
        let (hour, minute, second, _) = time(&mut machine);
        assert_eq!((hour, minute, second), (23, 59, 59));
        assert_eq!(date(&mut machine), (1994, 6, 15, 3));
    }

    #[test]
    fn a_time_that_is_not_one_is_refused() {
        let mut machine = at(AFTERNOON);
        for (hour, minute, second, hundredths) in
            [(24, 0, 0, 0), (0, 60, 0, 0), (0, 0, 60, 0), (0, 0, 0, 100)]
        {
            assert_eq!(
                set_time(&mut machine, hour, minute, second, hundredths),
                0xFF
            );
        }
        let (hour, minute, ..) = time(&mut machine);
        assert_eq!((hour, minute), (14, 30));
    }

    #[test]
    fn the_last_moment_of_the_day_does_not_run_into_the_next() {
        let mut machine = at(AFTERNOON);
        assert_eq!(set_time(&mut machine, 23, 59, 59, 99), 0x00);
        assert!(bios::ticks(&machine.mem) < bios::TICKS_PER_DAY);
        let (hour, minute, second, _) = time(&mut machine);
        assert_eq!((hour, minute, second), (23, 59, 59));
    }

    #[test]
    fn a_midnight_that_passed_before_the_time_was_set_still_counts() {
        let mut machine = at(AFTERNOON);
        machine.mem.write_u8(0x00470, 1);
        assert_eq!(set_time(&mut machine, 8, 0, 0, 0), 0x00);
        assert_eq!(date(&mut machine), (1994, 6, 16, 4));
    }

    #[test]
    fn a_count_no_bios_would_reach_reads_as_the_end_of_the_day() {
        let mut machine = at(AFTERNOON);
        bios::set_ticks(&mut machine.mem, 0xFFFF_FFFF);
        assert_eq!(time(&mut machine), (23, 59, 59, 99));
        assert_eq!(date(&mut machine), (1994, 6, 15, 3));
    }

    #[test]
    fn these_functions_leave_the_flags_alone() {
        let mut machine = at(AFTERNOON);
        let before = machine.returned();
        set_date(&mut machine, 1979, 1, 1);
        time(&mut machine);
        assert_eq!(machine.returned(), before);
    }
}
