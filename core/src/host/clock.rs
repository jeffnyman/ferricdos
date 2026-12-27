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
//!
//! A host keeps a file's time differently, as a count of seconds from
//! the start of 1970, so a date can also be turned into such a count
//! and back. The arithmetic is the Gregorian calendar's and nothing
//! more: a year divisible by four is a leap year, unless it is also
//! divisible by 100 and not by 400.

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

    /// The last moment a DOS date can name: two seconds before the end
    /// of 2107.
    pub const LATEST: DateTime = DateTime {
        year: 2107,
        month: 12,
        day: 31,
        hour: 23,
        minute: 59,
        second: 58,
        hundredths: 0,
    };

    /// Whether this is a moment that exists: a real day of a real month
    /// in a year from 1970 on, and a time of day within it.
    pub fn is_valid(&self) -> bool {
        self.year >= 1970
            && (1..=12).contains(&self.month)
            && (1..=days_in_month(self.year, self.month)).contains(&self.day)
            && self.hour < 24
            && self.minute < 60
            && self.second < 60
            && self.hundredths < 100
    }

    /// How many seconds this is after the start of 1970, which is how a
    /// host counts time. No time zone comes into it: the start of 1970
    /// is taken to be on the same clock as this date.
    ///
    /// A year before 1970 counts as 1970, and the hundredths are
    /// dropped.
    pub fn seconds_since_1970(&self) -> i64 {
        let year = self.year.max(1970);
        let mut days: i64 = (1970..year).map(days_in_year).sum();
        days += (1..self.month.min(12))
            .map(|month| i64::from(days_in_month(year, month)))
            .sum::<i64>();
        days += i64::from(self.day.max(1)) - 1;
        days * SECONDS_IN_DAY
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second)
    }

    /// The date and time that many seconds after the start of 1970.
    ///
    /// A count below zero gives the start of 1970, and one that runs
    /// past the year 9999 gives the last second of that year.
    pub fn from_seconds_since_1970(seconds: i64) -> DateTime {
        let seconds = seconds.max(0);
        let mut days = seconds / SECONDS_IN_DAY;
        let time = seconds % SECONDS_IN_DAY;

        let mut year = 1970;
        while days >= days_in_year(year) {
            if year == 9999 {
                return DateTime {
                    year,
                    month: 12,
                    day: 31,
                    hour: 23,
                    minute: 59,
                    second: 59,
                    hundredths: 0,
                };
            }
            days -= days_in_year(year);
            year += 1;
        }
        let mut month = 1;
        while days >= i64::from(days_in_month(year, month)) {
            days -= i64::from(days_in_month(year, month));
            month += 1;
        }

        DateTime {
            year,
            month,
            day: days as u8 + 1,
            hour: (time / 3600) as u8,
            minute: (time / 60 % 60) as u8,
            second: (time % 60) as u8,
            hundredths: 0,
        }
    }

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

const SECONDS_IN_DAY: i64 = 24 * 60 * 60;

/// Whether February has 29 days that year.
fn is_leap_year(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_year(year: u16) -> i64 {
    if is_leap_year(year) { 366 } else { 365 }
}

/// How many days a month has, for a month from 1 to 12.
fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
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
    fn a_real_moment_is_valid() {
        assert!(AFTERNOON.is_valid());
        assert!(DateTime::EARLIEST.is_valid());
        assert!(DateTime::LATEST.is_valid());
        let leap_day = DateTime {
            year: 1992,
            month: 2,
            day: 29,
            ..AFTERNOON
        };
        assert!(leap_day.is_valid());
    }

    #[test]
    fn a_moment_that_does_not_exist_is_not_valid() {
        let wrong = [
            DateTime {
                year: 1969,
                ..AFTERNOON
            },
            DateTime {
                month: 0,
                ..AFTERNOON
            },
            DateTime {
                month: 13,
                ..AFTERNOON
            },
            DateTime {
                day: 0,
                ..AFTERNOON
            },
            DateTime {
                day: 31,
                ..AFTERNOON
            },
            DateTime {
                month: 2,
                day: 29,
                ..AFTERNOON
            },
            DateTime {
                hour: 24,
                ..AFTERNOON
            },
            DateTime {
                minute: 60,
                ..AFTERNOON
            },
            DateTime {
                second: 60,
                ..AFTERNOON
            },
            DateTime {
                hundredths: 100,
                ..AFTERNOON
            },
        ];
        for moment in wrong {
            assert!(!moment.is_valid(), "{moment:?}");
        }
    }

    #[test]
    fn a_century_year_is_a_leap_year_one_time_in_four() {
        assert!(is_leap_year(2000));
        assert!(!is_leap_year(1900));
        assert!(!is_leap_year(2100));
        assert!(is_leap_year(1996));
        assert!(!is_leap_year(1991));
    }

    #[test]
    fn a_date_counts_seconds_from_1970() {
        let start = DateTime {
            year: 1970,
            ..DateTime::EARLIEST
        };
        assert_eq!(start.seconds_since_1970(), 0);
        // Ten years, two of them leap years.
        assert_eq!(DateTime::EARLIEST.seconds_since_1970(), 3652 * 86_400);
        assert_eq!(AFTERNOON.seconds_since_1970(), 676_477_845);
        let march_2000 = DateTime {
            year: 2000,
            month: 3,
            ..DateTime::EARLIEST
        };
        assert_eq!(march_2000.seconds_since_1970(), 951_868_800);
    }

    #[test]
    fn a_count_of_seconds_turns_back_into_a_date() {
        let start = DateTime {
            year: 1970,
            ..DateTime::EARLIEST
        };
        let whole = DateTime {
            hundredths: 0,
            ..AFTERNOON
        };
        assert_eq!(DateTime::from_seconds_since_1970(0), start);
        assert_eq!(DateTime::from_seconds_since_1970(676_477_845), whole);
        assert_eq!(
            DateTime::from_seconds_since_1970(951_868_800 - 1),
            DateTime {
                year: 2000,
                month: 2,
                day: 29,
                hour: 23,
                minute: 59,
                second: 59,
                hundredths: 0,
            }
        );
    }

    #[test]
    fn every_day_survives_the_trip_to_seconds_and_back() {
        let mut seconds = 0;
        let end = DateTime::LATEST.seconds_since_1970();
        while seconds <= end {
            let date = DateTime::from_seconds_since_1970(seconds);
            assert!(date.is_valid(), "{date:?}");
            assert_eq!(date.seconds_since_1970(), seconds, "{date:?}");
            // A day and a bit, so the time of day varies too.
            seconds += 86_400 + 3_661;
        }
    }

    #[test]
    fn a_count_out_of_range_gives_the_nearest_date_there_is() {
        let start = DateTime {
            year: 1970,
            ..DateTime::EARLIEST
        };
        assert_eq!(DateTime::from_seconds_since_1970(-5), start);
        let last = DateTime::from_seconds_since_1970(i64::MAX);
        assert_eq!((last.year, last.month, last.day), (9999, 12, 31));
        assert_eq!((last.hour, last.minute, last.second), (23, 59, 59));
    }

    #[test]
    fn a_date_before_1970_counts_as_the_start_of_it() {
        let early = DateTime {
            year: 1960,
            ..DateTime::EARLIEST
        };
        assert_eq!(early.seconds_since_1970(), 0);
    }

    #[test]
    fn a_fixed_clock_always_says_the_same_thing() {
        let clock = FixedClock(AFTERNOON);
        assert_eq!(clock.now(), AFTERNOON);
        assert_eq!(clock.now(), AFTERNOON);
    }
}
