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
//! Not done yet: the far call to DOS at offset 5 that programs
//! brought over from CP/M use, and parsing the first two arguments
//! into the file control blocks.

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
const PSP_ENVIRONMENT: u16 = 0x2C;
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
}

/// Makes sure a file is a program this DOS can load.
///
/// A file that starts with `MZ` is an `.EXE` program whatever its name
/// says. Those cannot be loaded yet.
pub(super) fn check(image: &[u8]) -> Result<(), DosError> {
    if image.starts_with(b"MZ") || image.starts_with(b"ZM") {
        return Err(DosError::InvalidFormat);
    }
    if image.len() > COM_LIMIT {
        return Err(DosError::InsufficientMemory);
    }
    Ok(())
}

/// The environment a program is given: its variables, then a count of
/// one, then the path the program was loaded from.
fn environment(program: &Program) -> Vec<u8> {
    let drive = program.path.chars().next().unwrap_or('C');
    let mut bytes = format!("PATH={drive}:\\\0").into_bytes();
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
    check(&program.image)?;

    let environment = environment(program);
    let paragraphs = environment.len().div_ceil(16) as u16;
    let environment_segment =
        arena::allocate(mem, paragraphs, arena::DOS).map_err(|shortage| shortage.error)?;

    // A .COM program gets all the memory there is.
    let needed = (usize::from(PSP_SIZE) + program.image.len() + COM_STACK).div_ceil(16) as u16;
    let size = arena::largest_free(mem)?;
    let psp = match arena::allocate(mem, size.max(needed), arena::DOS) {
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
    mem.load(physical_address(psp, PSP_SIZE), &program.image);

    // The stack starts at the top of the segment, or at the top of the
    // program's memory if that comes first, with a zero on it. A
    // program that ends with a plain return goes to offset 0 of its
    // PSP, where the INT 20h is.
    let top = if size >= 0x1000 { 0u16 } else { size * 16 };
    let stack = top.wrapping_sub(2);
    mem.write_u16(physical_address(psp, stack), 0);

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
    for segment in [SegReg::CS, SegReg::DS, SegReg::ES, SegReg::SS] {
        cpu.regs.set_seg(segment, psp);
    }
    cpu.regs.set16(Reg16::SP, stack);
    cpu.ip = PSP_SIZE;
    cpu.flags = Flags::IF;
    Ok(psp)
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
    fn a_file_that_starts_with_mz_is_not_a_com_program() {
        assert_eq!(check(b"MZ\x90\x00"), Err(DosError::InvalidFormat));
        assert_eq!(check(b"ZM\x90\x00"), Err(DosError::InvalidFormat));
        assert_eq!(check(b"M"), Ok(()));
        assert_eq!(check(b""), Ok(()));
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
