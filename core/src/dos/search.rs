//! Searching a directory.
//!
//! A program lists a directory with a pair of functions. The first
//! takes a path whose last name may have wildcards in it, such as
//! `C:\GAMES\*.EXE`, and finds the first file that fits. The second
//! finds the one after, and is called until it fails. What they find
//! is written into the disk transfer area, a buffer the program
//! chooses. All of this follows Ralf Brown's Interrupt List:
//!
//! ```text
//! 1Ah  set the disk transfer area
//! 2Fh  get the disk transfer area
//! 4Eh  find the first file that fits
//! 4Fh  find the next
//! ```
//!
//! **What is written.** The part of the area a program reads is the
//! same in every DOS:
//!
//! ```text
//! 15h  the attributes of what was found
//! 16h  its time, then its date, a word each
//! 1Ah  its size, in four bytes
//! 1Eh  its name, as NAME.EXT with a zero after
//! ```
//!
//! **Where the search is kept.** There is no function to end a
//! search. A program just stops calling. So DOS cannot keep a list of
//! searches in progress, because it would never know when to drop
//! one. Instead everything needed to carry on is in the first 21
//! bytes of the area itself, which belong to DOS, and a program that
//! wants to search inside a search copies the area aside and puts it
//! back after. That is how a program walks a whole tree.
//!
//! A real DOS writes those 21 bytes in a layout of its own that was
//! never documented and that changed between versions. This one keeps
//! the same idea with its own contents: the drive, the pattern, the
//! attributes asked for, how far through the directory the search has
//! got, and a number that stands for the directory. The number is the
//! one thing that does not fit in the area. A real DOS stores where on
//! the disk the directory starts. A drive here has no such place, so
//! DOS keeps a list of the directories that have been searched, and
//! the number is a place in that list. The list starts over with each
//! program.
//!
//! **Wildcards.** A name is eight characters and three, padded with
//! spaces. In a pattern, `?` fits any character in its place,
//! including the space past the end of a short name, and `*` stands
//! for `?` from there to the end of its part.
//!
//! **Attributes.** A plain file always fits. A hidden file, a system
//! file or a directory fits only if the search asked for that kind.
//! Read-only and archive make no difference either way.
//!
//! The volume label is the odd one. Asking for it and nothing else
//! finds only the label, and since no drive here has one, that finds
//! nothing. Asking for it along with hidden files, system files or
//! directories is an ordinary search that would also turn up the
//! label. Programs that want everything ask for all the bits at once,
//! so that case matters. Ralf Brown's list does not say where the
//! line is; I took it from how MS-DOS 4.0 behaves. "Nothing else"
//! leaves read-only and archive out of account, so 09h and 28h are
//! searches for the label too.
//!
//! **Devices.** Searching for `NUL` finds it, in any directory that
//! exists. Programs use that to ask whether a directory is there.

use super::Dos;
use super::paths;
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::host::{Attributes, DateTime, DosError, DosPath, Drive, Host};
use crate::memory::{Memory, physical_address};

// Where things are in the disk transfer area. The first five are
// this DOS's own.
const DTA_DRIVE: u16 = 0x00;
const DTA_PATTERN: u16 = 0x01;
const DTA_ASKED: u16 = 0x0C;
const DTA_PLACE: u16 = 0x0D;
const DTA_DIRECTORY: u16 = 0x0F;
const DTA_ATTRIBUTES: u16 = 0x15;
const DTA_TIME: u16 = 0x16;
const DTA_DATE: u16 = 0x18;
const DTA_SIZE: u16 = 0x1A;
const DTA_NAME: u16 = 0x1E;

/// The length of a name in the area: eight characters, a period,
/// three more and a zero.
const NAME_LENGTH: usize = 13;

/// The length of a pattern: a name's eight characters and three.
const PATTERN_LENGTH: usize = 11;

/// A place in a directory that means the search is over.
const FINISHED: u16 = 0xFFFF;

/// The attribute a device is found with.
const DEVICE: u8 = 0x40;

