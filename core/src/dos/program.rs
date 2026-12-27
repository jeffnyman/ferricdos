//! Loading a program, and ending one.
//!
//! To run a program DOS gives it two blocks of memory. A small one
//! holds its environment: a list of `NAME=value` strings, followed by
//! the full path the program was loaded from. A large one holds the
//! program itself, and begins with 256 bytes DOS fills in, the program
//! segment prefix or PSP. That is where a program finds its command
//! line, its environment, and how much memory it was given.
//!
//! The PSP, as Ralf Brown's Interrupt List gives it (under `INT 21h`
//! function `26h`), with the fields filled in here:
//!
//! ```text
//! 00h  2 bytes   INT 20h, so that a jump or return to offset 0 ends
//!                the program
//! 02h  word      the segment just past the program's memory
//! 0Ah  dword     where to go when the program ends (interrupt 22h)
//! 0Eh  dword     the Ctrl-Break routine to put back (interrupt 23h)
//! 12h  dword     the critical error routine to put back (interrupt 24h)
//! 16h  word      the PSP of the program that started this one
//! 18h  20 bytes  the handle table, FFh for a handle not in use
//! 2Ch  word      the segment of the environment
//! 2Eh  dword     the program's SS:SP at its last call to DOS
//! 32h  word      how many handles the table holds
//! 34h  dword     where the handle table is
//! 38h  dword     FFFF:FFFF
//! 50h  3 bytes   INT 21h, RETF
//! 5Ch  16 bytes  the first file control block, blank
//! 6Ch  16 bytes  the second file control block, blank
//! 80h  byte      the length of the command tail
//! 81h  ...       the command tail, then a carriage return
//! ```
//!
//! A `.COM` file is the simplest kind of program there is: the bytes
//! of the file, with no header, to be placed right after the PSP and
//! run from the first one. It gets all the memory there is, and its
//! code, data and stack share one 64 KB segment. The registers it
//! starts with are those the same list gives under function `4Bh`.
//!
//! An `.EXE` file can be any size and can have as many segments as it
//! likes, and for that it needs a header. DOS tells the two kinds
//! apart by the header's first two bytes, `MZ`, and not by the file's
//! name. The header, from the same list (under function `4Bh`, "EXE
//! file header"), with the fields used here:
//!
//! ```text
//! 00h  2 bytes  "MZ"
//! 02h  word     how many bytes of the last 512-byte page are used
//! 04h  word     how many 512-byte pages the file has
//! 06h  word     how many relocations there are
//! 08h  word     the size of the header, in paragraphs
//! 0Ah  word     the least memory needed past the program, in paragraphs
//! 0Ch  word     the most memory wanted past the program
//! 0Eh  word     the stack segment to start with, before relocation
//! 10h  word     the stack pointer to start with
//! 14h  word     the instruction pointer to start with
//! 16h  word     the code segment to start with, before relocation
//! 18h  word     where in the file the relocations are
//! ```
//!
//! What follows the header is the program, to be placed right after
//! the PSP. It was built as though it would be loaded at segment 0,
//! and it will not be, so wherever the program holds a segment number
//! that number is wrong by the segment it was really loaded at. The
//! relocations are a list of where those places are, each a segment
//! and an offset into the program. DOS adds the load segment to the
//! word at every one.
//!
//! **One program starting another.** The new program's PSP names the
//! one that started it, and the place the starter was at when it
//! asked becomes where the new program returns to when it ends. DOS
//! puts the starter's registers on the starter's own stack and notes
//! where in its PSP, and takes them off again when the new program
//! has ended. The starter carries on as though it had called a
//! function that took a while.
//!
//! Not done yet: the far call to DOS at offset 5 that programs
//! brought over from CP/M use, and parsing the first two arguments
//! into the file control blocks.

use std::ops::Range;

use super::{arena, rom};
use crate::cpu::{Cpu, Flags, Reg16, SegReg};
use crate::host::DosError;
use crate::memory::{Memory, physical_address};

/// The size of the PSP, and so where a `.COM` program's first byte
/// goes.
const PSP_SIZE: u16 = 0x100;

/// The least stack a `.COM` program must be left with for it to load.
const COM_STACK: usize = 0x100;

/// The most bytes a `.COM` file can hold: a segment, less the PSP and
/// the stack.
pub(super) const COM_LIMIT: usize = 0x10000 - PSP_SIZE as usize - COM_STACK;

/// The most characters a command tail can hold. The PSP has 128 bytes
/// for it, less one for the length and one for the carriage return.
pub(super) const TAIL_LIMIT: usize = 126;

const PSP_MEMORY_END: u16 = 0x02;
const PSP_TERMINATE: u16 = 0x0A;
const PSP_CTRL_BREAK: u16 = 0x0E;
const PSP_CRITICAL_ERROR: u16 = 0x12;
pub(super) const PSP_PARENT: u16 = 0x16;
const PSP_HANDLES: u16 = 0x18;
pub(super) const PSP_ENVIRONMENT: u16 = 0x2C;
pub(super) const PSP_STACK: u16 = 0x2E;
pub(super) const PSP_HANDLE_COUNT: u16 = 0x32;
pub(super) const PSP_HANDLE_TABLE: u16 = 0x34;
const PSP_PREVIOUS: u16 = 0x38;
const PSP_CALL_DOS: u16 = 0x50;
const PSP_FCB_1: u16 = 0x5C;
const PSP_FCB_2: u16 = 0x6C;
const PSP_TAIL: u16 = 0x80;

/// How many handles a PSP's own table holds.
const HANDLE_COUNT: u16 = 20;

/// A program to be run: everything DOS needs, already read from the
/// drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Program {
    /// The full path it came from, with its drive: `C:\GAMES\ROGUE.COM`.
    pub path: String,
    /// The name without the extension, for the memory block's header.
    pub name: String,
    /// The bytes of the file.
    pub image: Vec<u8>,
    /// What followed the program's name on the command line.
    pub tail: Vec<u8>,
    /// The variables for its environment, each ending in a zero, or
    /// `None` for the ones DOS gives a program it starts itself.
    pub variables: Option<Vec<u8>>,
    /// The two file control blocks for its PSP, or `None` for blank
    /// ones.
    pub fcbs: Option<[[u8; FCB_SIZE]; 2]>,
}

