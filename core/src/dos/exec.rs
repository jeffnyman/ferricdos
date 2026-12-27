//! One program starting another.
//!
//! Function 4Bh loads a program from a file. Asked one way, it runs
//! the program as a child of the one that asked, which waits until
//! the child ends and can then ask how it went. Asked another way, it
//! only puts the file's contents in memory the caller already owns,
//! which is how a large program brings in a piece of itself, an
//! overlay, when the piece is wanted. Both follow Ralf Brown's
//! Interrupt List:
//!
//! ```text
//! 4B00h  load a program and run it
//! 4B03h  load an overlay
//! 4Dh    get the return code of the program that last ended
//! ```
//!
//! To run a program, the caller points `DS:DX` at its path and `ES:BX`
//! at a block of four things:
//!
//! ```text
//! 00h  word   the segment of an environment to copy, or 0 to copy
//!             the caller's own
//! 02h  dword  where the command tail is: a length, then that many
//!             characters
//! 06h  dword  where the first file control block is
//! 0Ah  dword  where the second is
//! ```
//!
//! The child gets a copy of the environment, a PSP with the tail and
//! the two blocks in it, and the caller's open handles, so that a
//! caller that has pointed its standard output at a file hands that
//! on. The path has to say where the file is. Looking through the
//! directories in `PATH`, and trying `.COM` and `.EXE` on a bare
//! name, is the work of the command interpreter and not of DOS.
//!
//! The memory for the child has to be free. A `.COM` program is given
//! all of memory when it starts, so it has to give some back (function
//! 4Ah) before it can start anything, and one that forgets is told
//! there is not enough memory. That is as it is on a real machine.
//!
//! For an overlay, `ES:BX` points at two words: the segment to load
//! at, and the number to add to each segment number in the file.
//!
//! Left out: 4B01h, which loads a program without running it and is
//! for debuggers, and ending a program while keeping it in memory.

use super::{Dos, console, paths, program, rom};
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::host::{DosError, Host};
use crate::memory::{Memory, physical_address};

/// The most of an environment DOS will copy: the largest a real one
/// can be.
const LARGEST_ENVIRONMENT: u16 = 0x8000;

/// How a program ended, as function 4Dh reports it in `AH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    /// It asked to end.
    Normal = 0,
    /// Ctrl-C ended it.
    CtrlC = 1,
}

/// Function 4Bh. Returns `None` if a program was started, in which
/// case the processor is at its first instruction and there is
/// nothing to report to anyone yet.
pub(super) fn call(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    host: &mut Host,
) -> Option<Result<(), DosError>> {
    match cpu.regs.get8(Reg8::AL) {
        0 => run(dos, cpu, mem, host).err().map(Err),
        3 => Some(overlay(dos, cpu, mem, host)),
        _ => Some(Err(DosError::InvalidFunction)),
    }
}

/// Function 4Dh: returns the return code of the program that last
/// ended in `AL`, and how it ended in `AH`. The answer is given once.
/// After that it is zero.
pub(super) fn return_code(dos: &mut Dos, cpu: &mut Cpu) {
    cpu.regs
        .set16(Reg16::AX, std::mem::take(&mut dos.child_ended));
}

/// Reads the program file named at `DS:DX`. Returns its full path,
/// its name without the extension, and its contents.
fn read_program(
    dos: &Dos,
    cpu: &Cpu,
    mem: &Memory,
    host: &mut Host,
) -> Result<(String, String, Vec<u8>), DosError> {
    let text = paths::read(mem, cpu.regs.seg(SegReg::DS), cpu.regs.get16(Reg16::DX));
    if paths::device(&text).is_some() {
        return Err(DosError::FileNotFound);
    }
    let location = dos.directories.resolve(&text)?;
    let name = location
        .path
        .name()
        .ok_or(DosError::FileNotFound)?
        .base()
        .to_string();
    let drive = host
        .drive(location.letter())
        .ok_or(DosError::PathNotFound)?;
    let image = super::read_file(drive, &location.path)?;
    Ok((
        format!("{}:{}", location.letter(), location.path),
        name,
        image,
    ))
}

