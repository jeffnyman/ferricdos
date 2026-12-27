//! Files, and the handles a program holds them by.
//!
//! From DOS 2 on, a program works with a file through a handle: a
//! small number DOS gives it when the file is opened, to be handed
//! back with every request after. The functions here are the ones
//! that take or give a handle, plus the few that work on a file by
//! name. They are built from their descriptions in Ralf Brown's
//! Interrupt List:
//!
//! ```text
//! 3Ch  create a file, or empty one that is there
//! 3Dh  open a file
//! 3Eh  close a handle
//! 3Fh  read from a handle
//! 40h  write to a handle
//! 41h  delete a file
//! 42h  move a handle's position
//! 43h  get or set a file's attributes
//! 44h  ask about the device or file behind a handle
//! 45h  make a second handle for the same open file
//! 46h  make a particular handle stand for the same open file
//! 56h  rename a file
//! 57h  get or set the date and time on an open file
//! 5Bh  create a file, only if it is not there
//! ```
//!
//! **Two tables.** A handle is not an open file. It is a place in the
//! program's own table of 20 bytes in its PSP, and the byte there is
//! the number of an entry in a second table, which DOS keeps, of files
//! that are open. Two handles can hold the same number, and then they
//! share one open file with one position. That is what duplicating a
//! handle does. The open file is closed when the last handle on it is.
//!
//! The program's table lives in the program's memory, where a program
//! can read it, and a program that wants more than 20 handles is
//! allowed to make a bigger table and point its PSP at that. So the
//! table is found through the PSP every time. DOS's own table is kept
//! on the Rust side, since what it holds is the drives' own names for
//! their open files.
//!
//! **The standard handles.** A program starts with five handles
//! already open: 0, 1 and 2 on the console for input, output and
//! errors, 3 on the serial port and 4 on the printer. The last two
//! have nothing attached here and behave as the null device does.
//!
//! **Devices.** Opening `CON` or `NUL` by name gives a handle on the
//! device. Reading the console through a handle reads a line of
//! typing, as described in [`console`](super::console).
//!
//! **The time on a file.** A file that has been created or written is
//! given the date and time when it is closed, by DOS's own clock, so
//! that what a program sees does not depend on the host's. A program
//! that sets the time on a file itself has the last word.
//!
//! Left out for now: file sharing and locking, and the "raw" mode a
//! device can be switched into.

use super::paths::{self, Device};
use super::{Dos, console, program};
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::host::{Access, Attributes, DateTime, DosError, FileId, Host, SeekFrom};
use crate::io::Ports;
use crate::memory::{Memory, physical_address};

/// What a place in a program's handle table holds when the handle is
/// not in use.
const UNUSED: u8 = 0xFF;

/// The most files DOS can have open at once: every number a byte of a
/// handle table can hold, less the one that means "not in use".
const MOST_OPEN: usize = 255;

/// What function 44h says about the console: a device, that is both
/// where typing comes from and where printing goes, with more to be
/// read.
const CONSOLE_INFO: u16 = 0x80D3;

/// What it says about the null device.
const NULL_INFO: u16 = 0x8084;

/// For a file, the bit that says nothing has been written through
/// this handle.
const FILE_NOT_WRITTEN: u16 = 0x0040;

/// What an open file really is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Console,
    Null,
    /// A file on a drive, by the drive's own name for it.
    File {
        drive: u8,
        id: FileId,
    },
}

/// One entry in DOS's table of open files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpenFile {
    target: Target,
    /// How many handles stand for this entry.
    handles: u16,
    /// Whether anything has been written through it.
    written: bool,
    /// Whether the file is to be given the time when it is closed.
    /// That is so once it has been created or written, unless the
    /// program then set its time itself.
    stamp: bool,
}

/// DOS's table of open files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Files {
    open: Vec<Option<OpenFile>>,
}

impl Files {
    /// Adds an open file with one handle on it and returns its number.
    fn add(&mut self, target: Target) -> Result<u8, DosError> {
        let entry = Some(OpenFile {
            target,
            handles: 1,
            written: false,
            stamp: false,
        });
        if let Some(free) = self.open.iter().position(Option::is_none) {
            self.open[free] = entry;
            return Ok(free as u8);
        }
        if self.open.len() == MOST_OPEN {
            return Err(DosError::TooManyOpenFiles);
        }
        self.open.push(entry);
        Ok((self.open.len() - 1) as u8)
    }

    fn has_room(&self) -> bool {
        self.open.len() < MOST_OPEN || self.open.iter().any(Option::is_none)
    }

    fn get(&mut self, number: u8) -> Option<&mut OpenFile> {
        self.open.get_mut(usize::from(number))?.as_mut()
    }

    /// Takes one handle off an open file, and closes it if that was
    /// the last. A file that was changed is given the time `now`.
    fn release(&mut self, host: &mut Host, number: u8, now: Option<DateTime>) {
        let Some(slot) = self.open.get_mut(usize::from(number)) else {
            return;
        };
        let Some(file) = slot else {
            return;
        };
        file.handles = file.handles.saturating_sub(1);
        if file.handles == 0 {
            close_file(host, file, now);
            *slot = None;
        }
    }

    /// Closes every open file, whatever handles are on it.
    pub fn close_all(&mut self, host: &mut Host, now: Option<DateTime>) {
        for file in self.open.drain(..).flatten() {
            close_file(host, &file, now);
        }
    }

    /// Opens the five handles a program starts with.
    pub fn open_standard(&mut self, mem: &mut Memory, psp: u16) {
        let table = HandleTable::of(mem, psp);
        for (handle, target) in [(0, Target::Console), (3, Target::Null), (4, Target::Null)] {
            if let Ok(number) = self.add(target) {
                table.set(mem, handle, number);
            }
        }
        // Handles 1 and 2 are the console too: the same open file as
        // handle 0.
        if let Some(number) = table.get(mem, 0) {
            for handle in [1, 2] {
                table.set(mem, handle, number);
                if let Some(file) = self.get(number) {
                    file.handles += 1;
                }
            }
        }
    }

    /// Gives a program that is starting the handles of the one that
    /// started it. Each stands for the same open file as the handle it
    /// was copied from, so the two programs share a position in it.
    pub fn inherit(&mut self, mem: &mut Memory, parent: u16, child: u16) {
        let from = HandleTable::of(mem, parent);
        let to = HandleTable::of(mem, child);
        for handle in 0..to.count {
            let Some(number) = from.get(mem, handle) else {
                continue;
            };
            if let Some(file) = self.get(number) {
                file.handles += 1;
                to.set(mem, handle, number);
            }
        }
    }

    /// Closes every handle a program has.
    pub fn close_handles(
        &mut self,
        mem: &mut Memory,
        host: &mut Host,
        psp: u16,
        now: Option<DateTime>,
    ) {
        let table = HandleTable::of(mem, psp);
        for handle in 0..table.count {
            if let Some(number) = table.get(mem, handle) {
                self.release(host, number, now);
                table.set(mem, handle, UNUSED);
            }
        }
    }
}

/// Tells a drive that a file is no longer open, first giving the file
/// the time if it was changed.
///
/// A drive that will not take the time, because it cannot be written
/// to, is left as it is. The file is closed either way.
fn close_file(host: &mut Host, file: &OpenFile, now: Option<DateTime>) {
    if let Target::File { drive, id } = file.target
        && let Some(drive) = host.drive(paths::letter(drive))
    {
        if let Some(now) = now
            && file.stamp
        {
            // The time on a file has no hundredths of a second.
            let now = DateTime {
                hundredths: 0,
                ..now
            };
            let _ = drive.set_modified(id, now);
        }
        drive.close(id);
    }
}