/// How much of a file control block is kept in the PSP.
pub(super) const FCB_SIZE: usize = 16;

/// The size of the part of an `.EXE` header that DOS reads.
const EXE_HEADER: usize = 0x1C;

/// The size of the pages an `.EXE` header counts the file in.
const EXE_PAGE: usize = 512;

/// The most paragraphs a program and the memory it insists on can
/// come to and still be sure to fit when memory is empty: all there
/// is, less room for the environment and the headers of two blocks.
const LARGEST_NEED: usize = (arena::END - arena::START) as usize - 0x20;

/// What an `.EXE` file's header says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Exe {
    /// Where in the file the program itself is.
    module: Range<usize>,
    /// The places in the program that hold a segment number, each a
    /// segment and an offset.
    relocations: Vec<(u16, u16)>,
    /// The least and the most memory to give it past the program, in
    /// paragraphs.
    least: u16,
    most: u16,
    stack_segment: u16,
    stack_pointer: u16,
    code_segment: u16,
    instruction_pointer: u16,
}

/// The two kinds of program.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Com,
    Exe(Exe),
}

/// Works out which kind of program a file is, and reads its header if
/// it has one.
fn kind(image: &[u8]) -> Result<Kind, DosError> {
    if !(image.starts_with(b"MZ") || image.starts_with(b"ZM")) {
        return Ok(Kind::Com);
    }
    if image.len() < EXE_HEADER {
        return Err(DosError::InvalidFormat);
    }
    let word = |offset: usize| u16::from_le_bytes([image[offset], image[offset + 1]]);
    let last_page = usize::from(word(0x02));
    let pages = usize::from(word(0x04));
    let header = usize::from(word(0x08)) * 16;

    // The file's length is its pages, less the unused part of the
    // last one.
    let mut length = pages * EXE_PAGE;
    if last_page != 0 {
        length = length.saturating_sub(EXE_PAGE.saturating_sub(last_page));
    }
    if header < EXE_HEADER || header > image.len() || length < header {
        return Err(DosError::InvalidFormat);
    }
    // A file cut short is loaded as far as it goes, as a real DOS
    // loads whatever it manages to read.
    let module = header..length.min(image.len());

    let table = usize::from(word(0x18));
    let relocations = (0..usize::from(word(0x06)))
        .map(|entry| {
            let at = table + entry * 4;
            let bytes = image.get(at..at + 4).ok_or(DosError::InvalidFormat)?;
            Ok((
                u16::from_le_bytes([bytes[2], bytes[3]]),
                u16::from_le_bytes([bytes[0], bytes[1]]),
            ))
        })
        .collect::<Result<Vec<_>, DosError>>()?;

    Ok(Kind::Exe(Exe {
        module,
        relocations,
        least: word(0x0A),
        most: word(0x0C),
        stack_segment: word(0x0E),
        stack_pointer: word(0x10),
        code_segment: word(0x16),
        instruction_pointer: word(0x14),
    }))
}

impl Exe {
    /// How many paragraphs the program takes up, with its PSP.
    fn paragraphs(&self) -> usize {
        usize::from(PSP_SIZE / 16) + self.module.len().div_ceil(16)
    }
}

/// Copies bytes into memory, as a program's own writes would go: what
/// lands on ROM is dropped.
fn copy(mem: &mut Memory, address: u32, bytes: &[u8]) {
    for (place, byte) in bytes.iter().enumerate() {
        mem.write_u8(address.wrapping_add(place as u32), *byte);
    }
}

/// Puts a program file's contents in memory at a segment, without a
/// PSP, as function 4Bh does for an overlay.
///
/// An `.EXE` file's program goes in without its header, and `factor`
/// is added to every segment number in it. Any other file goes in
/// whole.
pub(super) fn place(
    mem: &mut Memory,
    image: &[u8],
    segment: u16,
    factor: u16,
) -> Result<(), DosError> {
    match kind(image)? {
        Kind::Com => copy(mem, physical_address(segment, 0), image),
        Kind::Exe(exe) => place_exe(mem, image, &exe, segment, factor),
    }
    Ok(())
}

fn place_exe(mem: &mut Memory, image: &[u8], exe: &Exe, segment: u16, factor: u16) {
    copy(
        mem,
        physical_address(segment, 0),
        &image[exe.module.clone()],
    );
    for (relocation_segment, offset) in &exe.relocations {
        let at = physical_address(segment.wrapping_add(*relocation_segment), *offset);
        mem.write_u16(at, mem.read_u16(at).wrapping_add(factor));
    }
}

/// Makes sure a file is a program DOS can load: an `.EXE` file with a
/// header that makes sense, or anything else small enough to be a
/// `.COM` file. Either must be able to fit in memory when memory is
/// empty.
///
/// A file that starts with `MZ` is an `.EXE` program whatever its name
/// says.
pub(super) fn check(image: &[u8]) -> Result<(), DosError> {
    match kind(image)? {
        Kind::Com if image.len() > COM_LIMIT => Err(DosError::InsufficientMemory),
        Kind::Exe(exe) if exe.paragraphs() + usize::from(exe.least) > LARGEST_NEED => {
            Err(DosError::InsufficientMemory)
        }
        _ => Ok(()),
    }
}

/// The environment a program is given: its variables, then a count of
/// one, then the path the program was loaded from.
fn environment(program: &Program) -> Vec<u8> {
    let mut bytes = match &program.variables {
        Some(variables) => variables.clone(),
        None => {
            let drive = program.path.chars().next().unwrap_or('C');
            format!("PATH={drive}:\\\0").into_bytes()
        }
    };
    // With no variables at all, there is still one empty string.
    if bytes.is_empty() {
        bytes.push(0);
    }
    // An empty string ends the variables.
    bytes.push(0);
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(program.path.as_bytes());
    bytes.push(0);
    bytes
}

