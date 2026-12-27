//! What DOS asks of a drive.
//!
//! A real DOS reads and writes disk sectors and works out the files
//! itself. This one does not. It asks a drive for files and directories
//! by name, and the drive may keep them however it likes: in memory, or
//! in a directory on the host. [`Drive`] is the list of things DOS may
//! ask.
//!
//! The requests follow the file functions of `INT 21h` as Ralf Brown's
//! Interrupt List describes them (`39h` to `43h`, `56h` and `57h`), and
//! a drive answers a request it cannot carry out with the error code
//! that list gives for the function.

use bitflags::bitflags;

use super::{DateTime, DosError, DosName, DosPath};

bitflags! {
    /// What a directory says about a file besides its name, as DOS
    /// keeps it in one byte.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct Attributes: u8 {
        /// The file may not be written to or deleted.
        const READ_ONLY = 0x01;
        /// The file is left out of ordinary directory listings.
        const HIDDEN = 0x02;
        /// The file belongs to the operating system.
        const SYSTEM = 0x04;
        /// The entry is the name of the disk and not a file.
        const VOLUME_LABEL = 0x08;
        /// The entry is a directory.
        const DIRECTORY = 0x10;
        /// The file has changed since it was last backed up.
        const ARCHIVE = 0x20;
    }
}

impl Attributes {
    /// The attributes a program may give a file or take away from it.
    /// Whether an entry is a directory or a volume label is not
    /// something that can be changed afterward.
    pub const SETTABLE: Attributes = Attributes::READ_ONLY
        .union(Attributes::HIDDEN)
        .union(Attributes::SYSTEM)
        .union(Attributes::ARCHIVE);
}

/// What a directory holds about one file or directory in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Its name.
    pub name: DosName,
    /// Its attributes. A directory has [`Attributes::DIRECTORY`] set.
    pub attributes: Attributes,
    /// Its length in bytes. A directory's is zero.
    pub size: u32,
    /// When it was last written.
    pub modified: DateTime,
}

impl Entry {
    /// Whether this is a directory and not a file.
    pub fn is_directory(&self) -> bool {
        self.attributes.contains(Attributes::DIRECTORY)
    }
}

/// What a program means to do with a file it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read it.
    Read,
    /// Write it.
    Write,
    /// Both.
    ReadWrite,
}

impl Access {
    /// Whether the file may be read.
    pub fn reads(self) -> bool {
        self != Access::Write
    }

    /// Whether the file may be written.
    pub fn writes(self) -> bool {
        self != Access::Read
    }
}

/// Where to move a file's position to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekFrom {
    /// This many bytes from the start of the file.
    Start(u32),
    /// This many bytes on from where the position is now, or back from
    /// it if negative.
    Current(i32),
    /// This many bytes past the end of the file, or back from it if
    /// negative.
    End(i32),
}

impl SeekFrom {
    /// The position this asks for, in a file `length` bytes long whose
    /// position is now `position`.
    ///
    /// DOS keeps a position in 32 bits and does not object to one that
    /// lies past the end of the file, or to a move that runs off either
    /// end of those 32 bits. Such a move wraps around.
    pub fn resolve(self, position: u32, length: u32) -> u32 {
        match self {
            SeekFrom::Start(offset) => offset,
            SeekFrom::Current(offset) => position.wrapping_add_signed(offset),
            SeekFrom::End(offset) => length.wrapping_add_signed(offset),
        }
    }
}

/// A drive's own name for a file it has open. DOS gets one from
/// [`Drive::open`] or [`Drive::create`] and hands it back with every
/// request about that file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// A place that holds files and directories for DOS.
///
/// Every path handed to a drive is a whole path from the drive's root
/// directory.
pub trait Drive {
    /// Opens a file that is already there, with its position at the
    /// start.
    ///
    /// Fails with [`DosError::FileNotFound`] if the file is missing,
    /// [`DosError::PathNotFound`] if its directory is, and
    /// [`DosError::AccessDenied`] if the path names a directory, or the
    /// file is read-only and `access` includes writing.
    fn open(&mut self, path: &DosPath, access: Access) -> Result<FileId, DosError>;

    /// Makes a new, empty file and opens it for reading and writing. A
    /// file already there under that name is emptied and given the new
    /// attributes.
    ///
    /// Fails with [`DosError::PathNotFound`] if the directory is
    /// missing, and [`DosError::AccessDenied`] if what is already there
    /// is a directory, a read-only file or a file that is open, or if
    /// `attributes` asks for a directory or a volume label.
    fn create(&mut self, path: &DosPath, attributes: Attributes) -> Result<FileId, DosError>;

    /// Reads from the file's position into `buffer` and moves the
    /// position past what was read. Returns how many bytes that was,
    /// which is less than the buffer holds when the file ends first and
    /// zero when the position is at or past the end.
    ///
    /// Fails with [`DosError::AccessDenied`] if the file was opened for
    /// writing only.
    fn read(&mut self, file: FileId, buffer: &mut [u8]) -> Result<usize, DosError>;

    /// Writes `bytes` at the file's position, making the file longer if
    /// need be, and moves the position past what was written. Returns
    /// how many bytes that was, which is less than was asked when the
    /// drive fills up first.
    ///
    /// Fails with [`DosError::AccessDenied`] if the file was opened for
    /// reading only.
    fn write(&mut self, file: FileId, bytes: &[u8]) -> Result<usize, DosError>;

