//! Working out which file a program means.
//!
//! A drive only understands whole paths from its root, made of names
//! that have already been checked. A program hands DOS something
//! looser: a string of bytes ending in a zero, which may start with a
//! drive letter, may count from the current directory instead of the
//! root, and may wander through `.` and `..` on the way. Turning the
//! one into the other is done here.
//!
//! The rules are DOS's, as programs have always relied on them and as
//! Ralf Brown's Interrupt List describes them under the functions that
//! take a path (`INT 21h` function `3Dh` and its neighbors):
//!
//! - `C:` in front names a drive. Without it, the path is on the
//!   current drive.
//! - A path that starts with a slash counts from the root. One that
//!   does not counts from the drive's current directory.
//! - Either slash separates names, and case does not matter.
//! - `.` is the directory itself and `..` is the one above it.
//! - A name too long to be a DOS name is cut to fit: `LONGNAMES.TEXT`
//!   means `LONGNAME.TEX`.
//!
//! A handful of names are not files at all. `CON`, `NUL`, `AUX`, `PRN`
//! and the numbered `COM` and `LPT` ports are devices, and they are
//! devices in every directory and with any extension, so that
//! `C:\WORK\NUL.TXT` is still the null device.

use std::collections::BTreeMap;

use crate::host::{DosError, DosName, DosPath, Host};
use crate::memory::{Memory, physical_address};

/// The longest path DOS reads from a program, in bytes. DOS's own
/// limit on a path is shorter. This is just where a string with no
/// zero at its end gets cut off.
const LONGEST_PATH: u16 = 128;

/// A device that a name can stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Device {
    /// `CON`: the keyboard and the screen.
    Console,
    /// `NUL`, and for now the serial and printer ports too, which have
    /// nothing attached: whatever is written is dropped, and there is
    /// never anything to read.
    Null,
}

/// A file or directory on a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Location {
    /// The drive, counting A as 0.
    pub drive: u8,
    pub path: DosPath,
}

impl Location {
    /// The drive's letter.
    pub fn letter(&self) -> char {
        letter(self.drive)
    }
}

/// The letter of a drive, counting A as 0.
pub(super) fn letter(drive: u8) -> char {
    char::from(b'A' + drive)
}

/// Where a program is: its current drive, and its current directory
/// on each drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Directories {
    /// The current drive, counting A as 0.
    pub current_drive: u8,
    /// The current directory of each drive that has left its root.
    current: BTreeMap<u8, DosPath>,
}

impl Default for Directories {
    /// On drive C, with every drive at its root.
    fn default() -> Self {
        Directories {
            current_drive: 2,
            current: BTreeMap::new(),
        }
    }
}

impl Directories {
    /// As things stand when DOS starts: every drive at its root, and
    /// the current drive C if there is one, or else the first drive
    /// there is.
    pub fn at_start(host: &Host) -> Directories {
        let letters = host.letters();
        let first = if letters.contains(&'C') {
            Some('C')
        } else {
            letters.first().copied()
        };
        Directories {
            current_drive: first.map_or(2, |letter| letter as u8 - b'A'),
            current: BTreeMap::new(),
        }
    }

    /// The current directory of a drive.
    pub fn directory(&self, drive: u8) -> DosPath {
        self.current.get(&drive).cloned().unwrap_or_default()
    }

    /// Makes a directory the current one of its drive.
    pub fn set_directory(&mut self, drive: u8, path: DosPath) {
        if path.is_root() {
            self.current.remove(&drive);
        } else {
            self.current.insert(drive, path);
        }
    }