/// Where a program's disk transfer area is when it starts: in its
/// PSP, on top of its command line.
const DEFAULT_DTA: u16 = 0x0080;

/// What DOS keeps for searches.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Searches {
    /// The segment and offset of the disk transfer area.
    dta: (u16, u16),
    /// The directories that have been searched, each a drive and a
    /// path.
    directories: Vec<(u8, DosPath)>,
}

impl Searches {
    /// As things stand for a program that has just started.
    pub fn for_program(psp: u16) -> Searches {
        Searches {
            dta: (psp, DEFAULT_DTA),
            directories: Vec::new(),
        }
    }

    /// Where the disk transfer area is, as a segment and an offset.
    pub fn dta(&self) -> (u16, u16) {
        self.dta
    }

    /// Puts the disk transfer area where a program that has just
    /// started finds it, in its PSP.
    pub fn set_dta(&mut self, psp: u16) {
        self.dta = (psp, DEFAULT_DTA);
    }

    /// Puts the disk transfer area back where it was.
    pub fn restore_dta(&mut self, dta: (u16, u16)) {
        self.dta = dta;
    }

    /// The address of a byte of the disk transfer area.
    fn at(&self, offset: u16) -> u32 {
        physical_address(self.dta.0, self.dta.1.wrapping_add(offset))
    }

    /// The number that stands for a directory.
    fn number_of(&mut self, drive: u8, path: &DosPath) -> Option<u16> {
        let known = self
            .directories
            .iter()
            .position(|(known_drive, known)| *known_drive == drive && known == path);
        let place = known.unwrap_or_else(|| {
            self.directories.push((drive, path.clone()));
            self.directories.len() - 1
        });
        u16::try_from(place).ok()
    }
}

/// Something in a directory that a search can find.
struct Found {
    /// The name as it is written for a program.
    name: Vec<u8>,
    /// The name as it is matched: eight characters and three.
    padded: [u8; PATTERN_LENGTH],
    attributes: u8,
    size: u32,
    modified: DateTime,
}

/// Whether a path is a directory on a drive.
pub(super) fn is_directory(drive: &mut dyn Drive, path: &DosPath) -> bool {
    path.is_root() || drive.entry(path).is_ok_and(|entry| entry.is_directory())
}

/// Everything in a directory, in the order a search goes through it:
/// the two entries every directory but the root has for itself and
/// the one above, and then what the drive lists, by name.
fn contents(drive: &mut dyn Drive, directory: &DosPath) -> Result<Vec<Found>, DosError> {
    let mut found = Vec::new();
    if !directory.is_root() {
        let modified = drive.entry(directory)?.modified;
        for name in [&b"."[..], &b".."[..]] {
            let mut padded = [b' '; PATTERN_LENGTH];
            padded[..name.len()].copy_from_slice(name);
            found.push(Found {
                name: name.to_vec(),
                padded,
                attributes: Attributes::DIRECTORY.bits(),
                size: 0,
                modified,
            });
        }
    }
    let mut entries = drive.list(directory)?;
    entries.sort_by_key(|entry| entry.name.padded());
    found.extend(entries.into_iter().map(|entry| Found {
        name: entry.name.to_string().into_bytes(),
        padded: entry.name.padded(),
        attributes: entry.attributes.bits(),
        size: entry.size,
        modified: entry.modified,
    }));
    Ok(found)
}

/// Turns a pattern as a program writes it into eight characters and
/// three, with `*` spread out into `?`.
fn spread(pattern: &[u8]) -> [u8; PATTERN_LENGTH] {
    let (base, extension) = match pattern.iter().position(|byte| *byte == b'.') {
        Some(period) => (&pattern[..period], &pattern[period + 1..]),
        None => (pattern, &[][..]),
    };
    let mut spread = [b' '; PATTERN_LENGTH];
    let (base_field, extension_field) = spread.split_at_mut(8);
    for (field, text) in [(base_field, base), (extension_field, extension)] {
        for place in 0..field.len() {
            match text.get(place) {
                Some(b'*') => {
                    field[place..].fill(b'?');
                    break;
                }
                Some(character) => field[place] = character.to_ascii_uppercase(),
                None => break,
            }
        }
    }
    spread
}

