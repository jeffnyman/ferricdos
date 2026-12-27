//! Drives and directories.
//!
//! DOS keeps a current drive, and a current directory for every
//! drive, and a path that does not say where it starts is counted
//! from those. The functions here read and change them, and make and
//! remove directories. They follow their descriptions in Ralf Brown's
//! Interrupt List:
//!
//! ```text
//! 0Eh  make a drive the current one
//! 19h  get the current drive
//! 36h  get the free space on a drive
//! 39h  make a directory
//! 3Ah  remove a directory
//! 3Bh  make a directory the current one of its drive
//! 47h  get the current directory of a drive
//! ```
//!
//! Drives are numbered two ways. Functions 0Eh and 19h count A as 0.
//! Functions 36h and 47h count A as 1 and take 0 to mean the current
//! drive.
//!
//! **Free space.** A drive here is not a disk and has no sectors or
//! clusters, only a size in bytes and a number of bytes free. Function
//! 36h reports those as a disk of 512-byte sectors, with clusters as
//! large as it takes for the count of them to fit in 16 bits. Past two
//! gigabytes the count stops at the most a program can be told.

use super::paths::{self, Directories};
use super::{Dos, search};
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::host::{DosError, Host};
use crate::memory::{Memory, physical_address};

/// The fewest drive letters DOS says it has. A real DOS answers with
/// its `LASTDRIVE` setting, which is E unless the person changed it.
const FEWEST_DRIVES: u8 = 5;

/// The size of the sectors a drive is described as having.
const SECTOR: u64 = 512;

/// The most sectors a cluster is described as having.
const LARGEST_CLUSTER: u64 = 64;

/// The room a program must leave for a current directory, which is
/// the longest one DOS allows, with the zero that ends it.
const LONGEST_DIRECTORY: usize = 64;

/// The drive a number means, where 0 is the current drive and 1 is A.
fn numbered(directories: &Directories, number: u8) -> u8 {
    match number {
        0 => directories.current_drive,
        _ => number - 1,
    }
}

/// Function 0Eh: makes the drive in `DL` the current one, if there is
/// such a drive, and returns in `AL` how many drive letters there are.
pub(super) fn select_drive(dos: &mut Dos, cpu: &mut Cpu, host: &Host) {
    let drive = cpu.regs.get8(Reg8::DL);
    let letters = host.letters();
    if drive < 26 && letters.contains(&paths::letter(drive)) {
        dos.directories.current_drive = drive;
    }
    let highest = letters.last().map_or(0, |letter| *letter as u8 - b'A' + 1);
    cpu.regs.set8(Reg8::AL, highest.max(FEWEST_DRIVES));
}

/// Function 19h: returns the current drive in `AL`.
pub(super) fn current_drive(dos: &Dos, cpu: &mut Cpu) {
    cpu.regs.set8(Reg8::AL, dos.directories.current_drive);
}

/// Function 36h: describes the drive in `DL`. Returns the sectors in a
/// cluster in `AX`, the clusters free in `BX`, the bytes in a sector
/// in `CX` and the clusters in all in `DX`. If there is no such drive,
/// `AX` is FFFFh.
pub(super) fn free_space(dos: &Dos, cpu: &mut Cpu, host: &mut Host) {
    let drive = numbered(&dos.directories, cpu.regs.get8(Reg8::DL));
    let Some(drive) = (drive < 26)
        .then(|| host.drive(paths::letter(drive)))
        .flatten()
    else {
        cpu.regs.set16(Reg16::AX, 0xFFFF);
        return;
    };
    let total = drive.total_bytes();
    let mut cluster = SECTOR;
    while total / cluster > 0xFFFF && cluster < SECTOR * LARGEST_CLUSTER {
        cluster *= 2;
    }
    let clusters = |bytes: u64| (bytes / cluster).min(0xFFFF) as u16;
    cpu.regs.set16(Reg16::AX, (cluster / SECTOR) as u16);
    cpu.regs.set16(Reg16::BX, clusters(drive.free_bytes()));
    cpu.regs.set16(Reg16::CX, SECTOR as u16);
    cpu.regs.set16(Reg16::DX, clusters(total));
}

/// The path at `DS:DX`, which must not be the name of a device.
fn directory_named(cpu: &Cpu, mem: &Memory) -> Result<Vec<u8>, DosError> {
    let text = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    if paths::device(&text).is_some() {
        return Err(DosError::AccessDenied);
    }
    Ok(text)
}

