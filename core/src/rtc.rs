//! The MC146818 real-time clock, as a PC AT wires it.
//!
//! A PC forgets what time it is when it is switched off, and asks
//! for the date at every start. The PC AT put an end to that with
//! this chip from Motorola and a battery to keep it running. The
//! chip counts seconds, minutes, hours, and the days of the calendar
//! by itself, and has fifty bytes of memory left over that the
//! battery keeps alive as well. IBM used those for what the machine
//! is made of: how much memory, which drives, what display. That is
//! the "CMOS setup" of every PC since.
//!
//! The chip has 64 locations and the AT reaches them through two
//! ports. A program writes the number of a location to port 70h and
//! then reads or writes it at port 71h.
//!
//! - Locations 00h to 09h are the time and the date, with the three
//!   alarm bytes among them.
//! - Locations 0Ah to 0Dh are the four status registers, A to D.
//! - The rest is the memory.
//!
//! The time is kept in the registers themselves, in whichever of
//! four forms status register B asks for: binary or two decimal
//! digits to the byte, and a day of 24 hours or two of 12. Once a
//! second the chip reads its registers, moves them on by a second,
//! and writes them back. It does not check what it finds there. A
//! program that changes the form has to set the time again, and one
//! that writes nonsense gets nonsense moved on by a second.
//!
//! The chip follows Motorola's MC146818 datasheet: the address map,
//! the time, calendar and alarm locations, the update cycle, and
//! registers A to D. What IBM keeps in the chip's memory follows the
//! real-time clock section of IBM's Technical Reference for the
//! Personal Computer AT.
//!
//! Time here is the machine's own. The chip is given the date and
//! time once, when the machine is built, and from then on it moves
//! only as the processor's clock does.
//!
//! Left for later are the chip's three interrupts, so status
//! register C always reads as zero. Left out altogether are daylight
//! saving, which the chip can do by a rule the United States used in
//! 1984, and the square wave output, a pin that the AT connects to
//! nothing. The chip's memory starts out the same on every run and
//! is not saved anywhere, whatever a program writes to it.

use crate::host::DateTime;

/// How many periods of the PC's main crystal, the 14.31818 MHz one
/// that the processor's clock is divided down from, make a second.
///
/// The chip has its own crystal on a real board. Counting in periods
/// of the main one is a way to count a second exactly, since the
/// processor's clock is a third of it and does not divide a second
/// evenly.
const CRYSTAL_PERIODS_PER_SECOND: u64 = 14_318_180;

/// How many periods of that crystal make one cycle of the
/// processor's clock.
const CRYSTAL_PERIODS_PER_CYCLE: u64 = 3;

/// How long before the end of a second the chip says an update is in
/// progress: 244 microseconds of warning and then the 1,984 that the
/// update takes, which are the datasheet's figures for the AT's
/// 32.768 kHz crystal.
const UPDATE_PERIODS: u64 = CRYSTAL_PERIODS_PER_SECOND * (244 + 1984) / 1_000_000;

/// How many locations the chip has.
const LOCATIONS: usize = 64;

const SECONDS: usize = 0x00;
const MINUTES: usize = 0x02;
const HOURS: usize = 0x04;
const DAY_OF_WEEK: usize = 0x06;
const DAY_OF_MONTH: usize = 0x07;
const MONTH: usize = 0x08;
const YEAR: usize = 0x09;
const STATUS_A: usize = 0x0A;
const STATUS_B: usize = 0x0B;
const STATUS_C: usize = 0x0C;
const STATUS_D: usize = 0x0D;

/// Status A, bit 7: an update is in progress or about to be, and the
/// time should not be read. A program cannot write this bit.
const UPDATE_IN_PROGRESS: u8 = 0x80;

/// Status A, bits 4 to 6, say which crystal the chip has. With the
/// top two of them set the chip's counting is held still.
const DIVIDER_HELD: u8 = 0x60;

/// Status A as the AT's BIOS sets it: a 32.768 kHz crystal, and
/// 1,024 periodic interrupts a second for when they are enabled.
const STATUS_A_AT_START: u8 = 0x26;

