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
//! - [`DosError`] is the error codes DOS and its drives report.

mod error;
mod path;

pub use error::DosError;
pub use path::{DosName, DosPath};