/// The variables of the environment at a segment: its strings, each
/// with the zero that ends it, up to the empty string that ends them
/// all.
fn variables(mem: &Memory, segment: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut at_start = true;
    for offset in 0..LARGEST_ENVIRONMENT {
        let byte = mem.read_u8(physical_address(segment, offset));
        if byte == 0 && at_start {
            break;
        }
        bytes.push(byte);
        at_start = byte == 0;
    }
    // An environment that never ended is cut off, and still ends.
    if !at_start {
        bytes.push(0);
    }
    bytes
}

/// Function 4B00h: loads the program named at `DS:DX` and runs it,
/// with what the block at `ES:BX` says to give it.
fn run(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory, host: &mut Host) -> Result<(), DosError> {
    let parent = dos.current_psp.ok_or(DosError::InvalidFunction)?;
    let (path, name, image) = read_program(dos, cpu, mem, host)?;

    let block = |offset: u16| {
        physical_address(
            cpu.regs.seg(SegReg::ES),
            cpu.regs.get16(Reg16::BX).wrapping_add(offset),
        )
    };
    let pointer = |offset: u16| (mem.read_u16(block(offset + 2)), mem.read_u16(block(offset)));
    let bytes = |(segment, offset): (u16, u16), count: u16| -> Vec<u8> {
        (0..count)
            .map(|place| mem.read_u8(physical_address(segment, offset.wrapping_add(place))))
            .collect()
    };

    let environment = match mem.read_u16(block(0)) {
        0 => mem.read_u16(physical_address(parent, program::PSP_ENVIRONMENT)),
        segment => segment,
    };
    let tail_at = pointer(0x02);
    let length = bytes(tail_at, 1)[0].min(program::TAIL_LIMIT as u8);
    let tail = bytes((tail_at.0, tail_at.1.wrapping_add(1)), u16::from(length));
    let mut fcbs = [[0; program::FCB_SIZE]; 2];
    for (fcb, offset) in fcbs.iter_mut().zip([0x06, 0x0A]) {
        fcb.copy_from_slice(&bytes(pointer(offset), program::FCB_SIZE as u16));
    }

    let child = program::Program {
        path,
        name,
        image,
        tail,
        // A program with no environment of its own hands on DOS's.
        variables: (environment != 0).then(|| variables(mem, environment)),
        fcbs: Some(fcbs),
    };
    program::check(&child.image)?;

    // The child returns to where the caller is now: the address this
    // call was made from, which is on the caller's stack. Interrupt
    // 22h has to point there before the child's PSP is filled in,
    // because the PSP takes a copy.
    let caller = cpu.clone();
    let frame = physical_address(cpu.regs.seg(SegReg::SS), cpu.regs.get16(Reg16::SP));
    let (return_to, return_segment) = (mem.read_u16(frame), mem.read_u16(frame + 2));
    let (old_segment, old_routine) = rom::vector(mem, 0x22);
    rom::set_vector(mem, 0x22, return_segment, return_to);

    let psp = match program::load(cpu, mem, &child, Some(parent)) {
        Ok(psp) => psp,
        Err(error) => {
            rom::set_vector(mem, 0x22, old_segment, old_routine);
            return Err(error);
        }
    };
    program::suspend(&caller, mem, parent, dos.searches.dta());
    dos.files.inherit(mem, parent, psp);
    dos.searches.set_dta(psp);
    dos.console = console::Console::default();
    dos.current_psp = Some(psp);
    Ok(())
}