/// Status B, bit 7: the program is setting the time, and the chip is
/// to leave the registers alone.
const SET: u8 = 0x80;

/// Status B, bit 2: the time is in binary. Clear, it is in decimal
/// digits, two to the byte.
const BINARY: u8 = 0x04;

/// Status B, bit 1: the hours run from 0 to 23. Clear, they run from
/// 1 to 12 and the top bit of the byte is set in the afternoon.
const HOURS_24: u8 = 0x02;

/// Status B as the AT's BIOS sets it: decimal digits and a 24-hour
/// day.
const STATUS_B_AT_START: u8 = HOURS_24;

/// The top bit of the hours in the 12-hour form: set from noon on.
const AFTERNOON: u8 = 0x80;

/// Status D, bit 7: the battery has kept the chip going and its
/// contents can be trusted. It is all there is in that register.
const VALID: u8 = 0x80;

/// Where IBM keeps things in the chip's memory.
const EQUIPMENT: usize = 0x14;
const BASE_MEMORY: usize = 0x15;
const EXTENDED_MEMORY: usize = 0x17;
const CHECKSUM: usize = 0x2E;
const EXTENDED_MEMORY_FOUND: usize = 0x30;
const CENTURY: usize = 0x32;

/// The part of the memory the checksum is the sum of.
const CHECKSUMMED: std::ops::Range<usize> = 0x10..0x2E;

/// The real-time clock and the memory that comes with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rtc {
    /// The location chosen through port 70h.
    index: u8,
    /// Every location: the time, the status registers, the memory.
    registers: [u8; LOCATIONS],
    /// How far into the current second the chip is, in periods of
    /// the PC's main crystal.
    fraction: u64,
}

impl Rtc {
    /// Creates the chip with its clock at `now`, as it would be on a
    /// machine whose battery is good and whose setup has been run:
    /// the time in decimal digits with a 24-hour day, and IBM's part
    /// of the memory saying the machine has `base_kilobytes` of
    /// memory below one megabyte, `extended_kilobytes` above it, and
    /// no drives.
    pub fn new(now: DateTime, base_kilobytes: u16, extended_kilobytes: u16) -> Self {
        let mut rtc = Self {
            index: 0,
            registers: [0; LOCATIONS],
            fraction: u64::from(now.hundredths.min(99)) * CRYSTAL_PERIODS_PER_SECOND / 100,
        };
        rtc.registers[STATUS_A] = STATUS_A_AT_START;
        rtc.registers[STATUS_B] = STATUS_B_AT_START;

        let days = now.seconds_since_1970() / 86_400;
        rtc.store(Time {
            second: now.second,
            minute: now.minute,
            hour: now.hour,
            // The first day of 1970 was a Thursday, and the chip
            // counts Sunday as day 1.
            day_of_week: ((days + 4) % 7) as u8 + 1,
            day: now.day,
            month: now.month,
            year: (now.year % 100) as u8,
        });

        // No drives and no coprocessor, and a display adapter that
        // looks after itself, is all zeros.
        rtc.registers[EQUIPMENT] = 0x00;
        rtc.set_word(BASE_MEMORY, base_kilobytes);
        rtc.set_word(EXTENDED_MEMORY, extended_kilobytes);
        rtc.set_word(EXTENDED_MEMORY_FOUND, extended_kilobytes);
        rtc.registers[CENTURY] = to_decimal_digits((now.year / 100 % 100) as u8);
        // The checksum is kept high byte first, unlike everything
        // else.
        let sum: u16 = rtc.registers[CHECKSUMMED]
            .iter()
            .map(|&byte| u16::from(byte))
            .sum();
        rtc.registers[CHECKSUM..CHECKSUM + 2].copy_from_slice(&sum.to_be_bytes());
        rtc
    }

    /// Reads one of the chip's two ports. Offset 0 is the port that
    /// chooses a location, which cannot be read back and gives what
    /// an unconnected port does. Offset 1 gives the chosen location.
    ///
    /// This takes `&mut self` because reading status register C
    /// clears it, once there is anything in it to clear.
    pub fn read(&mut self, offset: u8) -> u8 {
        if offset & 1 == 0 {
            return 0xFF;
        }
        match usize::from(self.index) {
            STATUS_A => {
                let mut value = self.registers[STATUS_A];
                if self.updating() {
                    value |= UPDATE_IN_PROGRESS;
                }
                value
            }
            STATUS_C => 0x00,
            STATUS_D => VALID,
            location => self.registers[location],
        }
    }