/// Loads a program into memory and points the processor at its first
/// instruction. Returns the segment of its PSP.
///
/// `parent` is the PSP of the program starting this one, or `None` if
/// DOS itself is. The new program returns to wherever interrupt 22h
/// points when this is called.
pub(super) fn load(
    cpu: &mut Cpu,
    mem: &mut Memory,
    program: &Program,
    parent: Option<u16>,
) -> Result<u16, DosError> {
    let kind = kind(&program.image)?;
    check(&program.image)?;

    let environment = environment(program);
    let paragraphs = environment.len().div_ceil(16) as u16;
    let environment_segment =
        arena::allocate(mem, paragraphs, arena::DOS).map_err(|shortage| shortage.error)?;

    // A .COM program gets all the memory there is. An .EXE program
    // says how much it needs past its own size and how much it would
    // like, and gets as much of what it would like as there is.
    let (needed, wanted) = match &kind {
        Kind::Com => (
            (usize::from(PSP_SIZE) + program.image.len() + COM_STACK).div_ceil(16),
            usize::from(u16::MAX),
        ),
        Kind::Exe(exe) => (
            exe.paragraphs() + usize::from(exe.least),
            exe.paragraphs() + usize::from(exe.most.max(exe.least)),
        ),
    };
    let largest = match arena::largest_free(mem) {
        Ok(largest) => largest,
        Err(error) => {
            let _ = arena::free(mem, environment_segment);
            return Err(error);
        }
    };
    if usize::from(largest) < needed {
        arena::free(mem, environment_segment)?;
        return Err(DosError::InsufficientMemory);
    }
    let size = usize::from(largest).min(wanted) as u16;
    let psp = match arena::allocate(mem, size, arena::DOS) {
        Ok(segment) => segment,
        Err(shortage) => {
            arena::free(mem, environment_segment)?;
            return Err(shortage.error);
        }
    };
    arena::set_owner(mem, environment_segment, psp)?;
    arena::set_owner(mem, psp, psp)?;
    arena::set_name(mem, psp, &program.name);

    mem.load(physical_address(environment_segment, 0), &environment);
    write_psp(
        mem,
        psp,
        size,
        environment_segment,
        parent.unwrap_or(psp),
        &program.tail,
    );
    if let Some(fcbs) = &program.fcbs {
        mem.load(physical_address(psp, PSP_FCB_1), &fcbs[0]);
        mem.load(physical_address(psp, PSP_FCB_2), &fcbs[1]);
    }

    for register in [
        Reg16::AX,
        Reg16::BX,
        Reg16::CX,
        Reg16::DX,
        Reg16::SI,
        Reg16::DI,
        Reg16::BP,
    ] {
        cpu.regs.set16(register, 0);
    }
    cpu.regs.set_seg(SegReg::DS, psp);
    cpu.regs.set_seg(SegReg::ES, psp);
    cpu.flags = Flags::IF;

    match &kind {
        Kind::Com => {
            mem.load(physical_address(psp, PSP_SIZE), &program.image);

            // The stack starts at the top of the segment, or at the
            // top of the program's memory if that comes first, with a
            // zero on it. A program that ends with a plain return goes
            // to offset 0 of its PSP, where the INT 20h is.
            let top = if size >= 0x1000 { 0u16 } else { size * 16 };
            let stack = top.wrapping_sub(2);
            mem.write_u16(physical_address(psp, stack), 0);

            cpu.regs.set_seg(SegReg::CS, psp);
            cpu.regs.set_seg(SegReg::SS, psp);
            cpu.regs.set16(Reg16::SP, stack);
            cpu.ip = PSP_SIZE;
        }
        Kind::Exe(exe) => {
            // The program goes right after the PSP, and every segment
            // number in it is moved up by where that is.
            let start = psp + PSP_SIZE / 16;
            place_exe(mem, &program.image, exe, start, start);

            cpu.regs
                .set_seg(SegReg::CS, start.wrapping_add(exe.code_segment));
            cpu.regs
                .set_seg(SegReg::SS, start.wrapping_add(exe.stack_segment));
            cpu.regs.set16(Reg16::SP, exe.stack_pointer);
            cpu.ip = exe.instruction_pointer;
        }
    }
    Ok(psp)
}

/// The registers DOS keeps for a program while one it started runs,
/// in the order they go on its stack.
const KEPT: [Reg16; 7] = [
    Reg16::AX,
    Reg16::BX,
    Reg16::CX,
    Reg16::DX,
    Reg16::SI,
    Reg16::DI,
    Reg16::BP,
];

/// Sets a program aside while one it started runs.
///
/// `cpu` is the processor as the program's call to DOS left it, with
/// the return address and flags on the stack. The program's registers
/// and its disk transfer area go on the stack under those, and where
/// the stack then is goes in the PSP.
pub(super) fn suspend(cpu: &Cpu, mem: &mut Memory, psp: u16, dta: (u16, u16)) {
    let segment = cpu.regs.seg(SegReg::SS);
    let mut pointer = cpu.regs.get16(Reg16::SP);
    let words = KEPT
        .iter()
        .map(|register| cpu.regs.get16(*register))
        .chain([
            cpu.regs.seg(SegReg::DS),
            cpu.regs.seg(SegReg::ES),
            dta.1,
            dta.0,
        ]);
    for word in words {
        pointer = pointer.wrapping_sub(2);
        mem.write_u16(physical_address(segment, pointer), word);
    }
    mem.write_u16(physical_address(psp, PSP_STACK), pointer);
    mem.write_u16(physical_address(psp, PSP_STACK + 2), segment);
}

/// Picks a program up again when the one it started has ended, which
/// [`end`] has just seen to. Its registers come back off its stack,
/// the stack is left as its call to DOS found it, and the carry flag
/// is clear to say the call worked. Returns where its disk transfer
/// area was.
pub(super) fn resume(cpu: &mut Cpu, mem: &Memory, psp: u16) -> (u16, u16) {
    let segment = mem.read_u16(physical_address(psp, PSP_STACK + 2));
    let mut pointer = mem.read_u16(physical_address(psp, PSP_STACK));
    let mut pop = || {
        let word = mem.read_u16(physical_address(segment, pointer));
        pointer = pointer.wrapping_add(2);
        word
    };

    let dta_segment = pop();
    let dta_offset = pop();
    cpu.regs.set_seg(SegReg::ES, pop());
    cpu.regs.set_seg(SegReg::DS, pop());
    for register in KEPT.iter().rev() {
        cpu.regs.set16(*register, pop());
    }
    // The return address is where interrupt 22h already points, so
    // only the flags are wanted from what the call left.
    pop();
    pop();
    let mut flags = Flags::from_image(pop());
    flags.remove(Flags::CF);

    cpu.regs.set_seg(SegReg::SS, segment);
    cpu.regs.set16(Reg16::SP, pointer);
    cpu.flags = flags;
    (dta_segment, dta_offset)
}