/// Function 39h: makes the directory named at `DS:DX`.
pub(super) fn make(dos: &Dos, cpu: &Cpu, mem: &Memory, host: &mut Host) -> Result<(), DosError> {
    let location = dos.directories.resolve(&directory_named(cpu, mem)?)?;
    host.drive(location.letter())
        .ok_or(DosError::PathNotFound)?
        .make_directory(&location.path)
}

/// Function 3Ah: removes the directory named at `DS:DX`, which must
/// be empty and must not be the current directory of its drive.
pub(super) fn remove(dos: &Dos, cpu: &Cpu, mem: &Memory, host: &mut Host) -> Result<(), DosError> {
    let location = dos.directories.resolve(&directory_named(cpu, mem)?)?;
    let drive = host
        .drive(location.letter())
        .ok_or(DosError::PathNotFound)?;
    if !location.path.is_root() && location.path == dos.directories.directory(location.drive) {
        return Err(DosError::RemoveCurrentDirectory);
    }
    drive.remove_directory(&location.path)
}

/// Function 3Bh: makes the directory named at `DS:DX` the current one
/// of its drive. The current drive does not change.
pub(super) fn change(
    dos: &mut Dos,
    cpu: &Cpu,
    mem: &Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let text = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    let location = dos
        .directories
        .resolve(&text)
        .map_err(|_| DosError::PathNotFound)?;
    let drive = host
        .drive(location.letter())
        .ok_or(DosError::PathNotFound)?;
    if !search::is_directory(drive, &location.path) {
        return Err(DosError::PathNotFound);
    }
    dos.directories.set_directory(location.drive, location.path);
    Ok(())
}