    /// Writes one of the chip's two ports: the number of a location
    /// at offset 0, a byte for the chosen location at offset 1.
    ///
    /// Only six bits of a location's number count. The AT uses the
    /// top bit of the same port for something that has nothing to do
    /// with the clock, holding off the non-maskable interrupt, and
    /// that is ignored here.
    ///
    /// Status registers C and D cannot be written.
    pub fn write(&mut self, offset: u8, value: u8) {
        if offset & 1 == 0 {
            self.index = value & (LOCATIONS as u8 - 1);
            return;
        }
        match usize::from(self.index) {
            STATUS_A => {
                let was_held = self.held();
                self.registers[STATUS_A] = value & !UPDATE_IN_PROGRESS;
                // Let go, the chip starts counting from the middle
                // of a second, so that the first update comes half
                // a second later.
                if was_held && !self.held() {
                    self.fraction = CRYSTAL_PERIODS_PER_SECOND / 2;
                }
            }
            STATUS_C | STATUS_D => {}
            location => self.registers[location] = value,
        }
    }

    /// Lets time pass: `cycles` cycles of the processor's clock.
    ///
    /// Each time a second is complete the time in the registers
    /// moves on, unless a program has said it is setting the time.
    /// While a program holds the chip's divider the chip does not
    /// count at all.
    pub fn advance(&mut self, cycles: u64) {
        if self.held() {
            return;
        }
        self.fraction += cycles * CRYSTAL_PERIODS_PER_CYCLE;
        while self.fraction >= CRYSTAL_PERIODS_PER_SECOND {
            self.fraction -= CRYSTAL_PERIODS_PER_SECOND;
            if self.registers[STATUS_B] & SET == 0 {
                let next = self.load().next_second();
                self.store(next);
            }
        }
    }

    /// Whether a program is holding the chip's divider, which stops
    /// it counting.
    fn held(&self) -> bool {
        self.registers[STATUS_A] & DIVIDER_HELD == DIVIDER_HELD
    }

    /// Whether the chip is moving the time on, or is about to. That
    /// is the last part of every second, unless the chip has been
    /// stopped from updating one way or the other.
    fn updating(&self) -> bool {
        !self.held()
            && self.registers[STATUS_B] & SET == 0
            && self.fraction >= CRYSTAL_PERIODS_PER_SECOND - UPDATE_PERIODS
    }

    /// Stores a word in the memory, low byte first.
    fn set_word(&mut self, location: usize, value: u16) {
        self.registers[location..location + 2].copy_from_slice(&value.to_le_bytes());
    }

    /// Reads the time out of the registers, in whatever form status
    /// B says they are in.
    fn load(&self) -> Time {
        let binary = self.registers[STATUS_B] & BINARY != 0;
        let number = |value: u8| {
            if binary {
                value
            } else {
                from_decimal_digits(value)
            }
        };
        let get = |location: usize| number(self.registers[location]);

        let hours = self.registers[HOURS];
        let hour = if self.registers[STATUS_B] & HOURS_24 != 0 {
            number(hours)
        } else {
            // Twelve comes first in each half of the day.
            let half = if hours & AFTERNOON != 0 { 12 } else { 0 };
            number(hours & !AFTERNOON) % 12 + half
        };

        Time {
            second: get(SECONDS),
            minute: get(MINUTES),
            hour,
            day_of_week: get(DAY_OF_WEEK),
            day: get(DAY_OF_MONTH),
            month: get(MONTH),
            year: get(YEAR),
        }
    }

