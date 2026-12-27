//! The error codes DOS reports.
//!
//! When a DOS function fails it hands the program a number saying why.
//! The numbers here are the ones in the "extended error code" table of
//! Ralf Brown's Interrupt List (under `INT 21h` function `59h`), where
//! the first eighteen are the codes DOS 2 introduced along with file
//! handles.
//!
//! A drive reports its failures with the same codes, so that what a
//! drive says can go to the program unchanged.

use std::fmt;

/// Why a DOS function, or a drive, could not do what it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DosError {
    /// The function number is not one DOS knows.
    InvalidFunction,
    /// The directory is there and the file is not.
    FileNotFound,
    /// Some directory on the way to the file is not there.
    PathNotFound,
    /// There is no room for another open file.
    TooManyOpenFiles,
    /// The file or directory is there and may not be used this way.
    AccessDenied,
    /// The handle does not stand for an open file.
    InvalidHandle,
    /// The chain of memory control blocks is damaged.
    ArenaTrashed,
    /// There is not enough free memory.
    InsufficientMemory,
    /// The address is not that of a memory block.
    InvalidBlock,
    /// The environment block is malformed.
    InvalidEnvironment,
    /// The program file is malformed.
    InvalidFormat,
    /// The access mode asked for is not one DOS knows.
    InvalidAccess,
    /// The data handed over makes no sense.
    InvalidData,
    /// There is no such drive.
    InvalidDrive,
    /// The directory to remove is the current one.
    RemoveCurrentDirectory,
    /// The two names are on different drives.
    NotSameDevice,
    /// A directory search has run out of matches.
    NoMoreFiles,
    /// The drive may not be written to.
    WriteProtected,
    /// The file is already there.
    FileExists,
}

impl DosError {
    /// The number DOS gives a program for this error.
    pub fn code(self) -> u16 {
        match self {
            DosError::InvalidFunction => 0x01,
            DosError::FileNotFound => 0x02,
            DosError::PathNotFound => 0x03,
            DosError::TooManyOpenFiles => 0x04,
            DosError::AccessDenied => 0x05,
            DosError::InvalidHandle => 0x06,
            DosError::ArenaTrashed => 0x07,
            DosError::InsufficientMemory => 0x08,
            DosError::InvalidBlock => 0x09,
            DosError::InvalidEnvironment => 0x0A,
            DosError::InvalidFormat => 0x0B,
            DosError::InvalidAccess => 0x0C,
            DosError::InvalidData => 0x0D,
            DosError::InvalidDrive => 0x0F,
            DosError::RemoveCurrentDirectory => 0x10,
            DosError::NotSameDevice => 0x11,
            DosError::NoMoreFiles => 0x12,
            DosError::WriteProtected => 0x13,
            DosError::FileExists => 0x50,
        }
    }
}

impl fmt::Display for DosError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            DosError::InvalidFunction => "invalid function",
            DosError::FileNotFound => "file not found",
            DosError::PathNotFound => "path not found",
            DosError::TooManyOpenFiles => "too many open files",
            DosError::AccessDenied => "access denied",
            DosError::InvalidHandle => "invalid handle",
            DosError::ArenaTrashed => "memory control blocks destroyed",
            DosError::InsufficientMemory => "insufficient memory",
            DosError::InvalidBlock => "invalid memory block address",
            DosError::InvalidEnvironment => "invalid environment",
            DosError::InvalidFormat => "invalid format",
            DosError::InvalidAccess => "invalid access code",
            DosError::InvalidData => "invalid data",
            DosError::InvalidDrive => "invalid drive",
            DosError::RemoveCurrentDirectory => "attempt to remove the current directory",
            DosError::NotSameDevice => "not the same device",
            DosError::NoMoreFiles => "no more files",
            DosError::WriteProtected => "drive is write-protected",
            DosError::FileExists => "file exists",
        };
        f.write_str(text)
    }
}

impl std::error::Error for DosError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codes_are_the_ones_dos_documents() {
        assert_eq!(DosError::FileNotFound.code(), 2);
        assert_eq!(DosError::PathNotFound.code(), 3);
        assert_eq!(DosError::AccessDenied.code(), 5);
        assert_eq!(DosError::InvalidDrive.code(), 15);
        assert_eq!(DosError::NoMoreFiles.code(), 18);
        assert_eq!(DosError::FileExists.code(), 80);
    }

    #[test]
    fn an_error_describes_itself() {
        assert_eq!(DosError::FileNotFound.to_string(), "file not found");
    }
}
