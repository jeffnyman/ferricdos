//! What the emulator needs from outside itself.
//!
//! A PC has disks and a clock. The emulator has neither, and it never
//! goes looking for the host's: it does not open a file or ask the time
//! on its own. Whoever builds an emulator hands it the drives the guest
//! should see and the clock it should go by, and everything the
//! emulator learns about the outside world comes through those. Hand
//! two emulators the same drives and the same clock and they do the
//! same thing.
//!
//! The pieces:
//!
//! - [`DosName`] and [`DosPath`] are checked DOS file names and paths.
//! - [`Drive`] is what DOS asks of a drive, and [`MemoryDrive`] is a
//!   drive that keeps its files in memory.
//! - [`Clock`] is where the date and time come from, and [`FixedClock`]
//!   is a clock that always gives the same answer.
//! - [`DosError`] is the error codes DOS and its drives report.

mod clock;
mod drive;
mod error;
mod memory_drive;
mod path;

pub use clock::{Clock, DateTime, FixedClock};
pub use drive::{Access, Attributes, Drive, Entry, FileId, SeekFrom};
pub use error::DosError;
pub use memory_drive::MemoryDrive;
pub use path::{DosName, DosPath};