/// Function 4B03h: puts the contents of the file named at `DS:DX` in
/// memory at the segment in the word at `ES:BX`. If it is an `.EXE`
/// file, the word after that is added to each segment number in it.
fn overlay(dos: &Dos, cpu: &Cpu, mem: &mut Memory, host: &mut Host) -> Result<(), DosError> {
    let (_, _, image) = read_program(dos, cpu, mem, host)?;
    let block = physical_address(cpu.regs.seg(SegReg::ES), cpu.regs.get16(Reg16::BX));
    let segment = mem.read_u16(block);
    let factor = mem.read_u16(block.wrapping_add(2));
    program::place(mem, &image, segment, factor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::Flags;
    use crate::dos::arena;
    use crate::dos::testing::{Machine, STACK};
    use crate::host::DosPath;

    /// Where the tests put the block that `ES:BX` points at, the
    /// command tail, and the two file control blocks.
    const BLOCK: u16 = 0x0300;
    const TAIL: u16 = 0x0320;
    const FCBS: u16 = 0x0340;

    /// A program that ends with code 7.
    const CHILD: [u8; 5] = [0xB8, 0x07, 0x4C, 0xCD, 0x21];

    /// The smallest `.EXE` file there is: a header, and a program of
    /// eight bytes that holds one segment number, at offset 2.
    fn exe() -> Vec<u8> {
        let mut image = vec![0; 0x20];
        image[..2].copy_from_slice(b"MZ");
        image[0x02..0x04].copy_from_slice(&0x28u16.to_le_bytes()); // bytes in the last page
        image[0x04..0x06].copy_from_slice(&1u16.to_le_bytes()); // pages
        image[0x06..0x08].copy_from_slice(&1u16.to_le_bytes()); // relocations
        image[0x08..0x0A].copy_from_slice(&2u16.to_le_bytes()); // header paragraphs
        image[0x18..0x1A].copy_from_slice(&0x1Cu16.to_le_bytes()); // relocation table
        image[0x1C..0x20].copy_from_slice(&[0x02, 0x00, 0x00, 0x00]); // 0000:0002
        image.extend_from_slice(&[0xEA, 0xEB, 0x05, 0x00, 0x90, 0x90, 0x90, 0x90]);
        image
    }

    /// A machine whose program has given back all but 4 KB of memory,
    /// with a child on its drive and a block ready at `ES:BX`.
    fn machine() -> Machine {
        let mut machine = Machine::new();
        let drive = machine.host.drive('C').unwrap();
        for (path, contents) in [("CHILD.COM", &CHILD[..]), ("OVERLAY.EXE", &exe())] {
            let path = DosPath::parse(path).unwrap();
            let file = drive
                .create(&path, crate::host::Attributes::empty())
                .unwrap();
            drive.write(file, contents).unwrap();
            drive.close(file);
        }
        arena::resize(&mut machine.mem, machine.psp, 0x100).unwrap();

        // An environment of the caller's own, a tail of " /A", and two
        // file control blocks that can be told apart.
        machine.poke(BLOCK, &[0; 14]);
        machine.poke(BLOCK + 0x02, &TAIL.to_le_bytes());
        machine.poke(BLOCK + 0x06, &FCBS.to_le_bytes());
        machine.poke(BLOCK + 0x0A, &(FCBS + 16).to_le_bytes());
        for offset in [0x04, 0x08, 0x0C] {
            let psp = machine.psp;
            machine.poke(BLOCK + offset, &psp.to_le_bytes());
        }
        machine.poke(TAIL, b"\x03 /A\r");
        machine.poke(FCBS, &[0x11; 16]);
        machine.poke(FCBS + 16, &[0x22; 16]);
        machine
    }

    impl Machine {
        /// Asks for a program to be run, with registers the caller
        /// will want back.
        fn exec(&mut self, path: &str) {
            self.path(path);
            self.cpu.regs.set_seg(SegReg::ES, self.psp);
            self.cpu.regs.set16(Reg16::BX, BLOCK);
            self.cpu.regs.set16(Reg16::CX, 0x1111);
            self.cpu.regs.set16(Reg16::SI, 0x2222);
            self.cpu.regs.set16(Reg16::BP, 0x3333);
            self.function(0x4B00);
        }

        /// The child's PSP, if one is running.
        fn child(&self) -> Option<u16> {
            self.dos.current_psp.filter(|psp| *psp != self.psp)
        }
    }

    #[test]
    fn a_program_starts_another() {
        let mut machine = machine();
        machine.exec("CHILD.COM");
        let child = machine.child().expect("a child is running");

        // The processor is at the child's first instruction.
        assert_eq!(machine.cpu.regs.seg(SegReg::CS), child);
        assert_eq!(machine.cpu.ip, 0x0100);
        assert_eq!(
            machine.mem.read_u8(physical_address(child, 0x100)),
            CHILD[0]
        );
        // The child knows who started it.
        assert_eq!(
            machine.mem.read_u16(physical_address(child, 0x16)),
            machine.psp
        );
    }

    #[test]
    fn the_child_returns_to_where_the_caller_called_from() {
        let mut machine = machine();
        machine.exec("CHILD.COM");
        let child = machine.child().unwrap();
        // The address the tests' call to DOS returns to.
        assert_eq!(machine.mem.read_u16(physical_address(child, 0x0A)), 0x0102);
        assert_eq!(
            machine.mem.read_u16(physical_address(child, 0x0C)),
            machine.psp
        );
    }

    #[test]
    fn the_child_is_given_the_tail_and_the_file_control_blocks() {
        let mut machine = machine();
        machine.exec("CHILD.COM");
        let child = machine.child().unwrap();
        let at = |offset: u16, count: u16| -> Vec<u8> {
            (0..count)
                .map(|place| machine.mem.read_u8(physical_address(child, offset + place)))
                .collect()
        };
        assert_eq!(at(0x80, 5), b"\x03 /A\r");
        assert_eq!(at(0x5C, 16), [0x11; 16]);
        assert_eq!(at(0x6C, 16), [0x22; 16]);
    }

    #[test]
    fn the_child_gets_a_copy_of_the_callers_environment() {
        let mut machine = machine();
        machine.exec("CHILD.COM");
        let child = machine.child().unwrap();
        let environment = machine.mem.read_u16(physical_address(child, 0x2C));
        let parents = machine.mem.read_u16(physical_address(machine.psp, 0x2C));
        assert_ne!(environment, parents);
        let expected = b"PATH=C:\\\0\0\x01\0C:\\CHILD.COM\0";
        let copy: Vec<u8> = (0..expected.len() as u16)
            .map(|place| machine.mem.read_u8(physical_address(environment, place)))
            .collect();
        assert_eq!(copy, expected);
    }

    #[test]
    fn the_child_can_be_given_an_environment_of_its_own() {
        let mut machine = machine();
        machine.poke(0x0380, b"A=1\0BB=22\0\0junk");
        let segment = machine.psp + 0x38;
        machine.poke(BLOCK, &segment.to_le_bytes());
        machine.exec("CHILD.COM");
        let child = machine.child().unwrap();
        let environment = machine.mem.read_u16(physical_address(child, 0x2C));
        let expected = b"A=1\0BB=22\0\0\x01\0C:\\CHILD.COM\0";
        let copy: Vec<u8> = (0..expected.len() as u16)
            .map(|place| machine.mem.read_u8(physical_address(environment, place)))
            .collect();
        assert_eq!(copy, expected);
    }

    #[test]
    fn an_environment_with_nothing_in_it_is_still_an_environment() {
        assert_eq!(variables(&Memory::new(), 0x2000), b"");
        let mut mem = Memory::new();
        mem.load(0x20000, b"A=1\0\0");
        assert_eq!(variables(&mem, 0x2000), b"A=1\0");
        // One that never ends is cut off.
        let mut mem = Memory::new();
        mem.load(0x20000, &[b'x'; 0x9000]);
        let cut = variables(&mem, 0x2000);
        assert_eq!(cut.len(), 0x8001);
        assert_eq!(cut.last(), Some(&0));
    }

    #[test]
    fn the_child_has_the_callers_handles() {
        let mut machine = machine();
        machine.path("README.TXT");
        machine.function(0x3D00);
        let handle = machine.ax();
        assert_eq!(handle, 5);

        machine.exec("CHILD.COM");
        let child = machine.child().unwrap();
        let table = |psp: u16| -> Vec<u8> {
            (0..20)
                .map(|place| machine.mem.read_u8(physical_address(psp, 0x18 + place)))
                .collect()
        };
        assert_eq!(table(child), table(machine.psp));
        assert_ne!(table(child)[5], 0xFF);
    }

    #[test]
    fn a_handle_the_child_closes_is_still_the_callers() {
        let mut machine = machine();
        machine.path("README.TXT");
        machine.function(0x3D00);
        machine.exec("CHILD.COM");

        // The child ends, which closes its handles.
        machine.enter_as_child();
        machine.function(0x4C07);
        assert_eq!(machine.dos.current_psp, Some(machine.psp));

        // The caller's file is still open, and still at its start.
        machine.enter();
        machine.cpu.regs.set16(Reg16::BX, 5);
        machine.cpu.regs.set16(Reg16::CX, 5);
        machine.cpu.regs.set16(Reg16::DX, 0x0400);
        machine.function(0x3F00);
        assert_eq!(machine.error(), None);
        assert_eq!(machine.peek(0x0400, 5), b"Hello");
    }

    impl Machine {
        /// Puts the processor where an `INT 21h` from the child
        /// leaves it.
        fn enter_as_child(&mut self) {
            let child = self.child().unwrap();
            self.cpu.regs.set_seg(SegReg::SS, child);
            self.cpu.regs.set16(Reg16::SP, 0x0800);
            self.cpu.regs.set_seg(SegReg::CS, 0xF000);
            let stack = physical_address(child, 0x0800);
            self.mem.write_u16(stack, 0x0105);
            self.mem.write_u16(stack + 2, child);
            self.mem.write_u16(stack + 4, 0);
        }
    }

    #[test]
    fn when_the_child_ends_the_caller_carries_on() {
        let mut machine = machine();
        let free = arena::largest_free(&mut machine.mem).unwrap();
        machine.exec("CHILD.COM");
        machine.enter_as_child();
        machine.function(0x4C07);

        // Back at the instruction after the caller's call, on the
        // caller's stack, with the call's frame gone from it.
        assert_eq!(machine.cpu.regs.seg(SegReg::CS), machine.psp);
        assert_eq!(machine.cpu.ip, 0x0102);
        assert_eq!(machine.cpu.regs.seg(SegReg::SS), machine.psp);
        assert_eq!(machine.cpu.regs.get16(Reg16::SP), STACK + 6);
        // With its registers as they were.
        assert_eq!(machine.cpu.regs.get16(Reg16::CX), 0x1111);
        assert_eq!(machine.cpu.regs.get16(Reg16::SI), 0x2222);
        assert_eq!(machine.cpu.regs.get16(Reg16::BP), 0x3333);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), BLOCK);
        assert_eq!(machine.cpu.regs.seg(SegReg::DS), machine.psp);
        assert_eq!(machine.cpu.regs.seg(SegReg::ES), machine.psp);
        // The carry flag clear says the program was run.
        assert!(!machine.cpu.flags.contains(Flags::CF));

        // The child's memory is free again, and the machine is not
        // done: the caller is still running.
        assert_eq!(arena::largest_free(&mut machine.mem), Ok(free));
        assert_eq!(machine.dos.current_psp, Some(machine.psp));
        assert_eq!(machine.dos.exit_code(), None);
    }

    #[test]
    fn the_caller_can_ask_how_the_child_ended_once() {
        let mut machine = machine();
        machine.exec("CHILD.COM");
        machine.enter_as_child();
        machine.function(0x4C07);

        machine.enter();
        machine.function(0x4D00);
        assert_eq!(machine.ax(), 0x0007);
        machine.function(0x4D00);
        assert_eq!(machine.ax(), 0x0000);
    }

    #[test]
    fn the_caller_is_told_when_ctrl_c_ended_the_child() {
        let mut machine = machine();
        machine.exec("CHILD.COM");
        machine.enter_as_child();
        // What the stub for interrupt 23h does when no program has
        // replaced it.
        machine.dos.run(
            crate::dos::Service::BreakDefault,
            &mut machine.cpu,
            &mut machine.mem,
            &mut machine.ports,
            &mut machine.host,
        );
        assert_eq!(machine.dos.current_psp, Some(machine.psp));
        machine.enter();
        machine.function(0x4D00);
        assert_eq!(machine.ax(), 0x0100);
    }

    #[test]
    fn the_caller_gets_its_disk_transfer_area_back() {
        let mut machine = machine();
        machine.cpu.regs.set16(Reg16::DX, 0x0600);
        machine.function(0x1A00);
        machine.exec("CHILD.COM");
        let child = machine.child().unwrap();

        // The child starts with its own, in its PSP.
        machine.function(0x2F00);
        assert_eq!(machine.cpu.regs.seg(SegReg::ES), child);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), 0x0080);

        machine.enter_as_child();
        machine.function(0x4C00);
        machine.enter();
        machine.function(0x2F00);
        assert_eq!(machine.cpu.regs.seg(SegReg::ES), machine.psp);
        assert_eq!(machine.cpu.regs.get16(Reg16::BX), 0x0600);
    }

    #[test]
    fn when_the_caller_ends_too_the_machine_is_done() {
        let mut machine = machine();
        machine.exec("CHILD.COM");
        machine.enter_as_child();
        machine.function(0x4C07);
        machine.enter();
        machine.function(0x4C09);
        assert_eq!(machine.dos.current_psp, None);
        assert_eq!(machine.dos.exit_code(), Some(9));
    }

    #[test]
    fn a_program_that_kept_all_of_memory_cannot_start_another() {
        let mut machine = Machine::new();
        let drive = machine.host.drive('C').unwrap();
        let path = DosPath::parse("CHILD.COM").unwrap();
        let file = drive
            .create(&path, crate::host::Attributes::empty())
            .unwrap();
        drive.write(file, &CHILD).unwrap();
        drive.close(file);
        machine.poke(BLOCK, &[0; 14]);
        let before = machine.dos.clone();

        machine.exec("CHILD.COM");
        assert_eq!(machine.error(), Some(8));
        assert_eq!(machine.dos, before);
        // Interrupt 22h is as it was.
        assert_eq!(machine.mem.read_u16(0x22 * 4), 0xD000);
    }

    #[test]
    fn a_program_that_is_not_there_cannot_be_started() {
        let mut machine = machine();
        machine.exec("MISSING.COM");
        assert_eq!(machine.error(), Some(2));
        machine.exec("NOWHERE\\CHILD.COM");
        assert_eq!(machine.error(), Some(3));
        machine.exec("NUL");
        assert_eq!(machine.error(), Some(2));
        machine.exec("GAMES");
        assert_eq!(machine.error(), Some(5));
        assert_eq!(machine.child(), None);
    }

    #[test]
    fn the_ways_of_loading_not_offered_are_refused() {
        let mut machine = machine();
        machine.path("CHILD.COM");
        machine.cpu.regs.set16(Reg16::BX, BLOCK);
        machine.function(0x4B01);
        assert_eq!(machine.error(), Some(1));
        machine.function(0x4B05);
        assert_eq!(machine.error(), Some(1));
    }

    #[test]
    fn an_overlay_is_put_where_it_is_asked_for() {
        let mut machine = machine();
        // At 500h paragraphs past the PSP, with 1234h added to each
        // segment number.
        let segment = machine.psp + 0x500;
        machine.poke(BLOCK, &segment.to_le_bytes());
        machine.poke(BLOCK + 2, &0x1234u16.to_le_bytes());
        machine.path("OVERLAY.EXE");
        machine.cpu.regs.set_seg(SegReg::ES, machine.psp);
        machine.cpu.regs.set16(Reg16::BX, BLOCK);
        machine.function(0x4B03);
        assert_eq!(machine.error(), None);

        // The header is not loaded, and the word at offset 2 has
        // moved: 0005h + 1234h.
        let loaded: Vec<u8> = (0..8)
            .map(|place| machine.mem.read_u8(physical_address(segment, place)))
            .collect();
        assert_eq!(loaded, [0xEA, 0xEB, 0x39, 0x12, 0x90, 0x90, 0x90, 0x90]);
        // Nothing was started.
        assert_eq!(machine.child(), None);
    }

    #[test]
    fn an_overlay_that_is_not_an_exe_file_goes_in_whole() {
        let mut machine = machine();
        let segment = machine.psp + 0x500;
        machine.poke(BLOCK, &segment.to_le_bytes());
        machine.path("CHILD.COM");
        machine.cpu.regs.set_seg(SegReg::ES, machine.psp);
        machine.cpu.regs.set16(Reg16::BX, BLOCK);
        machine.function(0x4B03);
        assert_eq!(machine.error(), None);
        let loaded: Vec<u8> = (0..5)
            .map(|place| machine.mem.read_u8(physical_address(segment, place)))
            .collect();
        assert_eq!(loaded, CHILD);
    }

    #[test]
    fn an_overlay_cannot_be_written_over_the_rom() {
        let mut machine = machine();
        machine.poke(BLOCK, &0xF000u16.to_le_bytes());
        machine.path("CHILD.COM");
        machine.cpu.regs.set_seg(SegReg::ES, machine.psp);
        machine.cpu.regs.set16(Reg16::BX, BLOCK);
        let before = machine.mem.read_u8(0xF0000);
        machine.function(0x4B03);
        assert_eq!(machine.mem.read_u8(0xF0000), before);
    }
}