/// Whether a name fits a pattern.
fn fits(pattern: &[u8; PATTERN_LENGTH], name: &[u8; PATTERN_LENGTH]) -> bool {
    pattern
        .iter()
        .zip(name)
        .all(|(wanted, character)| *wanted == b'?' || wanted == character)
}

/// Whether something with these attributes is found by a search that
/// asked for those.
fn wanted(attributes: u8, asked: u8) -> bool {
    let special = (Attributes::HIDDEN | Attributes::SYSTEM | Attributes::DIRECTORY).bits();
    !label_only(asked) && attributes & special & !asked == 0
}

/// Whether a search is for the volume label and nothing else: the
/// label's bit is the only one asked for, not counting the bits that
/// make no difference to a search.
fn label_only(asked: u8) -> bool {
    let ignored = (Attributes::READ_ONLY | Attributes::ARCHIVE).bits() | DEVICE;
    asked & !ignored == Attributes::VOLUME_LABEL.bits()
}

/// Writes what was found where a program reads it.
fn report(dos: &Dos, mem: &mut Memory, found: &Found) {
    let searches = &dos.searches;
    mem.write_u8(searches.at(DTA_ATTRIBUTES), found.attributes);
    mem.write_u16(searches.at(DTA_TIME), found.modified.dos_time());
    mem.write_u16(searches.at(DTA_DATE), found.modified.dos_date());
    mem.write_u16(searches.at(DTA_SIZE), found.size as u16);
    mem.write_u16(searches.at(DTA_SIZE + 2), (found.size >> 16) as u16);
    for place in 0..NAME_LENGTH {
        let character = found.name.get(place).copied().unwrap_or(0);
        mem.write_u8(searches.at(DTA_NAME + place as u16), character);
    }
    // The name always ends, whatever was in it.
    mem.write_u8(searches.at(DTA_NAME + NAME_LENGTH as u16 - 1), 0);
}