/// A program's table of handles, wherever its PSP says the table is.
#[derive(Debug, Clone, Copy)]
struct HandleTable {
    segment: u16,
    offset: u16,
    count: u16,
}

impl HandleTable {
    fn of(mem: &Memory, psp: u16) -> HandleTable {
        HandleTable {
            count: mem.read_u16(physical_address(psp, program::PSP_HANDLE_COUNT)),
            offset: mem.read_u16(physical_address(psp, program::PSP_HANDLE_TABLE)),
            segment: mem.read_u16(physical_address(psp, program::PSP_HANDLE_TABLE + 2)),
        }
    }

    fn address(&self, handle: u16) -> u32 {
        physical_address(self.segment, self.offset.wrapping_add(handle))
    }

    /// The number of the open file a handle stands for.
    fn get(&self, mem: &Memory, handle: u16) -> Option<u8> {
        if handle >= self.count {
            return None;
        }
        let number = mem.read_u8(self.address(handle));
        (number != UNUSED).then_some(number)
    }

    fn set(&self, mem: &mut Memory, handle: u16, number: u8) {
        if handle < self.count {
            mem.write_u8(self.address(handle), number);
        }
    }

    /// The lowest handle not in use.
    fn free(&self, mem: &Memory) -> Result<u16, DosError> {
        (0..self.count)
            .find(|&handle| mem.read_u8(self.address(handle)) == UNUSED)
            .ok_or(DosError::TooManyOpenFiles)
    }
}

/// The running program's handle table.
fn handles(dos: &Dos, mem: &Memory) -> Result<HandleTable, DosError> {
    let psp = dos.current_psp.ok_or(DosError::InvalidHandle)?;
    Ok(HandleTable::of(mem, psp))
}

/// The open file behind the handle in `BX`, and its number.
fn open_file(dos: &mut Dos, cpu: &Cpu, mem: &Memory) -> Result<(u8, OpenFile), DosError> {
    let table = handles(dos, mem)?;
    let number = table
        .get(mem, cpu.regs.get16(Reg16::BX))
        .ok_or(DosError::InvalidHandle)?;
    let file = dos.files.get(number).ok_or(DosError::InvalidHandle)?;
    Ok((number, *file))
}

/// How a file is to be opened.
enum How {
    Open(Access),
    /// Create it, emptying a file that is already there.
    Create(Attributes),
    /// Create it, and fail if it is already there.
    CreateNew(Attributes),
}

/// Opens the file or device named at `DS:DX` and returns a new handle
/// on it in `AX`.
fn open(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    host: &mut Host,
    how: How,
) -> Result<(), DosError> {
    // Make sure there is a handle to give before touching the drive,
    // so that a file is not created and then left with no way to
    // reach it.
    let table = handles(dos, mem)?;
    let handle = table.free(mem)?;
    if !dos.files.has_room() {
        return Err(DosError::TooManyOpenFiles);
    }
    let creating = !matches!(how, How::Open(_));

    let text = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    let target = match paths::device(&text) {
        Some(Device::Console) => Target::Console,
        Some(Device::Null) => Target::Null,
        None => {
            let location = dos.directories.resolve(&text)?;
            let drive = host
                .drive(location.letter())
                .ok_or(DosError::PathNotFound)?;
            let id = match how {
                How::Open(access) => drive.open(&location.path, access)?,
                How::Create(attributes) => drive.create(&location.path, attributes)?,
                How::CreateNew(attributes) => {
                    if drive.entry(&location.path).is_ok() {
                        return Err(DosError::FileExists);
                    }
                    drive.create(&location.path, attributes)?
                }
            };
            Target::File {
                drive: location.drive,
                id,
            }
        }
    };

    let number = dos.files.add(target)?;
    if let Some(file) = dos.files.get(number) {
        file.stamp = creating;
    }
    table.set(mem, handle, number);
    cpu.regs.set16(Reg16::AX, handle);
    Ok(())
}

/// The attributes in `CX` that a file can be created with.
fn attributes_asked(cpu: &Cpu) -> Attributes {
    Attributes::from_bits_truncate(cpu.regs.get8(Reg8::CL))
}

/// Function 3Ch: creates the file named at `DS:DX` with the attributes
/// in `CX`, or empties it if it is there, and returns a handle in
/// `AX`.
pub(super) fn create(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let how = How::Create(attributes_asked(cpu));
    open(dos, cpu, mem, host, how)
}

/// Function 5Bh: the same, but fails if the file is there.
pub(super) fn create_new(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let how = How::CreateNew(attributes_asked(cpu));
    open(dos, cpu, mem, host, how)
}

/// Function 3Dh: opens the file named at `DS:DX` and returns a handle
/// in `AX`. The low three bits of `AL` say what for: 0 to read, 1 to
/// write, 2 for both. The other bits are about sharing and are
/// ignored.
pub(super) fn open_existing(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let access = match cpu.regs.get8(Reg8::AL) & 0x07 {
        0 => Access::Read,
        1 => Access::Write,
        2 => Access::ReadWrite,
        _ => return Err(DosError::InvalidAccess),
    };
    open(dos, cpu, mem, host, How::Open(access))
}

/// Function 3Eh: closes the handle in `BX`.
pub(super) fn close(
    dos: &mut Dos,
    cpu: &Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let (number, _) = open_file(dos, cpu, mem)?;
    let table = handles(dos, mem)?;
    table.set(mem, cpu.regs.get16(Reg16::BX), UNUSED);
    let now = dos.clock.now(mem);
    dos.files.release(host, number, Some(now));
    Ok(())
}

/// Function 3Fh: reads up to `CX` bytes from the handle in `BX` into
/// the buffer at `DS:DX`, and returns how many it read in `AX`. Zero
/// means the end of the file.
///
/// Returns `None` if the handle is the console and the processor has
/// been sent to wait for typing or to answer a Ctrl-C.
pub(super) fn read(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    ports: &mut Ports,
    host: &mut Host,
) -> Option<Result<(), DosError>> {
    let file = match open_file(dos, cpu, mem) {
        Ok((_, file)) => file,
        Err(error) => return Some(Err(error)),
    };
    let count = usize::from(cpu.regs.get16(Reg16::CX));
    let bytes = match file.target {
        Target::Null => Vec::new(),
        Target::Console => console::read_as_file(dos, cpu, mem, ports, count)?,
        Target::File { drive, id } => {
            let Some(drive) = host.drive(paths::letter(drive)) else {
                return Some(Err(DosError::InvalidHandle));
            };
            let mut bytes = vec![0; count];
            let mut filled = 0;
            while filled < count {
                match drive.read(id, &mut bytes[filled..]) {
                    Ok(0) => break,
                    Ok(more) => filled += more,
                    Err(error) => return Some(Err(error)),
                }
            }
            bytes.truncate(filled);
            bytes
        }
    };

    let segment = cpu.regs.seg(SegReg::DS);
    let buffer = cpu.regs.get16(Reg16::DX);
    for (place, byte) in bytes.iter().enumerate() {
        mem.write_u8(
            physical_address(segment, buffer.wrapping_add(place as u16)),
            *byte,
        );
    }
    cpu.regs.set16(Reg16::AX, bytes.len() as u16);
    Some(Ok(()))
}