/// Fills in a program's PSP.
fn write_psp(mem: &mut Memory, psp: u16, size: u16, environment: u16, parent: u16, tail: &[u8]) {
    let at = |offset: u16| physical_address(psp, offset);
    for offset in 0..PSP_SIZE {
        mem.write_u8(at(offset), 0);
    }

    // INT 20h.
    mem.load(at(0), &[0xCD, 0x20]);
    mem.write_u16(at(PSP_MEMORY_END), psp.wrapping_add(size));

    // The three vectors DOS puts back when the program ends, as they
    // are now.
    for (offset, interrupt) in [
        (PSP_TERMINATE, 0x22),
        (PSP_CTRL_BREAK, 0x23),
        (PSP_CRITICAL_ERROR, 0x24),
    ] {
        let (segment, routine) = rom::vector(mem, interrupt);
        mem.write_u16(at(offset), routine);
        mem.write_u16(at(offset + 2), segment);
    }

    mem.write_u16(at(PSP_PARENT), parent);
    for handle in 0..HANDLE_COUNT {
        mem.write_u8(at(PSP_HANDLES + handle), 0xFF);
    }
    mem.write_u16(at(PSP_ENVIRONMENT), environment);
    mem.write_u16(at(PSP_HANDLE_COUNT), HANDLE_COUNT);
    mem.write_u16(at(PSP_HANDLE_TABLE), PSP_HANDLES);
    mem.write_u16(at(PSP_HANDLE_TABLE + 2), psp);
    mem.write_u16(at(PSP_PREVIOUS), 0xFFFF);
    mem.write_u16(at(PSP_PREVIOUS + 2), 0xFFFF);

    // INT 21h, RETF.
    mem.load(at(PSP_CALL_DOS), &[0xCD, 0x21, 0xCB]);

    // A blank file control block: no drive, and a name of spaces.
    for fcb in [PSP_FCB_1, PSP_FCB_2] {
        mem.load(at(fcb + 1), &[b' '; 11]);
    }

    let tail = &tail[..tail.len().min(TAIL_LIMIT)];
    mem.write_u8(at(PSP_TAIL), tail.len() as u8);
    mem.load(at(PSP_TAIL + 1), tail);
    mem.write_u8(at(PSP_TAIL + 1 + tail.len() as u16), 0x0D);
}

/// The stack DOS itself runs on when no program is: the one the BIOS
/// set up to start the machine with.
pub(super) const DOS_STACK_SEGMENT: u16 = 0x0030;
pub(super) const DOS_STACK_TOP: u16 = 0x0100;