    /// Splits what a program is searching for into the directory to
    /// search and the pattern to look for there, which is whatever
    /// follows the last slash or colon and may have `?` and `*` in it.
    pub fn resolve_pattern<'a>(&self, text: &'a [u8]) -> Result<(Location, &'a [u8]), DosError> {
        let split = text
            .iter()
            .rposition(|byte| matches!(byte, b'\\' | b'/' | b':'))
            .map_or(0, |place| place + 1);
        let (directory, pattern) = text.split_at(split);
        let location = if directory.is_empty() {
            self.resolve(b".")?
        } else {
            self.resolve(directory)?
        };
        Ok((location, pattern))
    }

    /// Works out the drive and whole path that a program's path means.
    ///
    /// Fails with [`DosError::PathNotFound`] if the path is empty, or
    /// climbs above the root, or has a name in it that DOS could not
    /// hold. If the name at fault is the last one, the failure is
    /// [`DosError::FileNotFound`] instead, since the directories on the
    /// way were all right.
    pub fn resolve(&self, text: &[u8]) -> Result<Location, DosError> {
        if text.is_empty() {
            return Err(DosError::PathNotFound);
        }
        let (drive, rest) = match text {
            [letter, b':', rest @ ..] if letter.is_ascii_alphabetic() => {
                (letter.to_ascii_uppercase() - b'A', rest)
            }
            _ => (self.current_drive, text),
        };

        let is_slash = |byte: &u8| *byte == b'\\' || *byte == b'/';
        let from_root = rest.first().is_some_and(is_slash);
        let mut names = if from_root {
            Vec::new()
        } else {
            self.directory(drive).names().to_vec()
        };

        let parts: Vec<&[u8]> = rest.split(is_slash).collect();
        let last = parts.len() - 1;
        for (place, part) in parts.into_iter().enumerate() {
            match part {
                // Nothing before a leading slash, nothing after a
                // trailing one, and nothing at all in `C:`.
                b"" if place == 0 || place == last => {}
                b"" => return Err(DosError::PathNotFound),
                b"." => {}
                b".." => {
                    names.pop().ok_or(DosError::PathNotFound)?;
                }
                _ => {
                    let name = shortened(part).ok_or(if place == last {
                        DosError::FileNotFound
                    } else {
                        DosError::PathNotFound
                    })?;
                    names.push(name);
                }
            }
        }
        Ok(Location {
            drive,
            path: names.into_iter().collect(),
        })
    }
}

/// The DOS name a program's spelling of one comes to: the part before
/// the first period cut to eight characters and the part after it cut
/// to three.
///
/// Spaces at the end of either part are not part of the name. DOS
/// keeps a name as eight characters and three with spaces filling
/// what is left over, so `PT` followed by a space is the same
/// extension as `PT`. Captain Comic counts on that: it builds its
/// file names in a field of fixed width and leaves the spaces in.
fn shortened(part: &[u8]) -> Option<DosName> {
    let text = std::str::from_utf8(part).ok()?;
    let mut pieces = text.split('.');
    let cut = |piece: &str, length| -> String {
        let piece: String = piece.chars().take(length).collect();
        piece.trim_end_matches(' ').to_string()
    };
    let base = cut(pieces.next()?, 8);
    let extension = cut(pieces.next().unwrap_or(""), 3);
    let name = if extension.is_empty() {
        base
    } else {
        format!("{base}.{extension}")
    };
    DosName::parse(&name).ok()
}

/// The device a path names, if its last name is that of one.
pub(super) fn device(text: &[u8]) -> Option<Device> {
    let last = text
        .rsplit(|byte| matches!(byte, b'\\' | b'/' | b':'))
        .next()?;
    let base = last.split(|byte| *byte == b'.').next()?;
    match base.to_ascii_uppercase().as_slice() {
        b"CON" => Some(Device::Console),
        b"NUL" | b"AUX" | b"PRN" | b"COM1" | b"COM2" | b"COM3" | b"COM4" | b"LPT1" | b"LPT2"
        | b"LPT3" => Some(Device::Null),
        _ => None,
    }
}