/// Function 40h: writes `CX` bytes from the buffer at `DS:DX` to the
/// handle in `BX`, and returns how many it wrote in `AX`, which is
/// fewer than asked if the drive filled up.
///
/// Writing no bytes at all makes the file end at its position.
///
/// Returns `None` if the handle is the console and the processor has
/// been sent to answer a Ctrl-C.
pub(super) fn write(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    ports: &mut Ports,
    host: &mut Host,
) -> Option<Result<(), DosError>> {
    let (number, file) = match open_file(dos, cpu, mem) {
        Ok(found) => found,
        Err(error) => return Some(Err(error)),
    };
    let count = cpu.regs.get16(Reg16::CX);
    let segment = cpu.regs.seg(SegReg::DS);
    let buffer = cpu.regs.get16(Reg16::DX);
    let bytes: Vec<u8> = (0..count)
        .map(|place| mem.read_u8(physical_address(segment, buffer.wrapping_add(place))))
        .collect();

    let written = match file.target {
        Target::Null => bytes.len(),
        Target::Console => console::write_as_file(dos, cpu, mem, ports, &bytes)?,
        Target::File { drive, id } => {
            let Some(drive) = host.drive(paths::letter(drive)) else {
                return Some(Err(DosError::InvalidHandle));
            };
            let result = if bytes.is_empty() {
                drive.truncate(id).map(|()| 0)
            } else {
                drive.write(id, &bytes)
            };
            match result {
                Ok(written) => written,
                Err(error) => return Some(Err(error)),
            }
        }
    };
    if let Some(file) = dos.files.get(number) {
        file.written = true;
        file.stamp = true;
    }
    cpu.regs.set16(Reg16::AX, written as u16);
    Some(Ok(()))
}

/// Function 42h: moves the position of the handle in `BX` by the
/// 32-bit amount in `CX:DX`, counted from the start of the file, the
/// position now, or the end of the file as `AL` is 0, 1 or 2. Returns
/// the new position in `DX:AX`.
pub(super) fn seek(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let amount = u32::from(cpu.regs.get16(Reg16::CX)) << 16 | u32::from(cpu.regs.get16(Reg16::DX));
    let to = match cpu.regs.get8(Reg8::AL) {
        0 => SeekFrom::Start(amount),
        1 => SeekFrom::Current(amount as i32),
        2 => SeekFrom::End(amount as i32),
        _ => return Err(DosError::InvalidFunction),
    };
    let (_, file) = open_file(dos, cpu, mem)?;
    let position = match file.target {
        // A device has no position to move.
        Target::Console | Target::Null => 0,
        Target::File { drive, id } => host
            .drive(paths::letter(drive))
            .ok_or(DosError::InvalidHandle)?
            .seek(id, to)?,
    };
    cpu.regs.set16(Reg16::AX, position as u16);
    cpu.regs.set16(Reg16::DX, (position >> 16) as u16);
    Ok(())
}

/// Function 41h: deletes the file named at `DS:DX`.
pub(super) fn delete(dos: &Dos, cpu: &Cpu, mem: &Memory, host: &mut Host) -> Result<(), DosError> {
    let text = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    if paths::device(&text).is_some() {
        return Err(DosError::AccessDenied);
    }
    let location = dos.directories.resolve(&text)?;
    host.drive(location.letter())
        .ok_or(DosError::PathNotFound)?
        .delete(&location.path)
}

/// Function 56h: gives the file named at `DS:DX` the name at `ES:DI`,
/// which may be in another directory of the same drive.
pub(super) fn rename(dos: &Dos, cpu: &Cpu, mem: &Memory, host: &mut Host) -> Result<(), DosError> {
    let from = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    let to = paths::read(mem, cpu.regs.seg(SegReg::ES), cpu.regs.get16(Reg16::DI));
    if paths::device(&from).is_some() || paths::device(&to).is_some() {
        return Err(DosError::AccessDenied);
    }
    let from = dos.directories.resolve(&from)?;
    let to = dos.directories.resolve(&to)?;
    if from.drive != to.drive {
        return Err(DosError::NotSameDevice);
    }
    host.drive(from.letter())
        .ok_or(DosError::PathNotFound)?
        .rename(&from.path, &to.path)
}

/// Function 43h: with `AL` 0, returns the attributes of the file named
/// at `DS:DX` in `CX`. With `AL` 1, sets them from `CX`.
pub(super) fn attributes(
    dos: &Dos,
    cpu: &mut Cpu,
    mem: &Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let setting = match cpu.regs.get8(Reg8::AL) {
        0 => false,
        1 => true,
        _ => return Err(DosError::InvalidFunction),
    };
    let text = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    let location = dos.directories.resolve(&text)?;
    let drive = host
        .drive(location.letter())
        .ok_or(DosError::PathNotFound)?;
    if setting {
        drive.set_attributes(&location.path, attributes_asked(cpu))
    } else {
        let entry = drive.entry(&location.path)?;
        cpu.regs
            .set16(Reg16::CX, u16::from(entry.attributes.bits()));
        Ok(())
    }
}

/// Function 44h, for the four requests answered so far, by `AL`:
///
/// - 0 returns a word in `DX` describing what the handle in `BX`
///   stands for. Bit 7 is set for a device. For a file, the low bits
///   are the drive, and bit 6 is set until the file is written.
/// - 1 would change that word for a device. It is accepted and
///   changes nothing.
/// - 6 returns FFh in `AL` if the handle has something to read, and
///   00h if not.
/// - 7 returns FFh in `AL`, since everything here is always ready to
///   be written.
pub(super) fn device_control(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let request = cpu.regs.get8(Reg8::AL);
    if !matches!(request, 0 | 1 | 6 | 7) {
        return Err(DosError::InvalidFunction);
    }
    let (_, file) = open_file(dos, cpu, mem)?;
    match request {
        0 => {
            let info = match file.target {
                Target::Console => CONSOLE_INFO,
                Target::Null => NULL_INFO,
                Target::File { drive, .. } => {
                    u16::from(drive) | if file.written { 0 } else { FILE_NOT_WRITTEN }
                }
            };
            cpu.regs.set16(Reg16::DX, info);
        }
        1 => {
            if matches!(file.target, Target::File { .. }) {
                return Err(DosError::InvalidFunction);
            }
            if cpu.regs.get8(Reg8::DH) != 0 {
                return Err(DosError::InvalidData);
            }
        }
        6 => {
            let ready = match file.target {
                Target::Console => console::has_input(dos, mem),
                Target::Null => false,
                Target::File { drive, id } => {
                    let drive = host
                        .drive(paths::letter(drive))
                        .ok_or(DosError::InvalidHandle)?;
                    let position = drive.seek(id, SeekFrom::Current(0))?;
                    let end = drive.seek(id, SeekFrom::End(0))?;
                    drive.seek(id, SeekFrom::Start(position))?;
                    position < end
                }
            };
            cpu.regs.set8(Reg8::AL, if ready { 0xFF } else { 0x00 });
        }
        _ => cpu.regs.set8(Reg8::AL, 0xFF),
    }
    Ok(())
}

/// Function 45h: returns a new handle in `AX` that stands for the same
/// open file as the handle in `BX`.
pub(super) fn duplicate(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory) -> Result<(), DosError> {
    let (number, _) = open_file(dos, cpu, mem)?;
    let table = handles(dos, mem)?;
    let handle = table.free(mem)?;
    table.set(mem, handle, number);
    if let Some(file) = dos.files.get(number) {
        file.handles += 1;
    }
    cpu.regs.set16(Reg16::AX, handle);
    Ok(())
}