/// Function 1Ah: puts the disk transfer area at `DS:DX`.
pub(super) fn set_dta(dos: &mut Dos, cpu: &Cpu) {
    dos.searches.dta = (cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
}

/// Function 2Fh: returns where the disk transfer area is in `ES:BX`.
pub(super) fn get_dta(dos: &Dos, cpu: &mut Cpu) {
    cpu.regs.set_seg(SegReg::ES, dos.searches.dta.0);
    cpu.regs.set16(Reg16::BX, dos.searches.dta.1);
}

/// Function 4Eh: finds the first thing that fits the path at `DS:DX`
/// and the attributes in `CX`, and describes it in the disk transfer
/// area.
///
/// Fails with "path not found" if the directory to search is not
/// there, and with "no more files" if nothing in it fits.
pub(super) fn find_first(
    dos: &mut Dos,
    cpu: &Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let text = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    let asked = cpu.regs.get8(Reg8::CL);
    let (location, pattern) = dos
        .directories
        .resolve_pattern(&text)
        .map_err(|_| DosError::PathNotFound)?;
    let drive = host
        .drive(location.letter())
        .ok_or(DosError::PathNotFound)?;
    if !is_directory(drive, &location.path) {
        return Err(DosError::PathNotFound);
    }

    let searches = &dos.searches;
    // A search that asks for the volume label, alone or with anything
    // else, does not find devices.
    let finds_devices = asked & Attributes::VOLUME_LABEL.bits() == 0;
    if finds_devices && paths::device(pattern).is_some() {
        // A device is found once, and there is nothing after it.
        mem.write_u16(searches.at(DTA_PLACE), FINISHED);
        let name = pattern
            .split(|byte| *byte == b'.')
            .next()
            .unwrap_or(pattern);
        let found = Found {
            name: name.to_ascii_uppercase(),
            padded: [b' '; PATTERN_LENGTH],
            attributes: DEVICE,
            size: 0,
            modified: dos.clock.now(mem),
        };
        report(dos, mem, &found);
        return Ok(());
    }
    if pattern.is_empty() {
        return Err(DosError::NoMoreFiles);
    }

    let number = dos
        .searches
        .number_of(location.drive, &location.path)
        .ok_or(DosError::NoMoreFiles)?;
    let searches = &dos.searches;
    mem.write_u8(searches.at(DTA_DRIVE), location.drive + 1);
    for (place, character) in spread(pattern).into_iter().enumerate() {
        mem.write_u8(searches.at(DTA_PATTERN + place as u16), character);
    }
    mem.write_u8(searches.at(DTA_ASKED), asked);
    mem.write_u16(searches.at(DTA_PLACE), 0);
    mem.write_u16(searches.at(DTA_DIRECTORY), number);
    find_next(dos, mem, host)
}

/// Function 4Fh: finds the next thing that fits the search whose
/// state is in the disk transfer area, and describes it there.
pub(super) fn find_next(dos: &mut Dos, mem: &mut Memory, host: &mut Host) -> Result<(), DosError> {
    let searches = &dos.searches;
    let place = mem.read_u16(searches.at(DTA_PLACE));
    let number = mem.read_u16(searches.at(DTA_DIRECTORY));
    let drive_number = mem.read_u8(searches.at(DTA_DRIVE)).wrapping_sub(1);
    let asked = mem.read_u8(searches.at(DTA_ASKED));
    let mut pattern = [0; PATTERN_LENGTH];
    for (offset, character) in pattern.iter_mut().enumerate() {
        *character = mem.read_u8(searches.at(DTA_PATTERN + offset as u16));
    }

    // An area that no search was started in has nothing to find.
    let directory = searches
        .directories
        .get(usize::from(number))
        .filter(|(drive, _)| *drive == drive_number && place != FINISHED)
        .map(|(_, path)| path.clone())
        .ok_or(DosError::NoMoreFiles)?;
    let drive = host
        .drive(paths::letter(drive_number))
        .ok_or(DosError::NoMoreFiles)?;
    // A directory that has gone since the search began has nothing
    // more in it.
    let contents = contents(drive, &directory).map_err(|_| DosError::NoMoreFiles)?;

    let next = contents
        .iter()
        .enumerate()
        .skip(usize::from(place))
        .find(|(_, found)| fits(&pattern, &found.padded) && wanted(found.attributes, asked));
    let Some((at, found)) = next else {
        mem.write_u16(dos.searches.at(DTA_PLACE), FINISHED);
        return Err(DosError::NoMoreFiles);
    };
    let after = u16::try_from(at + 1).unwrap_or(FINISHED);
    mem.write_u16(dos.searches.at(DTA_PLACE), after);
    report(dos, mem, found);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dos::testing::Machine;
    use crate::host::{Access, MemoryDrive};

    const PATH_NOT_FOUND: u16 = 3;
    const NO_MORE_FILES: u16 = 0x12;

    /// Where the tests put the disk transfer area.
    const AREA: u16 = 0x0400;

    /// A machine whose drive C also has a directory of saved games, a
    /// hidden file, and a file with no extension.
    fn machine() -> Machine {
        let mut machine = Machine::new();
        let drive = machine.host.drive('C').unwrap();
        for (path, contents) in [
            ("GAMES\\SAVES\\ONE.SAV", &b"1"[..]),
            ("GAMES\\SAVES\\TWO.SAV", b"22"),
            ("GAMES\\HACK.EXE", b"MZ hack"),
            ("GAMES\\NOTES", b"notes"),
            ("AUTOEXEC.BAT", b"@echo off"),
        ] {
            let path = DosPath::parse(path).unwrap();
            if let Some(parent) = path.parent() {
                let _ = drive.make_directory(&parent);
            }
            let file = drive.create(&path, Attributes::ARCHIVE).unwrap();
            drive.write(file, contents).unwrap();
            drive.close(file);
        }
        let hidden = DosPath::parse("IO.SYS").unwrap();
        let file = drive
            .create(&hidden, Attributes::HIDDEN | Attributes::SYSTEM)
            .unwrap();
        drive.close(file);

        machine.cpu.regs.set16(Reg16::DX, AREA);
        machine.function(0x1A00);
        machine
    }

    impl Machine {
        /// Starts a search and returns the first name, or the error.
        fn find_first(&mut self, path: &str, attributes: u16) -> Result<String, u16> {
            self.path(path);
            self.cpu.regs.set16(Reg16::CX, attributes);
            self.function(0x4E00);
            self.found()
        }

        fn find_next(&mut self) -> Result<String, u16> {
            self.function(0x4F00);
            self.found()
        }

        /// The name the last search function found.
        fn found(&self) -> Result<String, u16> {
            if let Some(code) = self.error() {
                return Err(code);
            }
            let name = self.peek(AREA + DTA_NAME, 13);
            let end = name.iter().position(|byte| *byte == 0).unwrap();
            Ok(String::from_utf8(name[..end].to_vec()).unwrap())
        }

        /// Every name a search finds.
        fn find_all(&mut self, path: &str, attributes: u16) -> Vec<String> {
            let mut names = Vec::new();
            let mut found = self.find_first(path, attributes);
            while let Ok(name) = found {
                names.push(name);
                found = self.find_next();
            }
            assert_eq!(found, Err(NO_MORE_FILES));
            names
        }
    }

    // --- The disk transfer area ---

    #[test]
    fn a_program_starts_with_its_area_in_its_psp() {
        let mut machine = Machine::new();
        machine.function(0x2F00);
        assert_eq!(machine.cpu.regs.seg(SegReg::ES), machine.psp);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), 0x0080);
    }

    #[test]
    fn the_area_can_be_moved() {
        let mut machine = Machine::new();
        machine.cpu.regs.set_seg(SegReg::DS, 0x1234);
        machine.cpu.regs.set16(Reg16::DX, 0x5678);
        machine.function(0x1A00);
        machine.function(0x2F00);
        assert_eq!(machine.cpu.regs.seg(SegReg::ES), 0x1234);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), 0x5678);
    }

    #[test]
    fn a_search_writes_to_wherever_the_area_is() {
        let mut machine = Machine::new();
        // With the area left in the PSP, the name lands at 9Eh.
        machine.path("README.TXT");
        machine.cpu.regs.set16(Reg16::CX, 0);
        machine.function(0x4E00);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.peek(0x9E, 11), b"README.TXT\0");
    }

    // --- Patterns ---

    #[test]
    fn a_pattern_is_spread_into_eight_and_three() {
        assert_eq!(&spread(b"*.*"), b"???????????");
        assert_eq!(&spread(b"*.exe"), b"????????EXE");
        assert_eq!(&spread(b"rogue.*"), b"ROGUE   ???");
        assert_eq!(&spread(b"R*.E*"), b"R???????E??");
        assert_eq!(&spread(b"FILE?.TXT"), b"FILE?   TXT");
        assert_eq!(&spread(b"*"), b"????????   ");
        assert_eq!(&spread(b"NOTES"), b"NOTES      ");
        assert_eq!(&spread(b"NOTES."), b"NOTES      ");
        assert_eq!(&spread(b"LONGFILENAME.TEXT"), b"LONGFILETEX");
        // What follows a star in its part is not looked at.
        assert_eq!(&spread(b"A*B.C*D"), b"A???????C??");
    }

    #[test]
    fn a_question_mark_fits_any_character_and_the_end_of_a_short_name() {
        let name = |text: &str| crate::host::DosName::parse(text).unwrap().padded();
        assert!(fits(&spread(b"ROGUE.EXE"), &name("ROGUE.EXE")));
        assert!(!fits(&spread(b"ROGUE.EXE"), &name("ROGUE.COM")));
        assert!(fits(&spread(b"R?GUE.EXE"), &name("ROGUE.EXE")));
        assert!(fits(&spread(b"ROGUE???.EXE"), &name("ROGUE.EXE")));
        assert!(!fits(&spread(b"ROG.EXE"), &name("ROGUE.EXE")));
        assert!(fits(&spread(b"*.*"), &name("NOTES")));
        assert!(fits(&spread(b"*"), &name("NOTES")));
        assert!(!fits(&spread(b"*"), &name("ROGUE.EXE")));
    }

    // --- Searching ---

    #[test]
    fn a_search_goes_through_a_directory_by_name() {
        let mut machine = machine();
        assert_eq!(
            machine.find_all("*.*", 0),
            ["AUTOEXEC.BAT", "README.TXT", "TEST.COM"]
        );
    }

    #[test]
    fn a_search_describes_what_it_finds() {
        let mut machine = machine();
        assert_eq!(machine.find_first("readme.txt", 0), Ok("README.TXT".into()));
        assert_eq!(machine.peek(AREA + DTA_ATTRIBUTES, 1), [0x20]);
        // Twelve bytes long, and dated the first day of 1980.
        assert_eq!(machine.peek(AREA + DTA_SIZE, 4), [12, 0, 0, 0]);
        assert_eq!(machine.peek(AREA + DTA_TIME, 2), [0x00, 0x00]);
        assert_eq!(machine.peek(AREA + DTA_DATE, 2), [0x21, 0x00]);
        assert_eq!(machine.find_next(), Err(NO_MORE_FILES));
    }

    #[test]
    fn a_search_finds_only_what_fits_the_pattern() {
        let mut machine = machine();
        assert_eq!(machine.find_all("*.TXT", 0), ["README.TXT"]);
        assert_eq!(machine.find_all("????.COM", 0), ["TEST.COM"]);
        assert_eq!(
            machine.find_all("GAMES\\*.EXE", 0),
            ["HACK.EXE", "ROGUE.EXE"]
        );
        assert_eq!(machine.find_all("C:\\GAMES\\*.", 0), ["NOTES"]);
        assert_eq!(
            machine.find_all("games/saves/*.sav", 0),
            ["ONE.SAV", "TWO.SAV"]
        );
    }

    #[test]
    fn a_search_that_finds_nothing_says_there_are_no_more_files() {
        let mut machine = machine();
        assert_eq!(machine.find_first("*.DOC", 0), Err(NO_MORE_FILES));
        assert_eq!(machine.find_first("MISSING.TXT", 0), Err(NO_MORE_FILES));
        assert_eq!(machine.find_first("C:\\", 0), Err(NO_MORE_FILES));
        // And carrying on after the end is still the end.
        assert_eq!(machine.find_next(), Err(NO_MORE_FILES));
    }

    #[test]
    fn a_search_of_a_directory_that_is_not_there_says_so() {
        let mut machine = machine();
        assert_eq!(machine.find_first("NOWHERE\\*.*", 0), Err(PATH_NOT_FOUND));
        assert_eq!(
            machine.find_first("README.TXT\\*.*", 0),
            Err(PATH_NOT_FOUND)
        );
        assert_eq!(machine.find_first("D:\\*.*", 0), Err(PATH_NOT_FOUND));
        assert_eq!(machine.find_first("BAD*\\*.*", 0), Err(PATH_NOT_FOUND));
    }

    #[test]
    fn directories_are_found_only_when_asked_for() {
        let mut machine = machine();
        assert_eq!(
            machine.find_all("*.*", 0x10),
            ["AUTOEXEC.BAT", "GAMES", "README.TXT", "TEST.COM"]
        );
        assert_eq!(machine.find_first("GAMES", 0), Err(NO_MORE_FILES));
        assert_eq!(machine.find_first("GAMES", 0x10), Ok("GAMES".into()));
        assert_eq!(machine.peek(AREA + DTA_ATTRIBUTES, 1), [0x10]);
    }

    #[test]
    fn hidden_and_system_files_are_found_only_when_asked_for() {
        let mut machine = machine();
        assert_eq!(machine.find_first("IO.SYS", 0), Err(NO_MORE_FILES));
        // Asking for one of the two kinds is not enough for a file
        // that is both.
        assert_eq!(machine.find_first("IO.SYS", 0x02), Err(NO_MORE_FILES));
        assert_eq!(machine.find_first("IO.SYS", 0x06), Ok("IO.SYS".into()));
        assert_eq!(machine.find_all("*.*", 0x16).len(), 5);
    }

    #[test]
    fn asking_for_read_only_or_archived_files_changes_nothing() {
        let mut machine = machine();
        assert_eq!(machine.find_all("*.*", 0x21).len(), 3);
    }

    #[test]
    fn asking_for_the_volume_label_finds_nothing() {
        let mut machine = machine();
        assert_eq!(machine.find_first("*.*", 0x08), Err(NO_MORE_FILES));
        // Read-only and archive do not make it any other search.
        for asked in [0x09, 0x28, 0x29] {
            assert_eq!(machine.find_first("*.*", asked), Err(NO_MORE_FILES));
        }
    }

    #[test]
    fn asking_for_the_label_and_more_is_an_ordinary_search() {
        let mut machine = machine();
        // Everything at once, as a program that wants it all asks.
        for asked in [0x3F, 0xFF, 0x1E] {
            assert_eq!(
                machine.find_all("GAMES\\*.*", asked),
                machine.find_all("GAMES\\*.*", 0x16),
                "asked {asked:02X}"
            );
        }
        // With directories and not hidden or system files.
        assert_eq!(
            machine.find_all("GAMES\\*.*", 0x18),
            machine.find_all("GAMES\\*.*", 0x10)
        );
        // With hidden and system files and not directories.
        assert_eq!(
            machine.find_all("GAMES\\*.*", 0x0E),
            machine.find_all("GAMES\\*.*", 0x06)
        );
    }

    #[test]
    fn a_search_that_asks_for_the_label_does_not_find_a_device() {
        let mut machine = machine();
        assert_eq!(machine.find_first("NUL", 0x00), Ok("NUL".to_string()));
        assert_eq!(machine.find_first("NUL", 0x3F), Err(NO_MORE_FILES));
        assert_eq!(machine.find_first("NUL", 0x08), Err(NO_MORE_FILES));
    }

    #[test]
    fn a_directory_below_the_root_lists_itself_and_the_one_above() {
        let mut machine = machine();
        assert_eq!(
            machine.find_all("GAMES\\*.*", 0x10),
            [".", "..", "HACK.EXE", "NOTES", "ROGUE.EXE", "SAVES"]
        );
        // They are directories, so a search for files skips them.
        assert_eq!(
            machine.find_all("GAMES\\*.*", 0),
            ["HACK.EXE", "NOTES", "ROGUE.EXE"]
        );
    }

    #[test]
    fn a_search_counts_from_the_current_directory() {
        let mut machine = machine();
        machine.path("GAMES");
        machine.function(0x3B00);
        assert_eq!(machine.find_all("*.EXE", 0), ["HACK.EXE", "ROGUE.EXE"]);
        assert_eq!(machine.find_all("SAVES\\*.*", 0), ["ONE.SAV", "TWO.SAV"]);
        assert_eq!(machine.find_all("..\\*.TXT", 0), ["README.TXT"]);
    }

    #[test]
    fn a_search_can_be_set_aside_and_picked_up_again() {
        let mut machine = machine();
        // The way a program walks a tree: start on the root, and at
        // the first directory copy the area aside and search inside.
        assert_eq!(machine.find_first("*.*", 0x10), Ok("AUTOEXEC.BAT".into()));
        assert_eq!(machine.find_next(), Ok("GAMES".into()));
        let aside = machine.peek(AREA, 43);

        assert_eq!(
            machine.find_all("GAMES\\SAVES\\*.SAV", 0),
            ["ONE.SAV", "TWO.SAV"]
        );

        machine.poke(AREA, &aside);
        assert_eq!(machine.find_next(), Ok("README.TXT".into()));
        assert_eq!(machine.find_next(), Ok("TEST.COM".into()));
        assert_eq!(machine.find_next(), Err(NO_MORE_FILES));
    }

    #[test]
    fn searching_the_same_directory_again_does_not_grow_the_list() {
        let mut machine = machine();
        for _ in 0..10 {
            machine.find_all("*.*", 0);
            machine.find_all("GAMES\\*.*", 0);
        }
        assert_eq!(machine.dos.searches.directories.len(), 2);
    }

    #[test]
    fn an_area_no_search_was_started_in_finds_nothing() {
        let mut machine = machine();
        machine.poke(AREA, &[0; 43]);
        assert_eq!(machine.find_next(), Err(NO_MORE_FILES));
        machine.poke(AREA, &[0xFF; 43]);
        assert_eq!(machine.find_next(), Err(NO_MORE_FILES));
    }

    #[test]
    fn a_search_whose_directory_has_gone_finds_nothing_more() {
        let mut machine = machine();
        assert_eq!(
            machine.find_first("GAMES\\SAVES\\*.*", 0),
            Ok("ONE.SAV".into())
        );
        let drive = machine.host.drive('C').unwrap();
        for path in ["GAMES\\SAVES\\ONE.SAV", "GAMES\\SAVES\\TWO.SAV"] {
            drive.delete(&DosPath::parse(path).unwrap()).unwrap();
        }
        drive
            .remove_directory(&DosPath::parse("GAMES\\SAVES").unwrap())
            .unwrap();
        assert_eq!(machine.find_next(), Err(NO_MORE_FILES));
    }

    #[test]
    fn a_new_program_starts_with_no_searches() {
        let mut machine = machine();
        machine.find_all("*.*", 0);
        machine.function(0x4C00);
        machine
            .dos
            .run_program(&mut machine.host, "C:\\TEST.COM", "")
            .unwrap();
        machine.dos.run(
            crate::dos::Service::Idle,
            &mut machine.cpu,
            &mut machine.mem,
            &mut machine.ports,
            &mut machine.host,
        );
        assert!(machine.dos.searches.directories.is_empty());
    }

    // --- Devices ---

    #[test]
    fn a_device_is_found_in_any_directory_that_is_there() {
        let mut machine = machine();
        assert_eq!(machine.find_first("NUL", 0), Ok("NUL".into()));
        assert_eq!(machine.peek(AREA + DTA_ATTRIBUTES, 1), [0x40]);
        assert_eq!(machine.find_next(), Err(NO_MORE_FILES));

        assert_eq!(
            machine.find_first("C:\\GAMES\\nul.txt", 0),
            Ok("NUL".into())
        );
        assert_eq!(machine.find_first("GAMES\\SAVES\\CON", 0), Ok("CON".into()));
        assert_eq!(
            machine.find_first("C:\\NOWHERE\\NUL", 0),
            Err(PATH_NOT_FOUND)
        );
    }

    // --- Other drives ---

    #[test]
    fn a_search_can_be_on_another_drive() {
        let mut machine = machine();
        let mut floppy = MemoryDrive::new();
        floppy.insert("SAVE.DAT", b"saved").unwrap();
        machine.host.mount('A', Box::new(floppy)).unwrap();
        assert_eq!(machine.find_all("A:*.*", 0), ["SAVE.DAT"]);
        assert_eq!(machine.find_all("A:\\*.DAT", 0), ["SAVE.DAT"]);
        // The drive on C was not touched by any of that.
        let path = DosPath::parse("README.TXT").unwrap();
        let drive = machine.host.drive('C').unwrap();
        let file = drive.open(&path, Access::Read).unwrap();
        drive.close(file);
    }
}
