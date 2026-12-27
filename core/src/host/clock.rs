//! The date and time, and where the emulator gets them.
//!
//! The emulator never asks the host what time it is. Whoever builds it
//! hands over a clock, and the emulator asks that. A frontend's clock
//! reads the real one. A test's clock always gives the same answer, and
//! so two runs of the test go the same way.
//!
//! DOS keeps a file's date and time in two 16-bit words, laid out as in
//! Ralf Brown's Interrupt List (under `INT 21h` function `5700h`):
//!
//! ```text
//! date   bits 15-9  year, counted from 1980
//!        bits 8-5   month, 1 to 12
//!        bits 4-0   day, 1 to 31
//! time   bits 15-11 hour, 0 to 23
//!        bits 10-5  minute, 0 to 59
//!        bits 4-0   second, divided by two
//! ```
//!
//! So a file's time is good to two seconds, and its year runs from 1980
//! to 2107.

/// A date and a time of day, with no time zone: the time on the wall
/// where the PC sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime {
    /// The full year, such as 1991.
    pub year: u16,
    /// 1 to 12.
    pub month: u8,
    /// 1 to 31.
    pub day: u8,
    /// 0 to 23.
    pub hour: u8,
    /// 0 to 59.
    pub minute: u8,
    /// 0 to 59.
    pub second: u8,
    /// 0 to 99.
    pub hundredths: u8,
}

impl DateTime {
    /// The first moment a DOS date can name: the start of 1980.
    pub const EARLIEST: DateTime = DateTime {
        year: 1980,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        hundredths: 0,
    };

    /// The date as DOS keeps it for a file. A year DOS cannot name
    /// becomes the nearest one it can.
    pub fn dos_date(&self) -> u16 {
        let year = self.year.clamp(1980, 2107) - 1980;
        year << 9 | u16::from(self.month & 0x0F) << 5 | u16::from(self.day & 0x1F)
    }

    /// The time as DOS keeps it for a file, which drops the odd second
    /// and the hundredths.
    pub fn dos_time(&self) -> u16 {
        u16::from(self.hour & 0x1F) << 11
            | u16::from(self.minute & 0x3F) << 5
            | u16::from((self.second / 2) & 0x1F)
    }

    /// The date and time a file's two words stand for. The words are
    /// taken as they come: nothing checks that the month is a real
    /// month.
    pub fn from_dos(date: u16, time: u16) -> DateTime {
        DateTime {
            year: 1980 + (date >> 9),
            month: (date >> 5 & 0x0F) as u8,
            day: (date & 0x1F) as u8,
            hour: (time >> 11) as u8,
            minute: (time >> 5 & 0x3F) as u8,
            second: (time & 0x1F) as u8 * 2,
            hundredths: 0,
        }
    }
}

/// Something that knows the date and time.
pub trait Clock {
    /// The date and time now.
    fn now(&self) -> DateTime;
}

/// A clock that has stopped: it gives the same date and time whenever
/// it is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedClock(pub DateTime);

impl Clock for FixedClock {
    fn now(&self) -> DateTime {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half past two and a bit on the afternoon of June 9, 1991.
    const AFTERNOON: DateTime = DateTime {
        year: 1991,
        month: 6,
        day: 9,
        hour: 14,
        minute: 30,
        second: 45,
        hundredths: 50,
    };

    #[test]
    fn a_date_packs_into_a_word() {
        // Year 11, month 6, day 9.
        assert_eq!(AFTERNOON.dos_date(), 11 << 9 | 6 << 5 | 9);
        assert_eq!(DateTime::EARLIEST.dos_date(), 0x0021);
    }

    #[test]
    fn a_time_packs_into_a_word_two_seconds_at_a_time() {
        assert_eq!(AFTERNOON.dos_time(), 14 << 11 | 30 << 5 | 22);
        assert_eq!(DateTime::EARLIEST.dos_time(), 0);
    }

    #[test]
    fn the_last_second_of_the_day_fits() {
        let late = DateTime {
            hour: 23,
            minute: 59,
            second: 59,
            ..AFTERNOON
        };
        assert_eq!(late.dos_time(), 23 << 11 | 59 << 5 | 29);
    }

    #[test]
    fn a_year_dos_cannot_name_becomes_the_nearest_it_can() {
        let early = DateTime {
            year: 1970,
            ..AFTERNOON
        };
        let late = DateTime {
            year: 2200,
            ..AFTERNOON
        };
        assert_eq!(early.dos_date() >> 9, 0);
        assert_eq!(late.dos_date() >> 9, 127);
    }

    #[test]
    fn the_words_unpack_to_the_even_second() {
        let unpacked = DateTime::from_dos(AFTERNOON.dos_date(), AFTERNOON.dos_time());
        assert_eq!(
            unpacked,
            DateTime {
                second: 44,
                hundredths: 0,
                ..AFTERNOON
            }
        );
    }

    #[test]
    fn the_words_unpack_as_they_come() {
        let odd = DateTime::from_dos(0xFFFF, 0xFFFF);
        assert_eq!(odd.year, 2107);
        assert_eq!(odd.month, 15);
        assert_eq!(odd.day, 31);
        assert_eq!(odd.hour, 31);
        assert_eq!(odd.minute, 63);
        assert_eq!(odd.second, 62);
    }

    #[test]
    fn dates_sort_in_order_of_time() {
        let later = DateTime {
            second: 46,
            ..AFTERNOON
        };
        assert!(DateTime::EARLIEST < AFTERNOON);
        assert!(AFTERNOON < later);
    }

    #[test]
    fn a_fixed_clock_always_says_the_same_thing() {
        let clock = FixedClock(AFTERNOON);
        assert_eq!(clock.now(), AFTERNOON);
        assert_eq!(clock.now(), AFTERNOON);
    }
}