    /// Writes a time into the registers in the form status B asks
    /// for.
    fn store(&mut self, time: Time) {
        let binary = self.registers[STATUS_B] & BINARY != 0;
        let form = |value: u8| {
            if binary {
                value
            } else {
                to_decimal_digits(value)
            }
        };

        let hours = if self.registers[STATUS_B] & HOURS_24 != 0 {
            form(time.hour)
        } else {
            let half = if time.hour >= 12 { AFTERNOON } else { 0 };
            let hour = match time.hour % 12 {
                0 => 12,
                hour => hour,
            };
            form(hour) | half
        };

        self.registers[SECONDS] = form(time.second);
        self.registers[MINUTES] = form(time.minute);
        self.registers[HOURS] = hours;
        self.registers[DAY_OF_WEEK] = form(time.day_of_week);
        self.registers[DAY_OF_MONTH] = form(time.day);
        self.registers[MONTH] = form(time.month);
        self.registers[YEAR] = form(time.year);
    }
}

/// The time and date as plain numbers, whatever form the registers
/// keep them in. The hour is 0 to 23, the day of the week is 1 for
/// Sunday to 7, and the year is the last two digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Time {
    second: u8,
    minute: u8,
    hour: u8,
    day_of_week: u8,
    day: u8,
    month: u8,
    year: u8,
}

impl Time {
    /// The time one second later.
    ///
    /// The chip knows the lengths of the months, and that a year
    /// divisible by four has a 29th of February. It keeps two digits
    /// of the year and knows nothing of centuries, which happens to
    /// be right for 2000 and will be wrong for 2100.
    fn next_second(self) -> Time {
        let mut time = self;
        time.second = time.second.wrapping_add(1);
        if time.second < 60 {
            return time;
        }
        time.second = 0;
        time.minute = time.minute.wrapping_add(1);
        if time.minute < 60 {
            return time;
        }
        time.minute = 0;
        time.hour = time.hour.wrapping_add(1);
        if time.hour < 24 {
            return time;
        }
        time.hour = 0;
        time.day_of_week = if time.day_of_week >= 7 {
            1
        } else {
            time.day_of_week + 1
        };
        time.day = time.day.wrapping_add(1);
        if time.day <= days_in_month(time.month, time.year) {
            return time;
        }
        time.day = 1;
        time.month = time.month.wrapping_add(1);
        if time.month <= 12 {
            return time;
        }
        time.month = 1;
        time.year = time.year.wrapping_add(1) % 100;
        time
    }
}