/// Function 46h: makes the handle in `CX` stand for the same open file
/// as the handle in `BX`, closing whatever it stood for before.
pub(super) fn duplicate_onto(
    dos: &mut Dos,
    cpu: &Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let (number, _) = open_file(dos, cpu, mem)?;
    let table = handles(dos, mem)?;
    let onto = cpu.regs.get16(Reg16::CX);
    if onto >= table.count {
        return Err(DosError::InvalidHandle);
    }
    if onto == cpu.regs.get16(Reg16::BX) {
        return Ok(());
    }
    if let Some(old) = table.get(mem, onto) {
        let now = dos.clock.now(mem);
        dos.files.release(host, old, Some(now));
    }
    table.set(mem, onto, number);
    if let Some(file) = dos.files.get(number) {
        file.handles += 1;
    }
    Ok(())
}

/// Function 57h: with `AL` 0, returns the time and date on the file
/// behind the handle in `BX`, in `CX` and `DX`. With `AL` 1, sets them
/// from `CX` and `DX`.
pub(super) fn file_time(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &Memory,
    host: &mut Host,
) -> Result<(), DosError> {
    let setting = match cpu.regs.get8(Reg8::AL) {
        0 => false,
        1 => true,
        _ => return Err(DosError::InvalidFunction),
    };
    let (number, file) = open_file(dos, cpu, mem)?;
    let Target::File { drive, id } = file.target else {
        // A device has no date. It reads as the earliest there is.
        if !setting {
            cpu.regs.set16(Reg16::CX, DateTime::EARLIEST.dos_time());
            cpu.regs.set16(Reg16::DX, DateTime::EARLIEST.dos_date());
        }
        return Ok(());
    };
    let drive = host
        .drive(paths::letter(drive))
        .ok_or(DosError::InvalidHandle)?;
    if setting {
        let time = DateTime::from_dos(cpu.regs.get16(Reg16::DX), cpu.regs.get16(Reg16::CX));
        drive.set_modified(id, time)?;
        // The program has said what the time is, so closing the file
        // does not say otherwise.
        if let Some(file) = dos.files.get(number) {
            file.stamp = false;
        }
        Ok(())
    } else {
        let time = drive.modified(id)?;
        cpu.regs.set16(Reg16::CX, time.dos_time());
        cpu.regs.set16(Reg16::DX, time.dos_date());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dos::testing::Machine;

    /// Where the tests read to and write from in the program's memory.
    const BUFFER: u16 = 0x0300;

    impl Machine {
        /// Opens a file and returns its handle, or the error code.
        fn open(&mut self, path: &str, mode: u8) -> Result<u16, u16> {
            self.path(path);
            self.function(0x3D00 | u16::from(mode));
            self.outcome()
        }

        fn create(&mut self, path: &str) -> Result<u16, u16> {
            self.path(path);
            self.cpu.regs.set16(Reg16::CX, 0);
            self.function(0x3C00);
            self.outcome()
        }

        /// What the last function left in `AX`, or its error code.
        fn outcome(&self) -> Result<u16, u16> {
            match self.error() {
                Some(code) => Err(code),
                None => Ok(self.ax()),
            }
        }

        fn close(&mut self, handle: u16) -> Result<u16, u16> {
            self.cpu.regs.set16(Reg16::BX, handle);
            self.function(0x3E00);
            self.outcome().map(|_| 0)
        }

        /// Reads up to `count` bytes and returns them.
        fn read(&mut self, handle: u16, count: u16) -> Result<Vec<u8>, u16> {
            self.cpu.regs.set16(Reg16::BX, handle);
            self.cpu.regs.set16(Reg16::CX, count);
            self.cpu.regs.set16(Reg16::DX, BUFFER);
            self.function(0x3F00);
            let got = self.outcome()?;
            Ok(self.peek(BUFFER, got))
        }

        /// Writes bytes and returns how many were written.
        fn write(&mut self, handle: u16, bytes: &[u8]) -> Result<u16, u16> {
            self.poke(BUFFER, bytes);
            self.cpu.regs.set16(Reg16::BX, handle);
            self.cpu.regs.set16(Reg16::CX, bytes.len() as u16);
            self.cpu.regs.set16(Reg16::DX, BUFFER);
            self.function(0x4000);
            self.outcome()
        }

        /// Moves a handle's position and returns the new one.
        fn seek(&mut self, handle: u16, from: u8, amount: i32) -> Result<u32, u16> {
            self.cpu.regs.set16(Reg16::BX, handle);
            self.cpu.regs.set16(Reg16::CX, (amount >> 16) as u16);
            self.cpu.regs.set16(Reg16::DX, amount as u16);
            self.function(0x4200 | u16::from(from));
            let low = self.outcome()?;
            Ok(u32::from(self.cpu.regs.get16(Reg16::DX)) << 16 | u32::from(low))
        }

        /// Asks function 44h about a handle and returns `DX`.
        fn info(&mut self, handle: u16) -> Result<u16, u16> {
            self.cpu.regs.set16(Reg16::BX, handle);
            self.function(0x4400);
            self.outcome()?;
            Ok(self.cpu.regs.get16(Reg16::DX))
        }
    }

    const FILE_NOT_FOUND: u16 = 2;
    const PATH_NOT_FOUND: u16 = 3;
    const TOO_MANY_OPEN_FILES: u16 = 4;
    const ACCESS_DENIED: u16 = 5;
    const INVALID_HANDLE: u16 = 6;

    // --- The standard handles ---

    #[test]
    fn a_program_starts_with_five_handles() {
        let machine = Machine::new();
        // Handles 0, 1 and 2 are one open file, and 3 and 4 are two more.
        assert_eq!(machine.peek(0x18, 6), [0, 0, 0, 1, 2, 0xFF]);
    }

    #[test]
    fn the_first_file_a_program_opens_is_handle_five() {
        let mut machine = Machine::new();
        assert_eq!(machine.open("README.TXT", 0), Ok(5));
        assert_eq!(machine.open("README.TXT", 0), Ok(6));
    }

    #[test]
    fn writing_to_standard_output_prints() {
        let mut machine = Machine::new();
        assert_eq!(machine.write(1, b"Hello\tthere\r\nBye"), Ok(16));
        assert_eq!(machine.row(0), "Hello   there");
        assert_eq!(machine.row(1), "Bye");
    }

    #[test]
    fn standard_error_is_the_screen_too() {
        let mut machine = Machine::new();
        assert_eq!(machine.write(2, b"Oops"), Ok(4));
        assert_eq!(machine.row(0), "Oops");
    }

    #[test]
    fn the_printer_and_the_serial_port_swallow_what_is_written() {
        let mut machine = Machine::new();
        assert_eq!(machine.write(3, b"lost"), Ok(4));
        assert_eq!(machine.write(4, b"lost"), Ok(4));
        assert_eq!(machine.row(0), "");
        assert_eq!(machine.read(3, 10), Ok(vec![]));
    }

    #[test]
    fn the_standard_handles_are_devices() {
        let mut machine = Machine::new();
        assert_eq!(machine.info(0), Ok(0x80D3));
        assert_eq!(machine.info(1), Ok(0x80D3));
        assert_eq!(machine.info(3), Ok(0x8084));
    }

    // --- Reading the keyboard as a file ---

    #[test]
    fn reading_standard_input_waits_for_a_whole_line() {
        let mut machine = Machine::new();
        machine.keys(b"dir");
        machine.read(0, 80).unwrap();
        assert!(machine.is_waiting());
        assert_eq!(machine.row(0), "dir");

        machine.keys(b" /w\r");
        machine.again();
        assert!(!machine.is_waiting());
        assert_eq!(machine.ax(), 8);
        assert_eq!(machine.peek(BUFFER, 8), b"dir /w\r\n");
        // The cursor has moved to the start of the next line.
        assert_eq!(machine.cursor(), (1, 0));
    }

    #[test]
    fn a_line_can_be_read_a_piece_at_a_time() {
        let mut machine = Machine::new();
        machine.keys(b"abcdef\r");
        assert_eq!(machine.read(0, 4), Ok(b"abcd".to_vec()));
        assert_eq!(machine.read(0, 4), Ok(b"ef\r\n".to_vec()));
        // The line is used up, so the next read waits for another.
        machine.read(0, 4).unwrap();
        assert!(machine.is_waiting());
    }

    #[test]
    fn a_line_read_as_a_file_can_be_corrected() {
        let mut machine = Machine::new();
        machine.keys(b"helo\x08lo\r");
        assert_eq!(machine.read(0, 80), Ok(b"hello\r\n".to_vec()));
        assert_eq!(machine.row(0), "hello");
    }

    #[test]
    fn ctrl_z_at_the_start_of_a_line_is_the_end_of_the_input() {
        let mut machine = Machine::new();
        machine.keys(b"\x1A\r");
        assert_eq!(machine.read(0, 80), Ok(vec![]));
        assert!(!machine.is_waiting());
    }

    #[test]
    fn ctrl_c_interrupts_a_read_of_standard_input() {
        let mut machine = Machine::new();
        machine.keys(b"ab\x03");
        machine.read(0, 80).unwrap();
        assert_eq!(machine.cpu.ip, crate::dos::rom::BREAK);
        assert_eq!(machine.row(0), "ab^C");
    }

    #[test]
    fn reading_nothing_from_standard_input_does_not_wait() {
        let mut machine = Machine::new();
        machine.keys(b"abc\r");
        assert_eq!(machine.read(0, 0), Ok(vec![]));
    }

    // --- Opening ---

    #[test]
    fn a_file_is_read_from_start_to_end() {
        let mut machine = Machine::new();
        let handle = machine.open("C:\\README.TXT", 0).unwrap();
        assert_eq!(machine.read(handle, 5), Ok(b"Hello".to_vec()));
        assert_eq!(machine.read(handle, 100), Ok(b", world".to_vec()));
        assert_eq!(machine.read(handle, 100), Ok(vec![]));
    }

    #[test]
    fn a_path_is_understood_the_way_dos_understands_it() {
        let mut machine = Machine::new();
        for path in [
            "readme.txt",
            "\\README.TXT",
            "c:/readme.txt",
            "GAMES\\..\\README.TXT",
            ".\\README.TXT",
        ] {
            assert!(machine.open(path, 0).is_ok(), "{path}");
        }
    }

    #[test]
    fn a_file_that_is_not_there_cannot_be_opened() {
        let mut machine = Machine::new();
        assert_eq!(machine.open("MISSING.TXT", 0), Err(FILE_NOT_FOUND));
        assert_eq!(machine.open("NOWHERE\\FILE.TXT", 0), Err(PATH_NOT_FOUND));
        assert_eq!(machine.open("D:\\FILE.TXT", 0), Err(PATH_NOT_FOUND));
        assert_eq!(machine.open("", 0), Err(PATH_NOT_FOUND));
        assert_eq!(machine.open("GAMES", 0), Err(ACCESS_DENIED));
        // Nothing was opened along the way.
        assert_eq!(machine.open("README.TXT", 0), Ok(5));
    }

    #[test]
    fn a_mode_dos_does_not_know_is_refused() {
        let mut machine = Machine::new();
        assert_eq!(machine.open("README.TXT", 3), Err(0x0C));
    }

    #[test]
    fn the_sharing_bits_of_the_mode_are_ignored() {
        let mut machine = Machine::new();
        assert_eq!(machine.open("README.TXT", 0x40), Ok(5));
        assert_eq!(machine.open("README.TXT", 0x92), Ok(6));
    }

    #[test]
    fn a_file_opened_to_read_cannot_be_written() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        assert_eq!(machine.write(handle, b"x"), Err(ACCESS_DENIED));
        let handle = machine.open("README.TXT", 1).unwrap();
        assert_eq!(machine.read(handle, 1), Err(ACCESS_DENIED));
    }

    #[test]
    fn a_program_can_hold_fifteen_files_of_its_own() {
        let mut machine = Machine::new();
        for handle in 5..20 {
            assert_eq!(machine.open("README.TXT", 0), Ok(handle));
        }
        assert_eq!(machine.open("README.TXT", 0), Err(TOO_MANY_OPEN_FILES));
        // And with no handle to give, a file is not created either.
        assert_eq!(machine.create("NEW.TXT"), Err(TOO_MANY_OPEN_FILES));
        assert_eq!(machine.file("NEW.TXT"), None);

        assert_eq!(machine.close(7), Ok(0));
        assert_eq!(machine.open("README.TXT", 0), Ok(7));
    }

    #[test]
    fn a_program_can_point_its_psp_at_a_bigger_table() {
        let mut machine = Machine::new();
        // A table of 30 handles at 0400h, starting as a copy of the old.
        let mut table = machine.peek(0x18, 20);
        table.resize(30, 0xFF);
        machine.poke(0x0400, &table);
        machine.poke(0x32, &30u16.to_le_bytes());
        machine.poke(0x34, &0x0400u16.to_le_bytes());

        for handle in 5..30 {
            assert_eq!(machine.open("README.TXT", 0), Ok(handle));
        }
        assert_eq!(machine.open("README.TXT", 0), Err(TOO_MANY_OPEN_FILES));
    }

    // --- Closing ---

    #[test]
    fn a_closed_handle_is_no_handle() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        assert_eq!(machine.close(handle), Ok(0));
        assert_eq!(machine.close(handle), Err(INVALID_HANDLE));
        assert_eq!(machine.read(handle, 1), Err(INVALID_HANDLE));
        assert_eq!(machine.write(handle, b"x"), Err(INVALID_HANDLE));
        assert_eq!(machine.seek(handle, 0, 0), Err(INVALID_HANDLE));
        assert_eq!(machine.info(handle), Err(INVALID_HANDLE));
    }

    #[test]
    fn a_handle_that_was_never_given_is_no_handle() {
        let mut machine = Machine::new();
        assert_eq!(machine.close(5), Err(INVALID_HANDLE));
        assert_eq!(machine.close(20), Err(INVALID_HANDLE));
        assert_eq!(machine.close(0xFFFF), Err(INVALID_HANDLE));
    }

    #[test]
    fn a_standard_handle_can_be_closed() {
        let mut machine = Machine::new();
        assert_eq!(machine.close(1), Ok(0));
        assert_eq!(machine.write(1, b"x"), Err(INVALID_HANDLE));
        // The other two on the console still work.
        assert_eq!(machine.write(2, b"x"), Ok(1));
        // And the next file opened takes the lowest free handle.
        assert_eq!(machine.open("README.TXT", 0), Ok(1));
    }

    #[test]
    fn closing_a_file_lets_the_drive_delete_it() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        machine.path("README.TXT");
        machine.function(0x4100);
        assert_eq!(machine.error(), Some(ACCESS_DENIED));

        machine.close(handle).unwrap();
        machine.path("README.TXT");
        machine.function(0x4100);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.file("README.TXT"), None);
    }

    #[test]
    fn a_program_that_ends_has_its_files_closed_for_it() {
        let mut machine = Machine::new();
        machine.open("README.TXT", 0).unwrap();
        machine.function(0x4C00);
        assert_eq!(machine.dos.files, Files::default());
        // The drive agrees that nothing is open: the file can go.
        let path = crate::host::DosPath::parse("README.TXT").unwrap();
        assert_eq!(machine.host.drive('C').unwrap().delete(&path), Ok(()));
    }

    #[test]
    fn a_reset_closes_whatever_was_open() {
        let mut machine = Machine::new();
        machine.open("README.TXT", 0).unwrap();
        machine.dos.reset(&mut machine.host);
        let path = crate::host::DosPath::parse("README.TXT").unwrap();
        assert_eq!(machine.host.drive('C').unwrap().delete(&path), Ok(()));
    }

    // --- Creating and writing ---

    #[test]
    fn a_new_file_is_written_and_read_back() {
        let mut machine = Machine::new();
        let handle = machine.create("NOTES.TXT").unwrap();
        assert_eq!(handle, 5);
        assert_eq!(machine.write(handle, b"first line\r\n"), Ok(12));
        assert_eq!(machine.write(handle, b"second"), Ok(6));
        machine.close(handle).unwrap();
        assert_eq!(machine.file("NOTES.TXT").unwrap(), b"first line\r\nsecond");
    }

    #[test]
    fn a_created_file_can_be_read_through_the_same_handle() {
        let mut machine = Machine::new();
        let handle = machine.create("NOTES.TXT").unwrap();
        machine.write(handle, b"abcdef").unwrap();
        assert_eq!(machine.seek(handle, 0, 2), Ok(2));
        assert_eq!(machine.read(handle, 3), Ok(b"cde".to_vec()));
    }

    #[test]
    fn creating_a_file_that_is_there_empties_it() {
        let mut machine = Machine::new();
        let handle = machine.create("README.TXT").unwrap();
        machine.close(handle).unwrap();
        assert_eq!(machine.file("README.TXT").unwrap(), b"");
    }

    #[test]
    fn a_file_is_created_with_the_attributes_asked_for() {
        let mut machine = Machine::new();
        machine.path("SECRET.DAT");
        machine.cpu.regs.set16(Reg16::CX, 0x0002);
        machine.function(0x3C00);
        assert_eq!(machine.error(), None);

        machine.path("SECRET.DAT");
        machine.function(0x4300);
        assert_eq!(machine.cpu.regs.get16(Reg16::CX) & 0x02, 0x02);
    }

    #[test]
    fn a_file_cannot_be_created_where_there_is_no_directory() {
        let mut machine = Machine::new();
        assert_eq!(machine.create("NOWHERE\\NEW.TXT"), Err(PATH_NOT_FOUND));
        assert_eq!(machine.create("GAMES"), Err(ACCESS_DENIED));
        assert_eq!(machine.create("BAD*NAME"), Err(FILE_NOT_FOUND));
    }

    #[test]
    fn function_5bh_creates_only_what_is_not_there() {
        let mut machine = Machine::new();
        machine.path("README.TXT");
        machine.cpu.regs.set16(Reg16::CX, 0);
        machine.function(0x5B00);
        assert_eq!(machine.error(), Some(0x50));
        assert_eq!(machine.file("README.TXT").unwrap(), b"Hello, world");

        machine.path("FRESH.TXT");
        machine.function(0x5B00);
        assert_eq!(machine.outcome(), Ok(5));
        assert_eq!(machine.file("FRESH.TXT").unwrap(), b"");
    }

    #[test]
    fn writing_in_the_middle_of_a_file_replaces_what_was_there() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 2).unwrap();
        machine.seek(handle, 0, 7).unwrap();
        assert_eq!(machine.write(handle, b"there"), Ok(5));
        machine.close(handle).unwrap();
        assert_eq!(machine.file("README.TXT").unwrap(), b"Hello, there");
    }

    #[test]
    fn writing_no_bytes_cuts_the_file_off_at_the_position() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 1).unwrap();
        machine.seek(handle, 0, 5).unwrap();
        assert_eq!(machine.write(handle, b""), Ok(0));
        machine.close(handle).unwrap();
        assert_eq!(machine.file("README.TXT").unwrap(), b"Hello");
    }

    #[test]
    fn writing_no_bytes_past_the_end_makes_the_file_longer() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 1).unwrap();
        machine.seek(handle, 0, 16).unwrap();
        machine.write(handle, b"").unwrap();
        machine.close(handle).unwrap();
        assert_eq!(machine.file("README.TXT").unwrap().len(), 16);
    }

    #[test]
    fn a_buffer_that_runs_off_the_end_of_its_segment_wraps() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        machine.cpu.regs.set16(Reg16::BX, handle);
        machine.cpu.regs.set16(Reg16::CX, 5);
        machine.cpu.regs.set16(Reg16::DX, 0xFFFE);
        machine.function(0x3F00);
        assert_eq!(machine.outcome(), Ok(5));
        assert_eq!(machine.peek(0xFFFE, 2), b"He");
        assert_eq!(machine.peek(0x0000, 3), b"llo");
    }

    // --- Moving about ---

    #[test]
    fn the_position_can_be_set_three_ways() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        assert_eq!(machine.seek(handle, 0, 7), Ok(7));
        assert_eq!(machine.read(handle, 2), Ok(b"wo".to_vec()));
        assert_eq!(machine.seek(handle, 1, -4), Ok(5));
        assert_eq!(machine.read(handle, 1), Ok(b",".to_vec()));
        assert_eq!(machine.seek(handle, 2, -1), Ok(11));
        assert_eq!(machine.read(handle, 9), Ok(b"d".to_vec()));
    }

    #[test]
    fn seeking_to_the_end_tells_a_program_how_long_a_file_is() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        assert_eq!(machine.seek(handle, 2, 0), Ok(12));
    }

    #[test]
    fn a_position_can_be_past_sixty_four_kilobytes() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        assert_eq!(machine.seek(handle, 0, 0x0012_3456), Ok(0x0012_3456));
        assert_eq!(machine.cpu.regs.get16(Reg16::DX), 0x0012);
        assert_eq!(machine.ax(), 0x3456);
        assert_eq!(machine.read(handle, 4), Ok(vec![]));
    }

    #[test]
    fn a_way_of_seeking_dos_does_not_know_is_refused() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        assert_eq!(machine.seek(handle, 3, 0), Err(1));
    }

    #[test]
    fn a_device_has_no_position() {
        let mut machine = Machine::new();
        assert_eq!(machine.seek(1, 0, 500), Ok(0));
    }

    // --- Two handles on one file ---

    #[test]
    fn a_duplicate_handle_shares_the_position() {
        let mut machine = Machine::new();
        let first = machine.open("README.TXT", 0).unwrap();
        machine.cpu.regs.set16(Reg16::BX, first);
        machine.function(0x4500);
        let second = machine.outcome().unwrap();
        assert_eq!(second, 6);

        assert_eq!(machine.read(first, 5), Ok(b"Hello".to_vec()));
        assert_eq!(machine.read(second, 7), Ok(b", world".to_vec()));
    }

    #[test]
    fn two_opens_of_one_file_do_not_share_a_position() {
        let mut machine = Machine::new();
        let first = machine.open("README.TXT", 0).unwrap();
        let second = machine.open("README.TXT", 0).unwrap();
        assert_eq!(machine.read(first, 5), Ok(b"Hello".to_vec()));
        assert_eq!(machine.read(second, 5), Ok(b"Hello".to_vec()));
    }

    #[test]
    fn a_file_stays_open_until_its_last_handle_is_closed() {
        let mut machine = Machine::new();
        let first = machine.open("README.TXT", 0).unwrap();
        machine.cpu.regs.set16(Reg16::BX, first);
        machine.function(0x4500);
        let second = machine.outcome().unwrap();

        machine.close(first).unwrap();
        assert_eq!(machine.read(second, 5), Ok(b"Hello".to_vec()));
        machine.close(second).unwrap();
        assert_eq!(machine.dos.files.open[3], None);
    }

    #[test]
    fn standard_output_can_be_sent_to_a_file() {
        let mut machine = Machine::new();
        let file = machine.create("OUT.TXT").unwrap();
        // Make handle 1 stand for the file, then close the first handle.
        machine.cpu.regs.set16(Reg16::BX, file);
        machine.cpu.regs.set16(Reg16::CX, 1);
        machine.function(0x4600);
        assert_eq!(machine.error(), None);
        machine.close(file).unwrap();

        assert_eq!(machine.write(1, b"into the file"), Ok(13));
        assert_eq!(machine.row(0), "");
        // The console is still open for handles 0 and 2.
        assert_eq!(machine.write(2, b"on the screen"), Ok(13));
        assert_eq!(machine.row(0), "on the screen");

        machine.close(1).unwrap();
        assert_eq!(machine.file("OUT.TXT").unwrap(), b"into the file");
    }

    #[test]
    fn making_a_handle_stand_for_itself_changes_nothing() {
        let mut machine = Machine::new();
        machine.cpu.regs.set16(Reg16::BX, 1);
        machine.cpu.regs.set16(Reg16::CX, 1);
        machine.function(0x4600);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.write(1, b"ok"), Ok(2));
    }

    #[test]
    fn a_handle_cannot_be_made_from_one_that_is_not_open() {
        let mut machine = Machine::new();
        machine.cpu.regs.set16(Reg16::BX, 9);
        machine.function(0x4500);
        assert_eq!(machine.error(), Some(INVALID_HANDLE));
        machine.cpu.regs.set16(Reg16::CX, 1);
        machine.function(0x4600);
        assert_eq!(machine.error(), Some(INVALID_HANDLE));
        machine.cpu.regs.set16(Reg16::BX, 1);
        machine.cpu.regs.set16(Reg16::CX, 20);
        machine.function(0x4600);
        assert_eq!(machine.error(), Some(INVALID_HANDLE));
    }

    // --- Devices by name ---

    #[test]
    fn the_console_can_be_opened_by_name() {
        let mut machine = Machine::new();
        let handle = machine.open("CON", 2).unwrap();
        assert_eq!(machine.write(handle, b"Hi"), Ok(2));
        assert_eq!(machine.row(0), "Hi");
        assert_eq!(machine.info(handle), Ok(0x80D3));
    }

    #[test]
    fn the_null_device_is_in_every_directory() {
        let mut machine = Machine::new();
        let handle = machine.open("C:\\GAMES\\NUL", 2).unwrap();
        assert_eq!(machine.write(handle, b"gone"), Ok(4));
        assert_eq!(machine.read(handle, 4), Ok(vec![]));
        // Creating one makes no file.
        assert!(machine.create("NUL.TXT").is_ok());
        assert_eq!(machine.file("NUL.TXT"), None);
    }

    #[test]
    fn a_device_cannot_be_deleted_or_renamed() {
        let mut machine = Machine::new();
        machine.path("NUL");
        machine.function(0x4100);
        assert_eq!(machine.error(), Some(ACCESS_DENIED));
    }

    // --- Function 44h ---

    #[test]
    fn a_file_handle_says_which_drive_and_whether_it_was_written() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 2).unwrap();
        assert_eq!(machine.info(handle), Ok(0x0042));
        machine.write(handle, b"x").unwrap();
        assert_eq!(machine.info(handle), Ok(0x0002));
    }

    #[test]
    fn a_handle_says_whether_there_is_more_to_read() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        machine.cpu.regs.set16(Reg16::BX, handle);
        machine.function(0x4406);
        assert_eq!(machine.al(), 0xFF);
        // Asking does not move the position.
        assert_eq!(machine.read(handle, 100).unwrap().len(), 12);
        machine.cpu.regs.set16(Reg16::BX, handle);
        machine.function(0x4406);
        assert_eq!(machine.al(), 0x00);

        machine.cpu.regs.set16(Reg16::BX, 0);
        machine.function(0x4406);
        assert_eq!(machine.al(), 0x00);
        machine.key(b'a');
        machine.function(0x4406);
        assert_eq!(machine.al(), 0xFF);
    }

    #[test]
    fn every_handle_is_ready_to_be_written() {
        let mut machine = Machine::new();
        machine.cpu.regs.set16(Reg16::BX, 1);
        machine.function(0x4407);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.al(), 0xFF);
    }

    #[test]
    fn requests_of_function_44h_not_answered_yet_are_refused() {
        let mut machine = Machine::new();
        machine.cpu.regs.set16(Reg16::BX, 1);
        machine.function(0x4408);
        assert_eq!(machine.error(), Some(1));
    }

    #[test]
    fn a_devices_word_can_be_set_but_not_a_files() {
        let mut machine = Machine::new();
        machine.cpu.regs.set16(Reg16::BX, 1);
        machine.cpu.regs.set16(Reg16::DX, 0x00F3);
        machine.function(0x4401);
        assert_eq!(machine.error(), None);
        machine.cpu.regs.set16(Reg16::DX, 0x80D3);
        machine.function(0x4401);
        assert_eq!(machine.error(), Some(0x0D));

        let handle = machine.open("README.TXT", 0).unwrap();
        machine.cpu.regs.set16(Reg16::BX, handle);
        machine.cpu.regs.set16(Reg16::DX, 0);
        machine.function(0x4401);
        assert_eq!(machine.error(), Some(1));
    }

    // --- Files by name ---

    #[test]
    fn a_file_is_deleted() {
        let mut machine = Machine::new();
        machine.path("games\\rogue.exe");
        machine.function(0x4100);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.file("GAMES\\ROGUE.EXE"), None);

        machine.function(0x4100);
        assert_eq!(machine.error(), Some(FILE_NOT_FOUND));
    }

    #[test]
    fn a_file_is_renamed_and_can_move_between_directories() {
        let mut machine = Machine::new();
        machine.path("README.TXT");
        machine.poke(0x0280, b"GAMES\\READ.ME\0");
        machine.cpu.regs.set16(Reg16::DI, 0x0280);
        machine.function(0x5600);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.file("README.TXT"), None);
        assert_eq!(machine.file("GAMES\\READ.ME").unwrap(), b"Hello, world");
    }

    #[test]
    fn a_file_cannot_be_renamed_onto_another_drive_or_another_file() {
        let mut machine = Machine::new();
        machine.path("README.TXT");
        machine.poke(0x0280, b"A:\\README.TXT\0");
        machine.cpu.regs.set16(Reg16::DI, 0x0280);
        machine.function(0x5600);
        assert_eq!(machine.error(), Some(0x11));

        machine.poke(0x0280, b"GAMES\\ROGUE.EXE\0");
        machine.function(0x5600);
        assert_eq!(machine.error(), Some(ACCESS_DENIED));
    }

    #[test]
    fn attributes_are_read_and_set() {
        let mut machine = Machine::new();
        machine.path("README.TXT");
        machine.cpu.regs.set16(Reg16::CX, 0x0001);
        machine.function(0x4301);
        assert_eq!(machine.error(), None);

        machine.cpu.regs.set16(Reg16::CX, 0xFFFF);
        machine.function(0x4300);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.cpu.regs.get16(Reg16::CX), 0x0001);
        // A read-only file cannot be opened to write.
        assert_eq!(machine.open("README.TXT", 1), Err(ACCESS_DENIED));
    }

    #[test]
    fn a_directory_says_that_it_is_one() {
        let mut machine = Machine::new();
        machine.path("GAMES");
        machine.function(0x4300);
        assert_eq!(machine.cpu.regs.get16(Reg16::CX), 0x0010);
    }

    #[test]
    fn asking_about_a_file_that_is_not_there_fails() {
        let mut machine = Machine::new();
        machine.path("MISSING.TXT");
        machine.function(0x4300);
        assert_eq!(machine.error(), Some(FILE_NOT_FOUND));
        machine.function(0x4302);
        assert_eq!(machine.error(), Some(1));
    }

    // --- Dates ---

    #[test]
    fn the_time_on_a_file_is_set_and_read_back() {
        let mut machine = Machine::new();
        let handle = machine.open("README.TXT", 0).unwrap();
        // 1994-06-15 at 12:30:10.
        let (date, time) = (0x1CCF, 0x63C5);
        machine.cpu.regs.set16(Reg16::BX, handle);
        machine.cpu.regs.set16(Reg16::CX, time);
        machine.cpu.regs.set16(Reg16::DX, date);
        machine.function(0x5701);
        assert_eq!(machine.error(), None);

        machine.cpu.regs.set16(Reg16::CX, 0);
        machine.cpu.regs.set16(Reg16::DX, 0);
        machine.function(0x5700);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.cpu.regs.get16(Reg16::CX), time);
        assert_eq!(machine.cpu.regs.get16(Reg16::DX), date);
    }

    #[test]
    fn a_device_has_the_earliest_date_there_is() {
        let mut machine = Machine::new();
        machine.cpu.regs.set16(Reg16::BX, 1);
        machine.function(0x5700);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.cpu.regs.get16(Reg16::DX), 0x0021);
        assert_eq!(machine.cpu.regs.get16(Reg16::CX), 0);
    }

    // --- The time on a file ---

    /// Half past two in the afternoon, on the fifteenth of June 1994.
    const AFTERNOON: DateTime = DateTime {
        year: 1994,
        month: 6,
        day: 15,
        hour: 14,
        minute: 30,
        second: 44,
        hundredths: 0,
    };

    /// A machine whose clock DOS has set to the afternoon.
    fn in_the_afternoon() -> Machine {
        let mut machine = Machine::new();
        machine.dos.clock.start(&mut machine.mem, AFTERNOON);
        machine
    }

    impl Machine {
        /// The time on a file, read from outside DOS.
        fn modified(&mut self, path: &str) -> DateTime {
            let path = crate::host::DosPath::parse(path).unwrap();
            self.host.drive('C').unwrap().entry(&path).unwrap().modified
        }
    }

    #[test]
    fn a_file_that_is_written_gets_the_time_when_it_is_closed() {
        let mut machine = in_the_afternoon();
        let handle = machine.open("README.TXT", 1).unwrap();
        machine.write(handle, b"x").unwrap();
        // Not yet: the time goes on when the file is closed.
        assert_eq!(machine.modified("README.TXT"), DateTime::EARLIEST);
        machine.close(handle).unwrap();
        assert_eq!(machine.modified("README.TXT"), AFTERNOON);
    }

    #[test]
    fn a_new_file_gets_the_time_even_if_nothing_is_written() {
        let mut machine = in_the_afternoon();
        let handle = machine.create("EMPTY.TXT").unwrap();
        machine.close(handle).unwrap();
        assert_eq!(machine.modified("EMPTY.TXT"), AFTERNOON);
    }

    #[test]
    fn a_file_that_is_only_read_keeps_its_time() {
        let mut machine = in_the_afternoon();
        let handle = machine.open("README.TXT", 2).unwrap();
        machine.read(handle, 5).unwrap();
        machine.close(handle).unwrap();
        assert_eq!(machine.modified("README.TXT"), DateTime::EARLIEST);
    }

    #[test]
    fn a_file_left_open_gets_the_time_when_its_program_ends() {
        let mut machine = in_the_afternoon();
        let handle = machine.create("LEFT.TXT").unwrap();
        machine.write(handle, b"x").unwrap();
        machine.function(0x4C00);
        assert_eq!(machine.modified("LEFT.TXT"), AFTERNOON);
    }

    #[test]
    fn the_time_goes_on_when_the_last_handle_is_closed() {
        let mut machine = in_the_afternoon();
        let first = machine.create("TWICE.TXT").unwrap();
        machine.cpu.regs.set16(Reg16::BX, first);
        machine.function(0x4500);
        let second = machine.outcome().unwrap();
        machine.close(first).unwrap();
        assert_eq!(machine.modified("TWICE.TXT"), DateTime::EARLIEST);
        machine.close(second).unwrap();
        assert_eq!(machine.modified("TWICE.TXT"), AFTERNOON);
    }

    #[test]
    fn a_time_the_program_sets_itself_is_kept() {
        let mut machine = in_the_afternoon();
        let handle = machine.create("DATED.TXT").unwrap();
        machine.write(handle, b"x").unwrap();
        // 1990-01-02 at 03:04:06.
        let stamp = DateTime::from_dos(0x1422, 0x1883);
        machine.cpu.regs.set16(Reg16::BX, handle);
        machine.cpu.regs.set16(Reg16::CX, stamp.dos_time());
        machine.cpu.regs.set16(Reg16::DX, stamp.dos_date());
        machine.function(0x5701);
        assert_eq!(machine.error(), None);
        machine.close(handle).unwrap();
        assert_eq!(machine.modified("DATED.TXT"), stamp);
    }

    #[test]
    fn writing_after_setting_the_time_puts_the_clocks_time_back() {
        let mut machine = in_the_afternoon();
        let handle = machine.create("DATED.TXT").unwrap();
        machine.cpu.regs.set16(Reg16::BX, handle);
        machine.cpu.regs.set16(Reg16::CX, 0x1883);
        machine.cpu.regs.set16(Reg16::DX, 0x1422);
        machine.function(0x5701);
        machine.write(handle, b"x").unwrap();
        machine.close(handle).unwrap();
        assert_eq!(machine.modified("DATED.TXT"), AFTERNOON);
    }

    #[test]
    fn a_reset_closes_files_without_touching_their_times() {
        let mut machine = in_the_afternoon();
        let handle = machine.open("README.TXT", 1).unwrap();
        machine.write(handle, b"x").unwrap();
        machine.dos.reset(&mut machine.host);
        assert_eq!(machine.modified("README.TXT"), DateTime::EARLIEST);
    }
}