/// Function 47h: writes the current directory of the drive in `DL` to
/// the 64 bytes at `DS:SI`, as a path with no drive letter and no
/// slash at its start, ending in a zero.
pub(super) fn current(
    dos: &Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let drive = numbered(&dos.directories, cpu.regs.get8(Reg8::DL));
    if drive >= 26 || host.drive(paths::letter(drive)).is_none() {
        return Err(DosError::InvalidDrive);
    }
    let path = dos.directories.directory(drive).to_string();
    let mut text = path.trim_start_matches('\\').as_bytes().to_vec();
    text.truncate(LONGEST_DIRECTORY - 1);
    text.push(0);

    let segment = cpu.regs.seg(SegReg::DS);
    let buffer = cpu.regs.get16(Reg16::SI);
    for (place, byte) in text.iter().enumerate() {
        mem.write_u8(
            physical_address(segment, buffer.wrapping_add(place as u16)),
            *byte,
        );
    }
    // What a real DOS leaves in AX, which some programs have come to
    // expect.
    cpu.regs.set16(Reg16::AX, 0x0100);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dos::testing::Machine;
    use crate::host::MemoryDrive;

    const PATH_NOT_FOUND: u16 = 3;
    const ACCESS_DENIED: u16 = 5;

    impl Machine {
        /// Calls a function that takes a path at `DS:DX` and returns
        /// its error code, if it failed.
        fn with_path(&mut self, ax: u16, path: &str) -> Option<u16> {
            self.path(path);
            self.function(ax);
            self.error()
        }

        /// The current directory of a drive, as function 47h gives it.
        fn directory(&mut self, drive: u8) -> Result<String, u16> {
            self.poke(0x0300, &[0xEE; 70]);
            self.cpu.regs.set16(Reg16::SI, 0x0300);
            self.cpu.regs.set8(Reg8::DL, drive);
            self.function(0x4700);
            if let Some(code) = self.error() {
                return Err(code);
            }
            let bytes = self.peek(0x0300, 64);
            let end = bytes.iter().position(|byte| *byte == 0).unwrap();
            Ok(String::from_utf8(bytes[..end].to_vec()).unwrap())
        }

        /// Adds an empty drive.
        fn mount(&mut self, letter: char) {
            self.host
                .mount(letter, Box::new(MemoryDrive::new()))
                .unwrap();
        }
    }

    // --- Drives ---

    #[test]
    fn dos_starts_on_drive_c() {
        let mut machine = Machine::new();
        machine.function(0x1900);
        assert_eq!(machine.al(), 2);
    }

    #[test]
    fn the_current_drive_can_be_changed_to_one_that_is_there() {
        let mut machine = Machine::new();
        machine.mount('A');
        machine.call(0x0E, 0);
        machine.function(0x1900);
        assert_eq!(machine.al(), 0);
        // A path with no drive now means drive A.
        assert_eq!(machine.with_path(0x3D00, "README.TXT"), Some(2));
        assert_eq!(machine.with_path(0x3D00, "C:README.TXT"), None);
    }

    #[test]
    fn a_drive_that_is_not_there_does_not_become_the_current_one() {
        let mut machine = Machine::new();
        machine.call(0x0E, 1);
        machine.function(0x1900);
        assert_eq!(machine.al(), 2);
        machine.call(0x0E, 200);
        machine.function(0x1900);
        assert_eq!(machine.al(), 2);
    }

    #[test]
    fn selecting_a_drive_says_how_many_letters_there_are() {
        let mut machine = Machine::new();
        machine.call(0x0E, 2);
        assert_eq!(machine.al(), 5);
        machine.mount('H');
        machine.call(0x0E, 2);
        assert_eq!(machine.al(), 8);
    }

    #[test]
    fn a_drive_is_described_as_a_disk() {
        let mut machine = Machine::new();
        machine.call(0x36, 0);
        // The test drive is 32 MB: 65,536 sectors, one more than fits,
        // so clusters are two sectors.
        assert_eq!(machine.ax(), 2);
        assert_eq!(machine.cpu.regs.get16(Reg16::CX), 512);
        assert_eq!(machine.cpu.regs.get16(Reg16::DX), 0x8000);
        // Nearly all of it is free.
        let free = machine.cpu.regs.get16(Reg16::BX);
        assert!((0x7FF0..=0x8000).contains(&free), "{free:04X}");
    }

    #[test]
    fn a_small_drive_has_clusters_of_one_sector() {
        let mut machine = Machine::new();
        machine
            .host
            .mount('A', Box::new(MemoryDrive::with_capacity(1_474_560)))
            .unwrap();
        machine.call(0x36, 1);
        assert_eq!(machine.ax(), 1);
        assert_eq!(machine.cpu.regs.get16(Reg16::DX), 2880);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), 2880);
    }

    #[test]
    fn a_very_large_drive_is_described_as_the_largest_there_can_be() {
        let mut machine = Machine::new();
        machine
            .host
            .mount(
                'D',
                Box::new(MemoryDrive::with_capacity(u64::from(u32::MAX) * 4)),
            )
            .unwrap();
        machine.call(0x36, 4);
        assert_eq!(machine.ax(), 64);
        assert_eq!(machine.cpu.regs.get16(Reg16::DX), 0xFFFF);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), 0xFFFF);
    }

    #[test]
    fn asking_about_a_drive_that_is_not_there_says_so() {
        let mut machine = Machine::new();
        machine.call(0x36, 1);
        assert_eq!(machine.ax(), 0xFFFF);
        machine.call(0x36, 99);
        assert_eq!(machine.ax(), 0xFFFF);
    }

    // --- Directories ---

    #[test]
    fn every_drive_starts_at_its_root() {
        let mut machine = Machine::new();
        assert_eq!(machine.directory(0), Ok(String::new()));
        assert_eq!(machine.directory(3), Ok(String::new()));
        assert_eq!(machine.ax(), 0x0100);
    }

    #[test]
    fn the_current_directory_can_be_changed() {
        let mut machine = Machine::new();
        assert_eq!(machine.with_path(0x3B00, "GAMES"), None);
        assert_eq!(machine.directory(0), Ok("GAMES".into()));
        // A path with no slash at its start now counts from there.
        assert_eq!(machine.with_path(0x3D00, "ROGUE.EXE"), None);
        assert_eq!(machine.with_path(0x3D00, "README.TXT"), Some(2));
        assert_eq!(machine.with_path(0x3D00, "\\README.TXT"), None);
        assert_eq!(machine.with_path(0x3D00, "..\\README.TXT"), None);
    }

    #[test]
    fn changing_directory_counts_from_the_current_one() {
        let mut machine = Machine::new();
        machine.with_path(0x3900, "GAMES\\SAVES");
        machine.with_path(0x3B00, "games");
        assert_eq!(machine.with_path(0x3B00, "saves"), None);
        assert_eq!(machine.directory(0), Ok("GAMES\\SAVES".into()));
        assert_eq!(machine.with_path(0x3B00, ".."), None);
        assert_eq!(machine.directory(0), Ok("GAMES".into()));
        assert_eq!(machine.with_path(0x3B00, "\\"), None);
        assert_eq!(machine.directory(0), Ok(String::new()));
    }

    #[test]
    fn only_a_directory_can_be_the_current_one() {
        let mut machine = Machine::new();
        assert_eq!(machine.with_path(0x3B00, "NOWHERE"), Some(PATH_NOT_FOUND));
        assert_eq!(
            machine.with_path(0x3B00, "README.TXT"),
            Some(PATH_NOT_FOUND)
        );
        assert_eq!(machine.with_path(0x3B00, "BAD*NAME"), Some(PATH_NOT_FOUND));
        assert_eq!(machine.with_path(0x3B00, "D:\\"), Some(PATH_NOT_FOUND));
        assert_eq!(machine.with_path(0x3B00, ""), Some(PATH_NOT_FOUND));
        assert_eq!(machine.directory(0), Ok(String::new()));
    }

    #[test]
    fn each_drive_keeps_a_current_directory_of_its_own() {
        let mut machine = Machine::new();
        machine.mount('A');
        machine.with_path(0x3900, "A:\\SAVES");
        // Changing directory on A does not move the program off C.
        assert_eq!(machine.with_path(0x3B00, "A:\\SAVES"), None);
        machine.function(0x1900);
        assert_eq!(machine.al(), 2);
        assert_eq!(machine.directory(1), Ok("SAVES".into()));
        assert_eq!(machine.directory(3), Ok(String::new()));

        // A file named on A with no slash lands in A's directory.
        assert_eq!(machine.with_path(0x3C00, "A:ONE.SAV"), None);
        let path = crate::host::DosPath::parse("SAVES\\ONE.SAV").unwrap();
        assert!(machine.host.drive('A').unwrap().entry(&path).is_ok());
    }

    #[test]
    fn asking_for_the_directory_of_a_drive_that_is_not_there_fails() {
        let mut machine = Machine::new();
        assert_eq!(machine.directory(1), Err(0x0F));
        assert_eq!(machine.directory(77), Err(0x0F));
    }

    #[test]
    fn a_directory_is_made_and_removed() {
        let mut machine = Machine::new();
        assert_eq!(machine.with_path(0x3900, "WORK"), None);
        assert_eq!(machine.with_path(0x4300, "WORK"), None);
        assert_eq!(machine.cpu.regs.get16(Reg16::CX), 0x0010);

        assert_eq!(machine.with_path(0x3A00, "WORK"), None);
        assert_eq!(machine.with_path(0x4300, "WORK"), Some(2));
    }

    #[test]
    fn a_directory_cannot_be_made_where_something_is_or_nothing_leads() {
        let mut machine = Machine::new();
        assert_eq!(machine.with_path(0x3900, "GAMES"), Some(ACCESS_DENIED));
        assert_eq!(machine.with_path(0x3900, "README.TXT"), Some(ACCESS_DENIED));
        assert_eq!(machine.with_path(0x3900, "A\\B"), Some(PATH_NOT_FOUND));
        assert_eq!(machine.with_path(0x3900, "NUL"), Some(ACCESS_DENIED));
        assert_eq!(machine.with_path(0x3900, "D:\\WORK"), Some(PATH_NOT_FOUND));
    }

    #[test]
    fn a_directory_with_something_in_it_cannot_be_removed() {
        let mut machine = Machine::new();
        assert_eq!(machine.with_path(0x3A00, "GAMES"), Some(ACCESS_DENIED));
        assert_eq!(machine.with_path(0x3A00, "NOWHERE"), Some(PATH_NOT_FOUND));
        assert_eq!(
            machine.with_path(0x3A00, "README.TXT"),
            Some(PATH_NOT_FOUND)
        );
    }

    #[test]
    fn the_current_directory_cannot_be_removed() {
        let mut machine = Machine::new();
        machine.with_path(0x3900, "WORK");
        machine.with_path(0x3B00, "WORK");
        assert_eq!(machine.with_path(0x3A00, "\\WORK"), Some(0x10));
        assert_eq!(machine.with_path(0x3A00, "."), Some(0x10));
        machine.with_path(0x3B00, "\\");
        assert_eq!(machine.with_path(0x3A00, "WORK"), None);
    }

    #[test]
    fn the_root_cannot_be_removed() {
        let mut machine = Machine::new();
        assert!(machine.with_path(0x3A00, "\\").is_some());
    }

    #[test]
    fn a_program_starts_where_the_last_one_left_off() {
        let mut machine = Machine::new();
        machine.with_path(0x3B00, "GAMES");
        machine.function(0x4C00);
        assert_eq!(machine.dos.directories.directory(2).to_string(), "\\GAMES");
    }
}