/// How many days a month has, going by the last two digits of the
/// year. A month that is not one counts as having 31.
fn days_in_month(month: u8, year: u8) -> u8 {
    match month {
        2 if year % 4 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A number up to 99 as two decimal digits, one in each half of the
/// byte.
fn to_decimal_digits(value: u8) -> u8 {
    ((value / 10 % 10) << 4) | (value % 10)
}

/// The number that two decimal digits stand for. Halves of the byte
/// that are not digits are counted as if they were.
fn from_decimal_digits(value: u8) -> u8 {
    (value >> 4) * 10 + (value & 0x0F)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Twenty to midnight on the last day of February 1992, a
    /// Saturday.
    const EVENING: DateTime = DateTime {
        year: 1992,
        month: 2,
        day: 29,
        hour: 23,
        minute: 40,
        second: 15,
        hundredths: 0,
    };

    /// One second of the processor's clock, rounded up.
    const SECOND: u64 = CRYSTAL_PERIODS_PER_SECOND / CRYSTAL_PERIODS_PER_CYCLE + 1;

    fn at(now: DateTime) -> Rtc {
        Rtc::new(now, 640, 1024)
    }

    fn read(rtc: &mut Rtc, location: u8) -> u8 {
        rtc.write(0, location);
        rtc.read(1)
    }

    fn write(rtc: &mut Rtc, location: u8, value: u8) {
        rtc.write(0, location);
        rtc.write(1, value);
    }

    /// The seven bytes of the time and date: seconds, minutes,
    /// hours, day of the week, day, month, year.
    fn time(rtc: &mut Rtc) -> [u8; 7] {
        [0x00, 0x02, 0x04, 0x06, 0x07, 0x08, 0x09].map(|location| read(rtc, location))
    }

    #[test]
    fn the_clock_starts_at_the_time_it_is_given_in_decimal_digits() {
        let mut rtc = at(EVENING);

        assert_eq!(time(&mut rtc), [0x15, 0x40, 0x23, 0x07, 0x29, 0x02, 0x92]);
        // The century is in the memory, where IBM keeps it.
        assert_eq!(read(&mut rtc, 0x32), 0x19);
    }

    #[test]
    fn the_day_of_the_week_counts_from_sunday() {
        // The first day of 1980 was a Tuesday.
        assert_eq!(read(&mut at(DateTime::EARLIEST), 0x06), 0x03);
        // The first day of 2000 was a Saturday.
        let millennium = DateTime {
            year: 2000,
            ..DateTime::EARLIEST
        };
        assert_eq!(read(&mut at(millennium), 0x06), 0x07);
        assert_eq!(read(&mut at(millennium), 0x32), 0x20);
        assert_eq!(read(&mut at(millennium), 0x09), 0x00);
    }

    #[test]
    fn the_status_registers_start_as_the_bios_of_an_at_leaves_them() {
        let mut rtc = at(EVENING);

        assert_eq!(read(&mut rtc, 0x0A), 0x26);
        assert_eq!(read(&mut rtc, 0x0B), 0x02);
        assert_eq!(read(&mut rtc, 0x0C), 0x00);
        assert_eq!(read(&mut rtc, 0x0D), 0x80);
    }

    #[test]
    fn the_port_that_chooses_a_location_cannot_be_read() {
        let mut rtc = at(EVENING);
        rtc.write(0, 0x02);

        assert_eq!(rtc.read(0), 0xFF);
    }

    #[test]
    fn only_six_bits_of_a_location_number_count() {
        let mut rtc = at(EVENING);

        // With the top bit set, as a program holding off the
        // non-maskable interrupt would write it.
        assert_eq!(read(&mut rtc, 0x82), 0x40);
        assert_eq!(read(&mut rtc, 0x42), 0x40);
    }

    #[test]
    fn a_second_passes_after_a_second_of_the_processors_clock() {
        let mut rtc = at(EVENING);

        rtc.advance(SECOND - 2);
        assert_eq!(read(&mut rtc, 0x00), 0x15);
        rtc.advance(2);
        assert_eq!(read(&mut rtc, 0x00), 0x16);
    }

    #[test]
    fn time_passes_the_same_in_small_steps_as_in_large_ones() {
        let mut stepped = at(EVENING);
        for _ in 0..1_000_000 {
            stepped.advance(12);
        }
        let mut leaped = at(EVENING);
        leaped.advance(12_000_000);

        assert_eq!(stepped, leaped);
        // Twelve million cycles are a little over two and a half
        // seconds.
        assert_eq!(read(&mut leaped, 0x00), 0x17);
    }

    #[test]
    fn the_hundredths_the_clock_starts_with_count_toward_the_first_second() {
        let mut rtc = at(DateTime {
            hundredths: 99,
            ..EVENING
        });

        rtc.advance(SECOND / 100 - 2);
        assert_eq!(read(&mut rtc, 0x00), 0x15);
        rtc.advance(4);
        assert_eq!(read(&mut rtc, 0x00), 0x16);
    }

    #[test]
    fn midnight_at_the_end_of_february_in_a_leap_year_starts_march() {
        let mut rtc = at(DateTime {
            minute: 59,
            second: 59,
            ..EVENING
        });

        rtc.advance(SECOND);

        assert_eq!(time(&mut rtc), [0x00, 0x00, 0x00, 0x01, 0x01, 0x03, 0x92]);
    }

    #[test]
    fn february_has_28_days_in_other_years() {
        let mut rtc = at(DateTime {
            year: 1991,
            day: 28,
            minute: 59,
            second: 59,
            ..EVENING
        });

        rtc.advance(SECOND);

        assert_eq!(time(&mut rtc)[4..], [0x01, 0x03, 0x91]);
    }

    #[test]
    fn the_year_rolls_over_without_touching_the_century() {
        let mut rtc = at(DateTime {
            year: 1999,
            month: 12,
            day: 31,
            hour: 23,
            minute: 59,
            second: 59,
            hundredths: 0,
        });

        rtc.advance(SECOND);

        assert_eq!(time(&mut rtc), [0x00, 0x00, 0x00, 0x07, 0x01, 0x01, 0x00]);
        // The chip has no idea there are centuries. Moving this on
        // is the BIOS's job.
        assert_eq!(read(&mut rtc, 0x32), 0x19);
    }

    #[test]
    fn a_program_can_set_the_time() {
        let mut rtc = at(EVENING);
        // The polite way: say so first, and again when done.
        write(&mut rtc, 0x0B, 0x82);
        write(&mut rtc, 0x00, 0x58);
        write(&mut rtc, 0x02, 0x59);
        write(&mut rtc, 0x04, 0x07);
        write(&mut rtc, 0x0B, 0x02);

        rtc.advance(2 * SECOND);

        assert_eq!(time(&mut rtc)[..3], [0x00, 0x00, 0x08]);
    }

    #[test]
    fn the_time_stands_still_while_a_program_is_setting_it() {
        let mut rtc = at(EVENING);
        write(&mut rtc, 0x0B, 0x82);

        rtc.advance(5 * SECOND);

        assert_eq!(read(&mut rtc, 0x00), 0x15);
        // And the chip never says it is in the middle of an update.
        assert_eq!(read(&mut rtc, 0x0A) & 0x80, 0x00);
    }

    #[test]
    fn the_time_can_be_kept_in_binary() {
        let mut rtc = at(EVENING);
        write(&mut rtc, 0x0B, 0x86);
        for (location, value) in [(0x00, 59), (0x02, 59), (0x04, 23), (0x07, 31)] {
            write(&mut rtc, location, value);
        }
        write(&mut rtc, 0x06, 7);
        write(&mut rtc, 0x08, 12);
        write(&mut rtc, 0x09, 99);
        write(&mut rtc, 0x0B, 0x06);

        rtc.advance(SECOND);
        assert_eq!(time(&mut rtc), [0, 0, 0, 1, 1, 1, 0]);

        for _ in 0..45 {
            rtc.advance(SECOND);
        }
        assert_eq!(read(&mut rtc, 0x00), 45);
    }

    #[test]
    fn changing_the_form_does_not_convert_what_is_there() {
        let mut rtc = at(EVENING);

        write(&mut rtc, 0x0B, 0x06);

        // 40 minutes in decimal digits is 40h, which in binary is
        // 64 minutes, and that is what the chip now thinks it has.
        assert_eq!(read(&mut rtc, 0x02), 0x40);
    }

    #[test]
    fn a_twelve_hour_day_marks_the_afternoon_in_the_top_bit() {
        let mut rtc = at(EVENING);
        write(&mut rtc, 0x0B, 0x80);
        write(&mut rtc, 0x00, 0x59);
        write(&mut rtc, 0x02, 0x59);
        // Eleven in the morning.
        write(&mut rtc, 0x04, 0x11);
        write(&mut rtc, 0x0B, 0x00);

        rtc.advance(SECOND);
        // Noon is twelve, in the afternoon.
        assert_eq!(read(&mut rtc, 0x04), 0x92);

        for _ in 0..3600 {
            rtc.advance(SECOND);
        }
        assert_eq!(read(&mut rtc, 0x04), 0x81);
    }

    #[test]
    fn midnight_in_a_twelve_hour_day_is_twelve_in_the_morning() {
        let mut rtc = at(EVENING);
        write(&mut rtc, 0x0B, 0x80);
        write(&mut rtc, 0x00, 0x59);
        write(&mut rtc, 0x02, 0x59);
        // Eleven at night, on the 29th.
        write(&mut rtc, 0x04, 0x91);
        write(&mut rtc, 0x0B, 0x00);

        rtc.advance(SECOND);

        assert_eq!(read(&mut rtc, 0x04), 0x12);
        assert_eq!(read(&mut rtc, 0x07), 0x01);
    }

    #[test]
    fn an_update_is_in_progress_at_the_very_end_of_each_second() {
        let mut rtc = at(EVENING);
        assert_eq!(read(&mut rtc, 0x0A), 0x26);

        // Three milliseconds before the second is up: not yet.
        rtc.advance(SECOND - SECOND * 3 / 1000);
        assert_eq!(read(&mut rtc, 0x0A), 0x26);

        // Two milliseconds before: the flag is up.
        rtc.advance(SECOND / 1000);
        assert_eq!(read(&mut rtc, 0x0A), 0xA6);
        assert_eq!(read(&mut rtc, 0x00), 0x15);

        // And once the second has turned it is down again.
        rtc.advance(SECOND * 2 / 1000 + 2);
        assert_eq!(read(&mut rtc, 0x0A), 0x26);
        assert_eq!(read(&mut rtc, 0x00), 0x16);
    }

    #[test]
    fn a_program_cannot_set_the_update_flag() {
        let mut rtc = at(EVENING);

        write(&mut rtc, 0x0A, 0xA6);

        assert_eq!(read(&mut rtc, 0x0A), 0x26);
    }

    #[test]
    fn holding_the_divider_stops_the_clock_and_letting_go_starts_it_half_a_second_on() {
        let mut rtc = at(EVENING);
        write(&mut rtc, 0x0A, 0x66);

        rtc.advance(5 * SECOND);
        assert_eq!(read(&mut rtc, 0x00), 0x15);

        write(&mut rtc, 0x0A, 0x26);
        rtc.advance(SECOND / 2 - 2);
        assert_eq!(read(&mut rtc, 0x00), 0x15);
        rtc.advance(4);
        assert_eq!(read(&mut rtc, 0x00), 0x16);
    }

    #[test]
    fn status_registers_c_and_d_cannot_be_written() {
        let mut rtc = at(EVENING);

        write(&mut rtc, 0x0C, 0xFF);
        write(&mut rtc, 0x0D, 0x00);

        assert_eq!(read(&mut rtc, 0x0C), 0x00);
        assert_eq!(read(&mut rtc, 0x0D), 0x80);
    }

    #[test]
    fn the_memory_says_how_much_memory_the_machine_has() {
        let mut rtc = Rtc::new(EVENING, 640, 15_360);

        assert_eq!(read(&mut rtc, 0x15), 0x80);
        assert_eq!(read(&mut rtc, 0x16), 0x02);
        assert_eq!(read(&mut rtc, 0x17), 0x00);
        assert_eq!(read(&mut rtc, 0x18), 0x3C);
        assert_eq!(read(&mut rtc, 0x30), 0x00);
        assert_eq!(read(&mut rtc, 0x31), 0x3C);
        // No drives, and nothing wrong.
        assert_eq!(read(&mut rtc, 0x10), 0x00);
        assert_eq!(read(&mut rtc, 0x0E), 0x00);
    }

    #[test]
    fn the_checksum_is_the_sum_of_the_bytes_it_covers_high_byte_first() {
        let mut rtc = Rtc::new(EVENING, 640, 15_360);

        // 80h + 02h + 00h + 3Ch, the two memory sizes, are all that
        // is not zero.
        assert_eq!(read(&mut rtc, 0x2E), 0x00);
        assert_eq!(read(&mut rtc, 0x2F), 0xBE);

        let sum: u16 = (0x10..0x2E)
            .map(|location| u16::from(read(&mut rtc, location)))
            .sum();
        assert_eq!(sum, 0x00BE);
    }

    #[test]
    fn the_memory_keeps_what_a_program_writes() {
        let mut rtc = at(EVENING);

        write(&mut rtc, 0x3F, 0x5A);
        write(&mut rtc, 0x0E, 0xA5);
        rtc.advance(3 * SECOND);

        assert_eq!(read(&mut rtc, 0x3F), 0x5A);
        assert_eq!(read(&mut rtc, 0x0E), 0xA5);
    }

    #[test]
    fn nonsense_in_the_registers_is_moved_on_and_not_repaired() {
        let mut rtc = at(EVENING);
        // Ninety-nine seconds, and a thirteenth month.
        write(&mut rtc, 0x00, 0x99);
        write(&mut rtc, 0x08, 0x13);

        rtc.advance(SECOND);

        assert_eq!(read(&mut rtc, 0x00), 0x00);
        assert_eq!(read(&mut rtc, 0x02), 0x41);
        assert_eq!(read(&mut rtc, 0x08), 0x13);
    }
}
