//! What the emulator needs from outside itself.
//!
//! A PC has disks and a clock. The emulator has neither, and it never
//! goes looking for the host's: it does not open a file or ask the time
//! on its own, with the one exception of a [`HostDirectory`] drive,
//! which reads and writes the directory it was given and nothing else. Whoever builds an emulator hands it a [`Host`] holding
//! the drives the guest should see and the clock it should go by, and
//! everything the emulator learns about the outside world comes through
//! that. Hand two emulators the same drives and the same clock and they
//! do the same thing.
//!
//! The pieces:
//!
//! - [`DosName`] and [`DosPath`] are checked DOS file names and paths.
//! - [`Drive`] is what DOS asks of a drive. [`MemoryDrive`] is a drive
//!   that keeps its files in memory, and [`HostDirectory`] is one that
//!   keeps them in a directory on the host.
//! - [`Clock`] is where the date and time come from, and [`FixedClock`]
//!   is a clock that always gives the same answer.
//! - [`DosError`] is the error codes DOS and its drives report.

mod clock;
mod drive;
mod error;
mod host_directory;
mod memory_drive;
mod path;

pub use clock::{Clock, DateTime, FixedClock};
pub use drive::{Access, Attributes, Drive, Entry, FileId, SeekFrom};
pub use error::DosError;
pub use host_directory::HostDirectory;
pub use memory_drive::MemoryDrive;
pub use path::{DosName, DosPath};

/// How many drive letters there are.
const DRIVE_LETTERS: usize = 26;

/// The drives and the clock an emulator is given.
pub struct Host {
    /// The drive mounted at each letter, `A` first.
    drives: [Option<Box<dyn Drive>>; DRIVE_LETTERS],
    clock: Box<dyn Clock>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A drive or a clock need not be able to describe itself, so
        // this says which letters have drives and leaves it there.
        f.debug_struct("Host")
            .field("drives", &self.letters())
            .finish_non_exhaustive()
    }
}

impl Default for Host {
    /// No drives, and a clock stopped at the start of 1980.
    fn default() -> Self {
        Host::new(Box::new(FixedClock(DateTime::EARLIEST)))
    }
}

impl Host {
    /// A host with the given clock and no drives.
    pub fn new(clock: Box<dyn Clock>) -> Host {
        Host {
            drives: std::array::from_fn(|_| None),
            clock,
        }
    }

    /// Makes a drive the guest's drive `letter`, in place of any drive
    /// already at that letter. The letter may be in either case.
    ///
    /// Fails with [`DosError::InvalidDrive`] if `letter` is not a
    /// letter from A to Z.
    pub fn mount(&mut self, letter: char, drive: Box<dyn Drive>) -> Result<(), DosError> {
        let index = index_of(letter).ok_or(DosError::InvalidDrive)?;
        self.drives[index] = Some(drive);
        Ok(())
    }

    /// The drive at a letter, if there is one.
    pub fn drive(&mut self, letter: char) -> Option<&mut (dyn Drive + 'static)> {
        self.drives[index_of(letter)?].as_deref_mut()
    }

    /// The letters that have drives, in order.
    pub fn letters(&self) -> Vec<char> {
        (b'A'..=b'Z')
            .zip(&self.drives)
            .filter(|(_, drive)| drive.is_some())
            .map(|(letter, _)| char::from(letter))
            .collect()
    }

    /// The date and time by the host's clock.
    pub fn now(&self) -> DateTime {
        self.clock.now()
    }
}

/// Where a drive letter falls among the 26, counting `A` as 0.
fn index_of(letter: char) -> Option<usize> {
    let letter = letter.to_ascii_uppercase();
    letter
        .is_ascii_uppercase()
        .then(|| letter as usize - 'A' as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive_holding(name: &str) -> Box<dyn Drive> {
        let mut drive = MemoryDrive::new();
        drive.insert(name, b"").unwrap();
        Box::new(drive)
    }

    fn holds(host: &mut Host, letter: char, name: &str) -> bool {
        let path = DosPath::parse(name).unwrap();
        host.drive(letter)
            .is_some_and(|drive| drive.entry(&path).is_ok())
    }

    #[test]
    fn a_host_starts_with_no_drives_and_a_stopped_clock() {
        let mut host = Host::default();
        assert_eq!(host.letters(), []);
        assert!(host.drive('C').is_none());
        assert_eq!(host.now(), DateTime::EARLIEST);
    }

    #[test]
    fn a_host_describes_itself_by_its_drive_letters() {
        let mut host = Host::default();
        host.mount('C', drive_holding("A")).unwrap();
        assert_eq!(format!("{host:?}"), "Host { drives: ['C'], .. }");
    }

    #[test]
    fn a_host_goes_by_the_clock_it_is_given() {
        let noon = DateTime {
            year: 1991,
            hour: 12,
            ..DateTime::EARLIEST
        };
        let host = Host::new(Box::new(FixedClock(noon)));
        assert_eq!(host.now(), noon);
    }

    #[test]
    fn a_drive_is_found_at_the_letter_it_was_mounted_at() {
        let mut host = Host::default();
        host.mount('C', drive_holding("ON.C")).unwrap();
        host.mount('a', drive_holding("ON.A")).unwrap();
        assert_eq!(host.letters(), ['A', 'C']);
        assert!(holds(&mut host, 'C', "ON.C"));
        assert!(holds(&mut host, 'c', "ON.C"));
        assert!(holds(&mut host, 'A', "ON.A"));
        assert!(!holds(&mut host, 'A', "ON.C"));
        assert!(host.drive('B').is_none());
    }

    #[test]
    fn mounting_at_a_letter_in_use_replaces_the_drive() {
        let mut host = Host::default();
        host.mount('C', drive_holding("FIRST")).unwrap();
        host.mount('C', drive_holding("SECOND")).unwrap();
        assert_eq!(host.letters(), ['C']);
        assert!(holds(&mut host, 'C', "SECOND"));
        assert!(!holds(&mut host, 'C', "FIRST"));
    }

    #[test]
    fn every_letter_and_nothing_else_names_a_drive() {
        let mut host = Host::default();
        assert_eq!(host.mount('Z', drive_holding("A")), Ok(()));
        for letter in ['1', '@', '[', ':', ' ', 'é'] {
            assert_eq!(
                host.mount(letter, drive_holding("A")),
                Err(DosError::InvalidDrive),
                "{letter:?}"
            );
            assert!(host.drive(letter).is_none());
        }
    }
}