    /// Makes the file end at its position, cutting off what lies beyond
    /// or filling out the file to reach it. This is what DOS does when
    /// a program writes no bytes at all.
    ///
    /// Fails with [`DosError::AccessDenied`] if the file was opened for
    /// reading only, or if the drive has no room to fill the file out.
    fn truncate(&mut self, file: FileId) -> Result<(), DosError>;

    /// Moves the file's position and returns the new one. See
    /// [`SeekFrom::resolve`] for the arithmetic.
    fn seek(&mut self, file: FileId, to: SeekFrom) -> Result<u32, DosError>;

    /// When the file was last written.
    fn modified(&mut self, file: FileId) -> Result<DateTime, DosError>;

    /// Sets when the file was last written. A drive has no clock of its
    /// own, so this is also how a file that has been written gets the
    /// time of day: DOS sets it.
    fn set_modified(&mut self, file: FileId, time: DateTime) -> Result<(), DosError>;

    /// Closes the file, after which its [`FileId`] means nothing.
    fn close(&mut self, file: FileId);

    /// What the directory holds about a file or directory.
    ///
    /// Fails with [`DosError::FileNotFound`] if it is missing, which
    /// includes asking about the root directory, since no directory
    /// holds an entry for that. Fails with [`DosError::PathNotFound`]
    /// if the directory it should be in is missing.
    fn entry(&mut self, path: &DosPath) -> Result<Entry, DosError>;

    /// Everything in a directory.
    ///
    /// Fails with [`DosError::PathNotFound`] if the path does not name
    /// a directory.
    fn list(&mut self, directory: &DosPath) -> Result<Vec<Entry>, DosError>;

    /// Deletes a file.
    ///
    /// Fails with [`DosError::FileNotFound`] if the file is missing,
    /// [`DosError::PathNotFound`] if its directory is, and
    /// [`DosError::AccessDenied`] if the path names a directory, a
    /// read-only file or a file that is open.
    fn delete(&mut self, path: &DosPath) -> Result<(), DosError>;

    /// Gives a file a new name, a new directory, or both, or gives a
    /// directory a new name where it is.
    ///
    /// Fails with [`DosError::FileNotFound`] if `from` is missing,
    /// [`DosError::PathNotFound`] if either directory is, and
    /// [`DosError::AccessDenied`] if something is already there under
    /// the new name, the file is open, or a directory would move to a
    /// different directory.
    fn rename(&mut self, from: &DosPath, to: &DosPath) -> Result<(), DosError>;

    /// Makes a new, empty directory.
    ///
    /// Fails with [`DosError::PathNotFound`] if the directory it should
    /// go in is missing, and [`DosError::AccessDenied`] if something is
    /// already there under that name.
    fn make_directory(&mut self, path: &DosPath) -> Result<(), DosError>;

    /// Removes a directory that has nothing in it.
    ///
    /// Fails with [`DosError::PathNotFound`] if the path does not name
    /// a directory, and [`DosError::AccessDenied`] if the directory has
    /// something in it or is the root.
    fn remove_directory(&mut self, path: &DosPath) -> Result<(), DosError>;

    /// Changes a file's or directory's attributes to the ones given.
    /// Only those in [`Attributes::SETTABLE`] count.
    ///
    /// Fails as [`Drive::entry`] does when there is nothing there.
    fn set_attributes(&mut self, path: &DosPath, attributes: Attributes) -> Result<(), DosError>;

    /// How many bytes the drive holds when empty.
    fn total_bytes(&self) -> u64;

    /// How many more bytes the drive has room for.
    fn free_bytes(&self) -> u64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_attribute_bits_are_the_ones_dos_uses() {
        assert_eq!(Attributes::READ_ONLY.bits(), 0x01);
        assert_eq!(Attributes::DIRECTORY.bits(), 0x10);
        assert_eq!(Attributes::ARCHIVE.bits(), 0x20);
        assert_eq!(Attributes::SETTABLE.bits(), 0x27);
    }

    #[test]
    fn access_says_what_it_allows() {
        assert!(Access::Read.reads() && !Access::Read.writes());
        assert!(!Access::Write.reads() && Access::Write.writes());
        assert!(Access::ReadWrite.reads() && Access::ReadWrite.writes());
    }

    #[test]
    fn a_seek_counts_from_the_start_the_position_or_the_end() {
        assert_eq!(SeekFrom::Start(7).resolve(3, 10), 7);
        assert_eq!(SeekFrom::Current(4).resolve(3, 10), 7);
        assert_eq!(SeekFrom::Current(-2).resolve(3, 10), 1);
        assert_eq!(SeekFrom::End(0).resolve(3, 10), 10);
        assert_eq!(SeekFrom::End(-4).resolve(3, 10), 6);
    }

    #[test]
    fn a_seek_may_go_past_the_end() {
        assert_eq!(SeekFrom::Start(50).resolve(3, 10), 50);
        assert_eq!(SeekFrom::End(5).resolve(3, 10), 15);
    }

    #[test]
    fn a_seek_off_the_end_of_32_bits_wraps_around() {
        assert_eq!(SeekFrom::Current(-4).resolve(3, 10), 0xFFFF_FFFF);
        assert_eq!(SeekFrom::Current(2).resolve(0xFFFF_FFFF, 10), 1);
    }
}