/// Reads the path a program has left at a segment and offset: the
/// bytes up to a zero.
pub(super) fn read(mem: &Memory, segment: u16, offset: u16) -> Vec<u8> {
    (0..LONGEST_PATH)
        .map(|distance| mem.read_u8(physical_address(segment, offset.wrapping_add(distance))))
        .take_while(|byte| *byte != 0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryDrive;

    fn resolve(text: &str) -> Result<(char, String), DosError> {
        let location = Directories::default().resolve(text.as_bytes())?;
        Ok((location.letter(), location.path.to_string()))
    }

    /// A program in `\GAMES\ROGUE` on drive C, with drive A's current
    /// directory at `\SAVES`.
    fn in_a_directory() -> Directories {
        let mut directories = Directories::default();
        directories
            .current
            .insert(2, DosPath::parse("GAMES\\ROGUE").unwrap());
        directories
            .current
            .insert(0, DosPath::parse("SAVES").unwrap());
        directories
    }

    fn resolve_from(text: &str) -> Result<(char, String), DosError> {
        let location = in_a_directory().resolve(text.as_bytes())?;
        Ok((location.letter(), location.path.to_string()))
    }

    fn found(letter: char, path: &str) -> Result<(char, String), DosError> {
        Ok((letter, path.to_string()))
    }

    #[test]
    fn a_whole_path_means_what_it_says() {
        assert_eq!(
            resolve("C:\\GAMES\\ROGUE.EXE"),
            found('C', "\\GAMES\\ROGUE.EXE")
        );
        assert_eq!(resolve("A:\\FILE"), found('A', "\\FILE"));
    }

    #[test]
    fn case_and_the_kind_of_slash_do_not_matter() {
        assert_eq!(
            resolve("c:/games/rogue.exe"),
            found('C', "\\GAMES\\ROGUE.EXE")
        );
        assert_eq!(resolve("b:/x\\y/z"), found('B', "\\X\\Y\\Z"));
    }

    #[test]
    fn a_path_with_no_drive_is_on_the_current_one() {
        assert_eq!(resolve("\\FILE.TXT"), found('C', "\\FILE.TXT"));
        let on_a = Directories {
            current_drive: 0,
            ..Directories::default()
        };
        assert_eq!(on_a.resolve(b"FILE.TXT").unwrap().letter(), 'A');
    }

    #[test]
    fn a_path_with_no_leading_slash_counts_from_the_current_directory() {
        assert_eq!(
            resolve_from("SAVE.DAT"),
            found('C', "\\GAMES\\ROGUE\\SAVE.DAT")
        );
        assert_eq!(resolve_from("\\SAVE.DAT"), found('C', "\\SAVE.DAT"));
        assert_eq!(
            resolve_from("DATA\\MAP"),
            found('C', "\\GAMES\\ROGUE\\DATA\\MAP")
        );
    }

    #[test]
    fn each_drive_has_a_current_directory_of_its_own() {
        assert_eq!(resolve_from("A:ONE.SAV"), found('A', "\\SAVES\\ONE.SAV"));
        assert_eq!(resolve_from("A:\\ONE.SAV"), found('A', "\\ONE.SAV"));
        assert_eq!(resolve_from("B:ONE.SAV"), found('B', "\\ONE.SAV"));
    }

    #[test]
    fn dot_is_here_and_dot_dot_is_up() {
        assert_eq!(
            resolve_from(".\\SAVE.DAT"),
            found('C', "\\GAMES\\ROGUE\\SAVE.DAT")
        );
        assert_eq!(
            resolve_from("..\\HACK\\SAVE.DAT"),
            found('C', "\\GAMES\\HACK\\SAVE.DAT")
        );
        assert_eq!(resolve_from("..\\..\\FILE"), found('C', "\\FILE"));
        assert_eq!(resolve_from("\\A\\B\\..\\C\\.\\D"), found('C', "\\A\\C\\D"));
        assert_eq!(resolve_from("."), found('C', "\\GAMES\\ROGUE"));
        assert_eq!(resolve_from(".."), found('C', "\\GAMES"));
    }

    #[test]
    fn there_is_nothing_above_the_root() {
        assert_eq!(resolve("\\.."), Err(DosError::PathNotFound));
        assert_eq!(
            resolve_from("..\\..\\..\\FILE"),
            Err(DosError::PathNotFound)
        );
    }

    #[test]
    fn a_drive_alone_or_a_slash_alone_is_a_directory() {
        assert_eq!(resolve("\\"), found('C', "\\"));
        assert_eq!(resolve("A:\\"), found('A', "\\"));
        assert_eq!(resolve_from("C:"), found('C', "\\GAMES\\ROGUE"));
        assert_eq!(resolve_from("A:"), found('A', "\\SAVES"));
        assert_eq!(resolve("GAMES\\"), found('C', "\\GAMES"));
    }

    #[test]
    fn an_empty_path_is_no_path() {
        assert_eq!(resolve(""), Err(DosError::PathNotFound));
    }

    #[test]
    fn two_slashes_together_are_refused() {
        assert_eq!(resolve("A\\\\B"), Err(DosError::PathNotFound));
        assert_eq!(resolve("\\\\A"), Err(DosError::PathNotFound));
    }

    #[test]
    fn a_name_that_is_too_long_is_cut_to_fit() {
        assert_eq!(resolve("\\LONGNAMES.TEXT"), found('C', "\\LONGNAME.TEX"));
        assert_eq!(resolve("\\A.B.C"), found('C', "\\A.B"));
        assert_eq!(resolve("\\FILE."), found('C', "\\FILE"));
        assert_eq!(resolve("\\DIRECTORIES\\X"), found('C', "\\DIRECTOR\\X"));
    }

    #[test]
    fn spaces_at_the_end_of_a_name_are_not_part_of_it() {
        assert_eq!(resolve("\\FOREST0.PT   "), found('C', "\\FOREST0.PT"));
        assert_eq!(resolve("\\FOREST.TT2   "), found('C', "\\FOREST.TT2"));
        assert_eq!(resolve("\\FOREST  .PT"), found('C', "\\FOREST.PT"));
        assert_eq!(resolve("\\FOREST   "), found('C', "\\FOREST"));
        assert_eq!(resolve("\\DIR  \\A.B "), found('C', "\\DIR\\A.B"));
    }

    #[test]
    fn a_bad_name_is_a_missing_file_at_the_end_and_a_missing_path_before_it() {
        assert_eq!(resolve("\\DIR\\BAD*NAME"), Err(DosError::FileNotFound));
        assert_eq!(resolve("\\BAD*NAME\\FILE"), Err(DosError::PathNotFound));
        assert_eq!(resolve("\\A B"), Err(DosError::FileNotFound));
        assert_eq!(resolve("\\.TXT"), Err(DosError::FileNotFound));
        assert_eq!(resolve("\\..."), Err(DosError::FileNotFound));
        assert_eq!(
            Directories::default().resolve(b"\\CAF\x82"),
            Err(DosError::FileNotFound)
        );
    }

    #[test]
    fn a_colon_anywhere_else_is_a_bad_name() {
        assert_eq!(resolve("1:\\FILE"), Err(DosError::PathNotFound));
        assert_eq!(resolve("\\A:B"), Err(DosError::FileNotFound));
    }

    #[test]
    fn the_current_directory_of_a_drive_can_be_changed() {
        let mut directories = Directories::default();
        directories.set_directory(2, DosPath::parse("WORK").unwrap());
        assert_eq!(
            directories.resolve(b"FILE").unwrap().path.to_string(),
            "\\WORK\\FILE"
        );
        directories.set_directory(2, DosPath::root());
        assert_eq!(directories, Directories::default());
    }

    #[test]
    fn a_search_is_split_into_where_to_look_and_what_for() {
        let split = |text: &'static str| {
            let (location, pattern) = in_a_directory().resolve_pattern(text.as_bytes()).unwrap();
            (
                location.letter(),
                location.path.to_string(),
                std::str::from_utf8(pattern).unwrap(),
            )
        };
        assert_eq!(split("*.*"), ('C', "\\GAMES\\ROGUE".into(), "*.*"));
        assert_eq!(split("\\*.EXE"), ('C', "\\".into(), "*.EXE"));
        assert_eq!(split("A:*.SAV"), ('A', "\\SAVES".into(), "*.SAV"));
        assert_eq!(split("A:\\X\\FILE.?"), ('A', "\\X".into(), "FILE.?"));
        assert_eq!(split("..\\HACK"), ('C', "\\GAMES".into(), "HACK"));
        assert_eq!(split("C:\\"), ('C', "\\".into(), ""));
        assert_eq!(
            in_a_directory().resolve_pattern(b"BAD*\\FILE").unwrap_err(),
            DosError::PathNotFound
        );
    }

    #[test]
    fn dos_starts_on_drive_c_or_on_the_first_drive_there_is() {
        let mut host = Host::default();
        assert_eq!(Directories::at_start(&host).current_drive, 2);
        host.mount('D', Box::new(MemoryDrive::new())).unwrap();
        assert_eq!(Directories::at_start(&host).current_drive, 3);
        host.mount('A', Box::new(MemoryDrive::new())).unwrap();
        assert_eq!(Directories::at_start(&host).current_drive, 0);
        host.mount('C', Box::new(MemoryDrive::new())).unwrap();
        assert_eq!(Directories::at_start(&host).current_drive, 2);
        assert!(Directories::at_start(&host).directory(2).is_root());
    }

    #[test]
    fn the_device_names_are_devices_wherever_they_appear() {
        assert_eq!(device(b"CON"), Some(Device::Console));
        assert_eq!(device(b"con"), Some(Device::Console));
        assert_eq!(device(b"NUL"), Some(Device::Null));
        assert_eq!(device(b"C:\\WORK\\NUL.TXT"), Some(Device::Null));
        assert_eq!(device(b"A:CON"), Some(Device::Console));
        assert_eq!(device(b"dir/prn.out"), Some(Device::Null));
        for name in ["AUX", "COM1", "COM4", "LPT1", "LPT3"] {
            assert_eq!(device(name.as_bytes()), Some(Device::Null), "{name}");
        }
    }

    #[test]
    fn names_that_only_look_like_devices_are_files() {
        for name in ["CONSOLE", "CON1", "NULL", "COM5", "LPT4", "COM", "XCON", ""] {
            assert_eq!(device(name.as_bytes()), None, "{name}");
        }
        // A directory named for a device does not make what is in it one.
        assert_eq!(device(b"CON\\FILE.TXT"), None);
    }

    #[test]
    fn a_path_is_read_from_memory_up_to_its_zero() {
        let mut mem = Memory::new();
        mem.load(0x12345, b"C:\\FILE.TXT\0junk");
        assert_eq!(read(&mem, 0x1234, 0x0005), b"C:\\FILE.TXT");
        assert_eq!(read(&mem, 0x1234, 0x0010), b"");
    }

    #[test]
    fn a_path_with_no_zero_is_cut_off() {
        let mut mem = Memory::new();
        mem.load(0x20000, &[b'A'; 300]);
        assert_eq!(read(&mem, 0x2000, 0).len(), 128);
    }
}