/// Ends the program whose PSP is at a segment: puts back the three
/// vectors its PSP saved, frees its memory, and sends the processor to
/// where interrupt 22h then points. Returns the PSP of the program
/// that started it, or `None` if DOS did.
pub(super) fn end(cpu: &mut Cpu, mem: &mut Memory, psp: u16) -> Option<u16> {
    for (offset, interrupt) in [
        (PSP_TERMINATE, 0x22),
        (PSP_CTRL_BREAK, 0x23),
        (PSP_CRITICAL_ERROR, 0x24),
    ] {
        let routine = mem.read_u16(physical_address(psp, offset));
        let segment = mem.read_u16(physical_address(psp, offset + 2));
        rom::set_vector(mem, interrupt, segment, routine);
    }
    let parent = mem.read_u16(physical_address(psp, PSP_PARENT));

    // A program that has damaged the chain of memory blocks has left
    // nothing that can be freed. It still ends.
    let _ = arena::free_all(mem, psp);

    let (segment, routine) = rom::vector(mem, 0x22);
    cpu.regs.set_seg(SegReg::CS, segment);
    cpu.ip = routine;
    cpu.regs.set_seg(SegReg::SS, DOS_STACK_SEGMENT);
    cpu.regs.set16(Reg16::SP, DOS_STACK_TOP);
    cpu.flags = Flags::IF;

    (parent != psp).then_some(parent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// A program that does nothing but end.
    const IMAGE: [u8; 5] = [0xB8, 0x2A, 0x4C, 0xCD, 0x21];

    fn program(image: &[u8], tail: &[u8]) -> Program {
        Program {
            path: "C:\\GAMES\\ROGUE.COM".into(),
            name: "ROGUE".into(),
            image: image.to_vec(),
            tail: tail.to_vec(),
            variables: None,
            fcbs: None,
        }
    }

    /// A machine's memory with DOS's vectors and an empty arena, and a
    /// processor.
    fn machine() -> (Cpu, Memory) {
        let mut mem = Memory::new();
        rom::set_up_vectors(&mut mem);
        arena::init(&mut mem);
        (Cpu::new(CpuModel::Intel8088), mem)
    }

    /// The same with the program loaded, and the segment of its PSP.
    fn loaded(tail: &[u8]) -> (Cpu, Memory, u16) {
        let (mut cpu, mut mem) = machine();
        let psp = load(&mut cpu, &mut mem, &program(&IMAGE, tail), None).unwrap();
        (cpu, mem, psp)
    }

    fn bytes(mem: &Memory, segment: u16, offset: u16, count: u16) -> Vec<u8> {
        (0..count)
            .map(|i| mem.read_u8(physical_address(segment, offset + i)))
            .collect()
    }

    fn word(mem: &Memory, segment: u16, offset: u16) -> u16 {
        mem.read_u16(physical_address(segment, offset))
    }

    #[test]
    fn a_file_that_starts_with_mz_is_an_exe_whatever_it_is_called() {
        assert!(matches!(
            kind(&exe_file(&[0x90], &[], Header::default())),
            Ok(Kind::Exe(_))
        ));
        let mut backward = exe_file(&[0x90], &[], Header::default());
        backward[..2].copy_from_slice(b"ZM");
        assert!(matches!(kind(&backward), Ok(Kind::Exe(_))));
        assert_eq!(kind(b"M"), Ok(Kind::Com));
        assert_eq!(kind(b""), Ok(Kind::Com));
        assert_eq!(kind(&IMAGE), Ok(Kind::Com));
    }

    // --- .EXE files ---

    /// The fields of an `.EXE` header a test might want to set.
    #[derive(Default, Clone, Copy)]
    struct Header {
        least: u16,
        most: u16,
        stack_segment: u16,
        stack_pointer: u16,
        code_segment: u16,
        instruction_pointer: u16,
    }

    /// Builds an `.EXE` file around a program and its relocations,
    /// each a segment and an offset.
    fn exe_file(module: &[u8], relocations: &[(u16, u16)], header: Header) -> Vec<u8> {
        let header_size = (EXE_HEADER + relocations.len() * 4).next_multiple_of(16);
        let length = header_size + module.len();
        let mut image = vec![0; header_size];
        let mut put = |offset: usize, word: u16| {
            image[offset..offset + 2].copy_from_slice(&word.to_le_bytes());
        };
        put(0x00, u16::from_le_bytes(*b"MZ"));
        put(0x02, (length % EXE_PAGE) as u16);
        put(0x04, length.div_ceil(EXE_PAGE) as u16);
        put(0x06, relocations.len() as u16);
        put(0x08, (header_size / 16) as u16);
        put(0x0A, header.least);
        put(0x0C, header.most);
        put(0x0E, header.stack_segment);
        put(0x10, header.stack_pointer);
        put(0x14, header.instruction_pointer);
        put(0x16, header.code_segment);
        put(0x18, EXE_HEADER as u16);
        for (entry, (segment, offset)) in relocations.iter().enumerate() {
            put(EXE_HEADER + entry * 4, *offset);
            put(EXE_HEADER + entry * 4 + 2, *segment);
        }
        image.extend_from_slice(module);
        image
    }

    /// A program of two segments. The first is 16 bytes of code that
    /// holds the number of the second, at offset 1. The second is
    /// data, and holds the number of the first, at offset 2.
    fn two_segments() -> Vec<u8> {
        let mut module = vec![0x90; 0x20];
        module[0x01..0x03].copy_from_slice(&0x0001u16.to_le_bytes());
        module[0x12..0x14].copy_from_slice(&0x0000u16.to_le_bytes());
        exe_file(
            &module,
            &[(0x0000, 0x0001), (0x0001, 0x0002)],
            Header {
                least: 0x10,
                most: 0x40,
                stack_segment: 0x0002,
                stack_pointer: 0x0080,
                code_segment: 0x0000,
                instruction_pointer: 0x0004,
            },
        )
    }

    fn load_exe(image: &[u8]) -> (Cpu, Memory, u16) {
        let (mut cpu, mut mem) = machine();
        let psp = load(&mut cpu, &mut mem, &program(image, b" /X"), None).unwrap();
        (cpu, mem, psp)
    }

    #[test]
    fn an_exe_goes_right_after_its_psp_without_its_header() {
        let (_, mem, psp) = load_exe(&two_segments());
        let start = psp + 0x10;
        assert_eq!(bytes(&mem, start, 0x00, 1), [0x90]);
        assert_eq!(bytes(&mem, start, 0x03, 13), [0x90; 13]);
        // It has a PSP like any program.
        assert_eq!(bytes(&mem, psp, 0x00, 2), [0xCD, 0x20]);
        assert_eq!(bytes(&mem, psp, 0x80, 5), b"\x03 /X\r");
    }

    #[test]
    fn every_segment_number_in_an_exe_is_moved_to_where_it_was_loaded() {
        let (_, mem, psp) = load_exe(&two_segments());
        let start = psp + 0x10;
        // The code's word named segment 1, and the data's named
        // segment 0.
        assert_eq!(word(&mem, start, 0x01), start + 1);
        assert_eq!(word(&mem, start + 1, 0x02), start);
    }

    #[test]
    fn an_exe_starts_where_its_header_says() {
        let (cpu, _, psp) = load_exe(&two_segments());
        let start = psp + 0x10;
        assert_eq!(cpu.regs.seg(SegReg::CS), start);
        assert_eq!(cpu.ip, 0x0004);
        assert_eq!(cpu.regs.seg(SegReg::SS), start + 2);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0080);
        // The two data segments point at the PSP, which is how the
        // program finds it.
        assert_eq!(cpu.regs.seg(SegReg::DS), psp);
        assert_eq!(cpu.regs.seg(SegReg::ES), psp);
        assert_eq!(cpu.flags, Flags::IF);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0);
    }

    #[test]
    fn an_exe_gets_the_memory_it_would_like_and_no_more() {
        let (_, mem, psp) = load_exe(&two_segments());
        // A PSP, two paragraphs of program, and 40h more.
        let chain = arena::blocks(&mem).unwrap();
        assert_eq!(chain[1].segment(), psp);
        assert_eq!(chain[1].size, 0x10 + 2 + 0x40);
        assert_eq!(word(&mem, psp, 0x02), psp + 0x52);
        // The rest is free for it to ask for.
        assert_eq!(chain[2].owner, 0);
    }

    #[test]
    fn an_exe_that_would_like_everything_gets_everything() {
        let image = exe_file(
            &[0x90; 16],
            &[],
            Header {
                most: 0xFFFF,
                ..Header::default()
            },
        );
        let (_, mem, psp) = load_exe(&image);
        let chain = arena::blocks(&mem).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(word(&mem, psp, 0x02), 0xA000);
    }

    #[test]
    fn an_exe_settles_for_what_there_is_if_it_is_enough() {
        let (mut cpu, mut mem) = machine();
        // Leave 30h paragraphs free: enough for the 22h it needs, and
        // not for the 52h it would like.
        let filler = arena::largest_free(&mut mem).unwrap() - 0x30 - 4;
        arena::allocate(&mut mem, filler, arena::DOS).unwrap();
        let psp = load(&mut cpu, &mut mem, &program(&two_segments(), b""), None).unwrap();
        assert_eq!(arena::blocks(&mem).unwrap().last().unwrap().size, 0x30);
        assert_eq!(word(&mem, psp, 0x02), psp + 0x30);
    }

    #[test]
    fn an_exe_does_not_load_into_less_than_it_needs() {
        let (mut cpu, mut mem) = machine();
        // Leave 20h paragraphs free, two short.
        let filler = arena::largest_free(&mut mem).unwrap() - 0x20 - 4;
        arena::allocate(&mut mem, filler, arena::DOS).unwrap();
        let free = arena::largest_free(&mut mem).unwrap();
        let result = load(&mut cpu, &mut mem, &program(&two_segments(), b""), None);
        assert_eq!(result, Err(DosError::InsufficientMemory));
        // The environment was given back.
        assert_eq!(arena::largest_free(&mut mem), Ok(free));
    }

    #[test]
    fn an_exe_whose_most_is_less_than_its_least_gets_its_least() {
        let image = exe_file(
            &[0x90; 16],
            &[],
            Header {
                least: 0x20,
                most: 0x08,
                ..Header::default()
            },
        );
        let (_, mem, _) = load_exe(&image);
        assert_eq!(arena::blocks(&mem).unwrap()[1].size, 0x10 + 1 + 0x20);
    }

    #[test]
    fn an_exe_can_be_far_bigger_than_a_segment() {
        let mut module = vec![0x11; 0x18000];
        module[0x17FFF] = 0x77;
        let (_, mem, psp) = load_exe(&exe_file(&module, &[], Header::default()));
        assert_eq!(mem.read_u8(physical_address(psp + 0x10, 0) + 0x17FFF), 0x77);
    }

    #[test]
    fn a_header_that_makes_no_sense_is_refused() {
        let good = two_segments();

        // Too short to hold a header at all.
        assert_eq!(kind(&good[..0x1B]), Err(DosError::InvalidFormat));

        // A header that says it is longer than the file.
        let mut long_header = good.clone();
        long_header[0x08..0x0A].copy_from_slice(&0x1000u16.to_le_bytes());
        assert_eq!(kind(&long_header), Err(DosError::InvalidFormat));

        // A header too small to be one.
        let mut no_header = good.clone();
        no_header[0x08..0x0A].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(kind(&no_header), Err(DosError::InvalidFormat));

        // A file that says it ends before its header does.
        let mut no_pages = good.clone();
        no_pages[0x04..0x06].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(kind(&no_pages), Err(DosError::InvalidFormat));

        // Relocations that are not in the file.
        let mut no_table = good.clone();
        no_table[0x18..0x1A].copy_from_slice(&0xFFF0u16.to_le_bytes());
        assert_eq!(kind(&no_table), Err(DosError::InvalidFormat));

        assert_eq!(check(&long_header), Err(DosError::InvalidFormat));
    }

    #[test]
    fn a_last_page_of_zero_bytes_means_a_whole_page() {
        let image = exe_file(&[0x90; EXE_PAGE - 0x20], &[], Header::default());
        assert_eq!(word_of(&image, 0x02), 0);
        let Ok(Kind::Exe(exe)) = kind(&image) else {
            panic!("not an .EXE file");
        };
        assert_eq!(exe.module, 0x20..EXE_PAGE);
    }

    /// A header for a program that wants some memory past its end,
    /// so that what follows it in memory is its own.
    fn roomy() -> Header {
        Header {
            most: 0x10,
            ..Header::default()
        }
    }

    fn word_of(image: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes([image[offset], image[offset + 1]])
    }

    #[test]
    fn what_follows_the_program_in_the_file_is_not_loaded() {
        // Debugging information is often tacked on after the part the
        // header counts.
        let mut image = exe_file(&[0x90; 16], &[], roomy());
        image.extend_from_slice(&[0xEE; 64]);
        let (_, mem, psp) = load_exe(&image);
        assert_eq!(bytes(&mem, psp + 0x10, 0x10, 4), [0; 4]);
    }

    #[test]
    fn a_file_cut_short_is_loaded_as_far_as_it_goes() {
        let mut image = exe_file(&[0x90; 64], &[], roomy());
        image.truncate(image.len() - 32);
        let (_, mem, psp) = load_exe(&image);
        assert_eq!(bytes(&mem, psp + 0x10, 0x1F, 2), [0x90, 0x00]);
    }

    #[test]
    fn an_exe_that_needs_more_than_there_is_fails_the_check() {
        let greedy = exe_file(
            &[0x90; 16],
            &[],
            Header {
                least: 0xF000,
                ..Header::default()
            },
        );
        assert_eq!(check(&greedy), Err(DosError::InsufficientMemory));
        assert_eq!(check(&two_segments()), Ok(()));
    }

    #[test]
    fn a_program_can_be_handed_its_environment_and_file_control_blocks() {
        let (mut cpu, mut mem) = machine();
        let given = Program {
            variables: Some(b"A=1\0B=2\0".to_vec()),
            fcbs: Some([[0x11; FCB_SIZE], [0x22; FCB_SIZE]]),
            ..program(&IMAGE, b"")
        };
        let psp = load(&mut cpu, &mut mem, &given, None).unwrap();
        let environment = word(&mem, psp, 0x2C);
        let expected = b"A=1\0B=2\0\0\x01\0C:\\GAMES\\ROGUE.COM\0";
        assert_eq!(bytes(&mem, environment, 0, expected.len() as u16), expected);
        assert_eq!(bytes(&mem, psp, 0x5C, 16), [0x11; 16]);
        assert_eq!(bytes(&mem, psp, 0x6C, 16), [0x22; 16]);
    }

    #[test]
    fn a_program_handed_no_variables_still_has_an_environment() {
        let (mut cpu, mut mem) = machine();
        let given = Program {
            variables: Some(Vec::new()),
            ..program(&IMAGE, b"")
        };
        let psp = load(&mut cpu, &mut mem, &given, None).unwrap();
        let environment = word(&mem, psp, 0x2C);
        assert_eq!(bytes(&mem, environment, 0, 4), [0, 0, 1, 0]);
    }

    #[test]
    fn a_program_set_aside_comes_back_as_it_was() {
        let (mut cpu, mut mem, psp) = loaded(b"");
        // As its call to DOS leaves it: a return address and flags on
        // its stack.
        cpu.regs.set16(Reg16::SP, 0x8000);
        mem.write_u16(physical_address(psp, 0x8000), 0x0102);
        mem.write_u16(physical_address(psp, 0x8002), psp);
        mem.write_u16(
            physical_address(psp, 0x8004),
            (Flags::CF | Flags::ZF).image(),
        );
        for (place, register) in KEPT.iter().enumerate() {
            cpu.regs.set16(*register, 0x1000 + place as u16);
        }
        cpu.regs.set_seg(SegReg::ES, 0x5555);
        let before = cpu.clone();

        suspend(&cpu, &mut mem, psp, (0x1234, 0x5678));
        // Eleven words went on the stack, and the PSP says where.
        assert_eq!(word(&mem, psp, 0x2E), 0x8000 - 22);
        assert_eq!(word(&mem, psp, 0x30), psp);

        let mut after = Cpu::new(CpuModel::Intel8088);
        assert_eq!(resume(&mut after, &mem, psp), (0x1234, 0x5678));
        for register in KEPT {
            assert_eq!(after.regs.get16(register), before.regs.get16(register));
        }
        assert_eq!(after.regs.seg(SegReg::DS), psp);
        assert_eq!(after.regs.seg(SegReg::ES), 0x5555);
        assert_eq!(after.regs.seg(SegReg::SS), psp);
        // The stack is past what the call left, and of the flags the
        // call left, carry is cleared.
        assert_eq!(after.regs.get16(Reg16::SP), 0x8006);
        assert_eq!(after.flags, Flags::ZF);
    }

    #[test]
    fn a_com_program_must_leave_room_for_its_psp_and_a_stack() {
        assert_eq!(COM_LIMIT, 65_024);
        assert_eq!(check(&vec![0x90; COM_LIMIT]), Ok(()));
        assert_eq!(
            check(&vec![0x90; COM_LIMIT + 1]),
            Err(DosError::InsufficientMemory)
        );
    }

    #[test]
    fn a_program_gets_an_environment_and_then_all_the_memory_there_is() {
        let (_, mem, psp) = loaded(b"");

        // The environment is 31 bytes, so two paragraphs, at the
        // bottom. The program's block follows and runs to the top.
        let chain = arena::blocks(&mem).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!((chain[0].segment(), chain[0].size), (0x1001, 2));
        assert_eq!(chain[0].owner, psp);
        assert_eq!(psp, 0x1004);
        assert_eq!((chain[1].segment(), chain[1].size), (psp, 0xA000 - psp));
        assert_eq!(chain[1].owner, psp);
        assert!(chain[1].last);
        // The program's name is in its block's header.
        assert_eq!(bytes(&mem, psp - 1, 8, 8), b"ROGUE\0\0\0");
    }

    #[test]
    fn the_environment_holds_a_path_and_where_the_program_came_from() {
        let (_, mem, psp) = loaded(b"");

        let environment = word(&mem, psp, 0x2C);
        assert_eq!(environment, 0x1001);
        let expected = b"PATH=C:\\\0\0\x01\0C:\\GAMES\\ROGUE.COM\0";
        assert_eq!(bytes(&mem, environment, 0, expected.len() as u16), expected);
    }

    #[test]
    fn the_image_goes_right_after_the_psp() {
        let (_, mem, psp) = loaded(b"");
        assert_eq!(bytes(&mem, psp, 0x100, 5), IMAGE);
    }

    #[test]
    fn the_processor_starts_at_the_first_byte_with_every_segment_at_the_psp() {
        let (cpu, mem, psp) = loaded(b"");

        for segment in [SegReg::CS, SegReg::DS, SegReg::ES, SegReg::SS] {
            assert_eq!(cpu.regs.seg(segment), psp);
        }
        assert_eq!(cpu.ip, 0x0100);
        assert_eq!(cpu.flags, Flags::IF);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0);
        // The stack is at the top of the segment, with a zero on it.
        assert_eq!(cpu.regs.get16(Reg16::SP), 0xFFFE);
        assert_eq!(word(&mem, psp, 0xFFFE), 0);
    }

    #[test]
    fn the_registers_a_program_starts_with_do_not_depend_on_what_ran_before() {
        let (mut cpu, mut mem) = machine();
        for register in [Reg16::AX, Reg16::BX, Reg16::CX, Reg16::DX, Reg16::SI] {
            cpu.regs.set16(register, 0x5555);
        }
        cpu.flags = Flags::CF | Flags::DF;
        load(&mut cpu, &mut mem, &program(&IMAGE, b""), None).unwrap();
        for register in [Reg16::AX, Reg16::BX, Reg16::CX, Reg16::DX, Reg16::SI] {
            assert_eq!(cpu.regs.get16(register), 0);
        }
        assert_eq!(cpu.flags, Flags::IF);
    }

    #[test]
    fn the_psp_says_how_to_end_and_how_much_memory_there_is() {
        let (_, mem, psp) = loaded(b"");

        assert_eq!(bytes(&mem, psp, 0x00, 2), [0xCD, 0x20]);
        assert_eq!(word(&mem, psp, 0x02), 0xA000);
        assert_eq!(bytes(&mem, psp, 0x50, 3), [0xCD, 0x21, 0xCB]);
    }

    #[test]
    fn the_psp_keeps_the_three_vectors_to_put_back() {
        let (mut cpu, mut mem) = machine();
        rom::set_vector(&mut mem, 0x22, 0x1111, 0x2222);
        rom::set_vector(&mut mem, 0x23, 0x3333, 0x4444);
        rom::set_vector(&mut mem, 0x24, 0x5555, 0x6666);
        let psp = load(&mut cpu, &mut mem, &program(&IMAGE, b""), None).unwrap();

        assert_eq!(
            (word(&mem, psp, 0x0C), word(&mem, psp, 0x0A)),
            (0x1111, 0x2222)
        );
        assert_eq!(
            (word(&mem, psp, 0x10), word(&mem, psp, 0x0E)),
            (0x3333, 0x4444)
        );
        assert_eq!(
            (word(&mem, psp, 0x14), word(&mem, psp, 0x12)),
            (0x5555, 0x6666)
        );
    }

    #[test]
    fn a_program_dos_starts_is_its_own_parent() {
        let (_, mem, psp) = loaded(b"");
        assert_eq!(word(&mem, psp, 0x16), psp);
    }

    #[test]
    fn a_program_another_starts_has_that_one_as_its_parent() {
        let (mut cpu, mut mem) = machine();
        let psp = load(&mut cpu, &mut mem, &program(&IMAGE, b""), Some(0x0777)).unwrap();
        assert_eq!(word(&mem, psp, 0x16), 0x0777);
    }

    #[test]
    fn the_psp_has_a_table_of_twenty_handles_all_unused() {
        let (_, mem, psp) = loaded(b"");

        assert_eq!(bytes(&mem, psp, 0x18, 20), [0xFF; 20]);
        assert_eq!(word(&mem, psp, 0x32), 20);
        assert_eq!(
            (word(&mem, psp, 0x36), word(&mem, psp, 0x34)),
            (psp, 0x0018)
        );
        assert_eq!(
            (word(&mem, psp, 0x3A), word(&mem, psp, 0x38)),
            (0xFFFF, 0xFFFF)
        );
    }

    #[test]
    fn the_file_control_blocks_are_blank() {
        let (_, mem, psp) = loaded(b"");
        assert_eq!(bytes(&mem, psp, 0x5C, 12), b"\0           ");
        assert_eq!(bytes(&mem, psp, 0x6C, 12), b"\0           ");
    }

    #[test]
    fn the_command_tail_is_counted_and_ends_with_a_carriage_return() {
        let (_, mem, psp) = loaded(b" /A file.txt");
        assert_eq!(bytes(&mem, psp, 0x80, 14), b"\x0C /A file.txt\r");
    }

    #[test]
    fn an_empty_command_tail_is_a_count_of_zero_and_a_carriage_return() {
        let (_, mem, psp) = loaded(b"");
        assert_eq!(bytes(&mem, psp, 0x80, 2), [0x00, 0x0D]);
    }

    #[test]
    fn a_command_tail_fills_the_psp_and_goes_no_further() {
        let (_, mem, psp) = loaded(&[b'x'; 200]);
        assert_eq!(mem.read_u8(physical_address(psp, 0x80)), 126);
        assert_eq!(mem.read_u8(physical_address(psp, 0xFE)), b'x');
        assert_eq!(mem.read_u8(physical_address(psp, 0xFF)), 0x0D);
        // The first byte of the program is not written over.
        assert_eq!(mem.read_u8(physical_address(psp, 0x100)), 0xB8);
    }

    #[test]
    fn the_psp_is_cleared_of_whatever_was_in_memory() {
        let (mut cpu, mut mem) = machine();
        for address in 0x10000..0x11000 {
            mem.write_u8(address, 0xEE);
        }
        arena::init(&mut mem);
        let psp = load(&mut cpu, &mut mem, &program(&IMAGE, b""), None).unwrap();
        assert_eq!(bytes(&mem, psp, 0x05, 5), [0; 5]);
        assert_eq!(bytes(&mem, psp, 0x3C, 20), [0; 20]);
    }

    #[test]
    fn a_program_in_less_than_a_segment_has_its_stack_at_the_top_of_its_memory() {
        let (mut cpu, mut mem) = machine();
        // Leave 800h paragraphs, 32 KB, free at the top of memory.
        let filler = arena::largest_free(&mut mem).unwrap() - 0x800 - 4;
        arena::allocate(&mut mem, filler, arena::DOS).unwrap();
        let psp = load(&mut cpu, &mut mem, &program(&IMAGE, b""), None).unwrap();

        assert_eq!(arena::blocks(&mem).unwrap().last().unwrap().size, 0x800);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x7FFE);
        assert_eq!(word(&mem, psp, 0x7FFE), 0);
        assert_eq!(word(&mem, psp, 0x02), psp + 0x800);
    }

    #[test]
    fn a_program_that_does_not_fit_in_memory_is_not_loaded() {
        let (mut cpu, mut mem) = machine();
        let filler = arena::largest_free(&mut mem).unwrap() - 0x40;
        arena::allocate(&mut mem, filler, arena::DOS).unwrap();
        let before = arena::blocks(&mem).unwrap();

        // 1,000 bytes and the PSP and stack need more than the 3Ch
        // paragraphs the environment leaves.
        let result = load(&mut cpu, &mut mem, &program(&[0x90; 1000], b""), None);
        assert_eq!(result, Err(DosError::InsufficientMemory));
        // The environment was given back.
        assert_eq!(arena::largest_free(&mut mem), Ok(0x3F));
        assert_eq!(arena::blocks(&mem).unwrap(), before);
    }

    #[test]
    fn a_program_cannot_be_loaded_into_a_damaged_arena() {
        let (mut cpu, mut mem) = machine();
        mem.write_u8(0x10000, 0x00);
        let result = load(&mut cpu, &mut mem, &program(&IMAGE, b""), None);
        assert_eq!(result, Err(DosError::ArenaTrashed));
    }

    #[test]
    fn ending_a_program_frees_its_memory() {
        let (mut cpu, mut mem, psp) = loaded(b"");
        assert_eq!(end(&mut cpu, &mut mem, psp), None);
        assert_eq!(arena::largest_free(&mut mem), Ok(0x8FFF));
    }

    #[test]
    fn ending_a_program_puts_the_vectors_back_and_goes_where_22h_points() {
        let (mut cpu, mut mem) = machine();
        rom::set_vector(&mut mem, 0x22, 0x1111, 0x2222);
        rom::set_vector(&mut mem, 0x23, 0x3333, 0x4444);
        rom::set_vector(&mut mem, 0x24, 0x5555, 0x6666);
        let psp = load(&mut cpu, &mut mem, &program(&IMAGE, b""), None).unwrap();
        // The program takes all three over.
        for interrupt in 0x22..=0x24 {
            rom::set_vector(&mut mem, interrupt, psp, 0x0180);
        }

        end(&mut cpu, &mut mem, psp);

        assert_eq!(rom::vector(&mem, 0x22), (0x1111, 0x2222));
        assert_eq!(rom::vector(&mem, 0x23), (0x3333, 0x4444));
        assert_eq!(rom::vector(&mem, 0x24), (0x5555, 0x6666));
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x1111);
        assert_eq!(cpu.ip, 0x2222);
    }

    #[test]
    fn ending_a_program_leaves_the_processor_on_the_stack_dos_uses() {
        let (mut cpu, mut mem, psp) = loaded(b"");
        cpu.flags = Flags::DF;
        end(&mut cpu, &mut mem, psp);
        assert_eq!(cpu.regs.seg(SegReg::SS), 0x0030);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
        assert_eq!(cpu.flags, Flags::IF);
    }

    #[test]
    fn ending_a_program_says_who_started_it() {
        let (mut cpu, mut mem) = machine();
        let psp = load(&mut cpu, &mut mem, &program(&IMAGE, b""), Some(0x0777)).unwrap();
        assert_eq!(end(&mut cpu, &mut mem, psp), Some(0x0777));
    }

    #[test]
    fn a_program_that_damaged_the_arena_still_ends() {
        let (mut cpu, mut mem, psp) = loaded(b"");
        mem.write_u8(0x10000, 0x00);
        assert_eq!(end(&mut cpu, &mut mem, psp), None);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0xD000);
    }
}
