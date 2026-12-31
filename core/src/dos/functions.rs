//! Interrupt 21h: the functions DOS offers a program.
//!
//! Nearly everything a program asks of DOS goes through this one
//! interrupt, with a function number in `AH`. The functions here are
//! built from their descriptions in Ralf Brown's Interrupt List.
//!
//! The functions DOS 2 added, and every one since, report failure the
//! same way: the carry flag set and an error code in `AX`. Success is
//! the carry flag clear. The older functions inherited from CP/M each
//! have their own convention, usually a value in `AL`.
//!
//! What is here so far is what a program needs to start, look around,
//! talk to the person at the keyboard, work with files and
//! directories, ask the time, and end:
//!
//! ```text
//! 00h  end the program
//! 01h  read a key and show it          \
//! 02h  print a character                |
//! 06h  read a key or print a character  |
//! 07h  read a key                       |  the console functions,
//! 08h  read a key                       |  described in `console`
//! 09h  print a string                   |
//! 0Ah  read a line                      |
//! 0Bh  ask whether a key is waiting     |
//! 0Ch  forget typed keys, then read    /
//! 0Dh  write everything to disk (there is nothing waiting)
//! 0Eh  make a drive the current one    (in `directories`)
//! 19h  get the current drive           (in `directories`)
//! 1Ah  set the disk transfer area      (in `search`)
//! 25h  set an interrupt vector
//! 2Ah  get the date                    \
//! 2Bh  set the date                     |  described in `clock`
//! 2Ch  get the time                     |
//! 2Dh  set the time                    /
//! 2Eh  turn verifying of writes on or off (it changes nothing)
//! 2Fh  get the disk transfer area      (in `search`)
//! 30h  get the DOS version
//! 33h  get or set whether Ctrl-C is watched for everywhere
//! 35h  get an interrupt vector
//! 36h  get the free space on a drive   \
//! 39h  make a directory                 |  described in
//! 3Ah  remove a directory               |  `directories`
//! 3Bh  change the current directory    /
//! 3Ch  create a file                   \
//! 3Dh  open a file                      |
//! 3Eh  close a handle                   |
//! 3Fh  read from a handle               |
//! 40h  write to a handle                |
//! 41h  delete a file                    |  the file functions,
//! 42h  move a handle's position         |  described in `files`
//! 43h  get or set a file's attributes   |
//! 44h  ask about a handle               |
//! 45h  duplicate a handle               |
//! 46h  point a handle at another's file /
//! 47h  get the current directory       (in `directories`)
//! 48h  allocate memory
//! 49h  free memory
//! 4Ah  resize a block of memory
//! 4Bh  load a program, and run it     (in `exec`)
//! 4Ch  end the program with a return code
//! 4Dh  get a program's return code     (in `exec`)
//! 4Eh  find the first file that fits   (in `search`)
//! 4Fh  find the next                   (in `search`)
//! 50h  set the current PSP
//! 51h  get the current PSP
//! 54h  ask whether writes are verified (they are not)
//! 56h  rename a file
//! 57h  get or set the time on an open file
//! 5Bh  create a file that is not there yet
//! 62h  get the current PSP
//! ```
//!
//! Any other function fails with the carry flag set and the "invalid
//! function" code in `AX`. A real DOS answers a function it does not
//! have with zero in `AL`. I chose the error because most of what is
//! missing are functions a real DOS does have, and a program told
//! plainly that one failed has a chance of coping.

use super::exec::{self, Ending};
use super::{Dos, arena, clock, console, directories, fcb, files, program, rom, search};
use crate::bios::set_returned_flags;
use crate::cpu::{Cpu, Flags, Reg8, Reg16, SegReg};
use crate::host::{DosError, Host};
use crate::io::Ports;
use crate::memory::{Memory, physical_address};

/// The version of DOS this says it is: 5.0.
const VERSION_MAJOR: u8 = 5;
const VERSION_MINOR: u8 = 0;

/// Who made this DOS, as function 30h reports it. FFh is the number
/// Microsoft's own releases use, and the one a program is least likely
/// to treat specially.
const MANUFACTURER: u8 = 0xFF;

/// Runs the function a program asked for.
pub(super) fn call(
    dos: &mut Dos,
    cpu: &mut Cpu,
    mem: &mut Memory,
    ports: &mut Ports,
    host: &mut Host,
) {
    // DOS notes where the program's stack was on the way in, for
    // getting back to a program that has started another.
    if let Some(psp) = dos.current_psp {
        let stack = physical_address(psp, program::PSP_STACK);
        mem.write_u16(stack, cpu.regs.get16(Reg16::SP));
        mem.write_u16(stack + 2, cpu.regs.seg(SegReg::SS));
    }

    let result = match cpu.regs.get8(Reg8::AH) {
        0x00 => {
            dos.end_program(cpu, mem, host, 0, Ending::Normal);
            return;
        }
        0x4C => {
            let code = cpu.regs.get8(Reg8::AL);
            dos.end_program(cpu, mem, host, code, Ending::Normal);
            return;
        }
        // These report in their own ways, and may send the processor
        // off to wait.
        0x01 | 0x02 | 0x06..=0x0C => return console::call(dos, cpu, mem, ports),
        // These three have no way to fail and leave the flags alone.
        0x0D | 0x2E => return,
        0x0E => return directories::select_drive(dos, cpu, host),
        0x19 => return directories::current_drive(dos, cpu),
        0x1A => return search::set_dta(dos, cpu),
        0x29 => return fcb::parse(cpu, mem, host),
        0x2A => return clock::get_date(dos, cpu, mem),
        0x2B => return clock::set_date(dos, cpu, mem),
        0x2C => return clock::get_time(dos, cpu, mem),
        0x2D => return clock::set_time(dos, cpu, mem),
        0x2F => return search::get_dta(dos, cpu),
        0x33 => return break_checking(dos, cpu),
        0x36 => return directories::free_space(dos, cpu, host),
        0x54 => return cpu.regs.set8(Reg8::AL, 0),
        0x25 => return set_vector(cpu, mem),
        0x30 => return version(cpu),
        0x35 => return get_vector(cpu, mem),
        0x39 => directories::make(dos, cpu, mem, host),
        0x3A => directories::remove(dos, cpu, mem, host),
        0x3B => directories::change(dos, cpu, mem, host),
        0x3C => files::create(dos, cpu, mem, host),
        0x3D => files::open_existing(dos, cpu, mem, host),
        0x3E => files::close(dos, cpu, mem, host),
        // Reading or writing the console may send the processor off to
        // wait, or to answer a Ctrl-C.
        0x3F => match files::read(dos, cpu, mem, ports, host) {
            Some(result) => result,
            None => return,
        },
        0x40 => match files::write(dos, cpu, mem, ports, host) {
            Some(result) => result,
            None => return,
        },
        0x41 => files::delete(dos, cpu, mem, host),
        0x42 => files::seek(dos, cpu, mem, host),
        0x43 => files::attributes(dos, cpu, mem, host),
        0x44 => files::device_control(dos, cpu, mem, host),
        0x45 => files::duplicate(dos, cpu, mem),
        0x46 => files::duplicate_onto(dos, cpu, mem, host),
        0x47 => directories::current(dos, cpu, mem, host),
        0x48 => allocate(dos, cpu, mem),
        0x49 => arena::free(mem, cpu.regs.seg(SegReg::ES)),
        0x4A => resize(cpu, mem),
        // A program that is started has nothing reported to it.
        0x4B => match exec::call(dos, cpu, mem, host) {
            Some(result) => result,
            None => return,
        },
        0x4D => return exec::return_code(dos, cpu),
        0x4E => search::find_first(dos, cpu, mem, host),
        0x4F => search::find_next(dos, mem, host),
        0x50 => {
            let psp = cpu.regs.get16(Reg16::BX);
            dos.current_psp = (psp != 0).then_some(psp);
            return;
        }
        0x51 | 0x62 => {
            cpu.regs.set16(Reg16::BX, dos.current_psp.unwrap_or(0));
            return;
        }
        0x56 => files::rename(dos, cpu, mem, host),
        0x57 => files::file_time(dos, cpu, mem, host),
        0x5B => files::create_new(dos, cpu, mem, host),
        _ => Err(DosError::InvalidFunction),
    };

    if let Err(error) = result {
        cpu.regs.set16(Reg16::AX, error.code());
    }
    set_returned_flags(cpu, mem, Flags::CF, result.is_err());
}

/// Function 33h: with `AL` 0, returns in `DL` whether Ctrl-C is
/// watched for during every function. With `AL` 1, sets that from
/// `DL`. Anything else returns FFh in `AL`.
///
/// The setting is kept and given back, and changes nothing yet: Ctrl-C
/// is watched for by the console functions either way.
fn break_checking(dos: &mut Dos, cpu: &mut Cpu) {
    match cpu.regs.get8(Reg8::AL) {
        0 => cpu.regs.set8(Reg8::DL, u8::from(dos.break_checking)),
        1 => dos.break_checking = cpu.regs.get8(Reg8::DL) & 1 != 0,
        _ => cpu.regs.set8(Reg8::AL, 0xFF),
    }
}

/// Function 25h: points interrupt `AL` at `DS:DX`.
fn set_vector(cpu: &Cpu, mem: &mut Memory) {
    rom::set_vector(
        mem,
        cpu.regs.get8(Reg8::AL),
        cpu.regs.seg(SegReg::DS),
        cpu.regs.get16(Reg16::DX),
    );
}

/// Function 35h: returns where interrupt `AL` points in `ES:BX`.
fn get_vector(cpu: &mut Cpu, mem: &Memory) {
    let (segment, offset) = rom::vector(mem, cpu.regs.get8(Reg8::AL));
    cpu.regs.set_seg(SegReg::ES, segment);
    cpu.regs.set16(Reg16::BX, offset);
}

/// Function 30h: returns the version in `AL` and `AH`, major first,
/// and who made this DOS in `BH`. The serial number in `BL` and `CX`
/// is zero.
///
/// From DOS 5 a program can put 1 in `AL` to ask for a flag byte in
/// `BH` instead, saying whether DOS is in ROM or in the high memory
/// area. It is in neither.
fn version(cpu: &mut Cpu) {
    let wants_flags = cpu.regs.get8(Reg8::AL) == 0x01;
    cpu.regs.set8(Reg8::AL, VERSION_MAJOR);
    cpu.regs.set8(Reg8::AH, VERSION_MINOR);
    cpu.regs
        .set8(Reg8::BH, if wants_flags { 0 } else { MANUFACTURER });
    cpu.regs.set8(Reg8::BL, 0);
    cpu.regs.set16(Reg16::CX, 0);
}

/// Function 48h: allocates `BX` paragraphs and returns the segment in
/// `AX`. On failure `BX` is the size of the largest block there is.
fn allocate(dos: &Dos, cpu: &mut Cpu, mem: &mut Memory) -> Result<(), DosError> {
    let owner = dos.current_psp.unwrap_or(arena::DOS);
    match arena::allocate(mem, cpu.regs.get16(Reg16::BX), owner) {
        Ok(segment) => {
            cpu.regs.set16(Reg16::AX, segment);
            Ok(())
        }
        Err(shortage) => {
            cpu.regs.set16(Reg16::BX, shortage.largest);
            Err(shortage.error)
        }
    }
}

/// Function 4Ah: makes the block at segment `ES` `BX` paragraphs long.
/// On failure `BX` is the largest the block can be.
fn resize(cpu: &mut Cpu, mem: &mut Memory) -> Result<(), DosError> {
    let segment = cpu.regs.seg(SegReg::ES);
    arena::resize(mem, segment, cpu.regs.get16(Reg16::BX)).map_err(|shortage| {
        cpu.regs.set16(Reg16::BX, shortage.largest);
        shortage.error
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;

    /// Where the tests' program has its stack when it calls DOS.
    const STACK: u16 = 0x8000;

    /// DOS with a small program loaded, and the processor as the
    /// program's `INT 21h` leaves it: the return address and `flags`
    /// on the program's stack.
    fn in_call(flags: Flags) -> (Dos, Cpu, Memory, u16) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut dos = Dos::default();
        dos.boot(&mut cpu, &mut mem, &mut Host::default());
        let image = program::Program {
            path: "C:\\TEST.COM".into(),
            name: "TEST".into(),
            image: vec![0x90],
            tail: Vec::new(),
            variables: None,
            fcbs: None,
        };
        let psp = program::load(&mut cpu, &mut mem, &image, None).unwrap();
        dos.current_psp = Some(psp);

        cpu.regs.set16(Reg16::SP, STACK);
        mem.write_u16(physical_address(psp, STACK), 0x0102);
        mem.write_u16(physical_address(psp, STACK + 2), psp);
        mem.write_u16(physical_address(psp, STACK + 4), flags.image());
        (dos, cpu, mem, psp)
    }

    /// The flags the program gets back.
    fn returned(cpu: &Cpu, mem: &Memory) -> Flags {
        let saved = physical_address(cpu.regs.seg(SegReg::SS), STACK + 4);
        Flags::from_image(mem.read_u16(saved))
    }

    fn function(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory, ah: u8) {
        cpu.regs.set8(Reg8::AH, ah);
        call(dos, cpu, mem, &mut Ports::new(), &mut Host::default());
    }

    #[test]
    fn dos_says_it_is_version_five() {
        let (mut dos, mut cpu, mut mem, _) = in_call(Flags::empty());
        cpu.regs.set16(Reg16::CX, 0x1234);
        cpu.regs.set8(Reg8::AL, 0x00);
        function(&mut dos, &mut cpu, &mut mem, 0x30);
        assert_eq!(cpu.regs.get8(Reg8::AL), 5);
        assert_eq!(cpu.regs.get8(Reg8::AH), 0);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0xFF00);
        assert_eq!(cpu.regs.get16(Reg16::CX), 0);
    }

    #[test]
    fn asked_for_its_flags_dos_says_it_is_not_in_rom_or_high_memory() {
        let (mut dos, mut cpu, mut mem, _) = in_call(Flags::empty());
        cpu.regs.set8(Reg8::AL, 0x01);
        function(&mut dos, &mut cpu, &mut mem, 0x30);
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0005);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0000);
    }

    #[test]
    fn a_program_can_set_a_vector_and_read_it_back() {
        let (mut dos, mut cpu, mut mem, psp) = in_call(Flags::CF);
        cpu.regs.set8(Reg8::AL, 0x60);
        cpu.regs.set16(Reg16::DX, 0x0180);
        function(&mut dos, &mut cpu, &mut mem, 0x25);
        assert_eq!(rom::vector(&mem, 0x60), (psp, 0x0180));

        cpu.regs.set_seg(SegReg::ES, 0);
        cpu.regs.set16(Reg16::BX, 0);
        cpu.regs.set8(Reg8::AL, 0x60);
        function(&mut dos, &mut cpu, &mut mem, 0x35);
        assert_eq!(cpu.regs.seg(SegReg::ES), psp);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0180);
        // Neither touches the flags the program gets back.
        assert_eq!(returned(&cpu, &mem), Flags::CF);
    }

    #[test]
    fn a_program_can_ask_which_psp_is_current_and_change_it() {
        let (mut dos, mut cpu, mut mem, psp) = in_call(Flags::empty());
        function(&mut dos, &mut cpu, &mut mem, 0x51);
        assert_eq!(cpu.regs.get16(Reg16::BX), psp);
        cpu.regs.set16(Reg16::BX, 0);
        function(&mut dos, &mut cpu, &mut mem, 0x62);
        assert_eq!(cpu.regs.get16(Reg16::BX), psp);

        cpu.regs.set16(Reg16::BX, 0x0777);
        function(&mut dos, &mut cpu, &mut mem, 0x50);
        assert_eq!(dos.current_psp, Some(0x0777));
        cpu.regs.set16(Reg16::BX, 0);
        function(&mut dos, &mut cpu, &mut mem, 0x51);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0777);
    }

    #[test]
    fn a_call_notes_where_the_programs_stack_was() {
        let (mut dos, mut cpu, mut mem, psp) = in_call(Flags::empty());
        function(&mut dos, &mut cpu, &mut mem, 0x30);
        assert_eq!(mem.read_u16(physical_address(psp, 0x2E)), STACK);
        assert_eq!(mem.read_u16(physical_address(psp, 0x30)), psp);
    }

    #[test]
    fn a_program_that_gives_memory_back_can_ask_for_some() {
        let (mut dos, mut cpu, mut mem, psp) = in_call(Flags::CF);
        // Shrink the program to 64 KB.
        cpu.regs.set_seg(SegReg::ES, psp);
        cpu.regs.set16(Reg16::BX, 0x1000);
        function(&mut dos, &mut cpu, &mut mem, 0x4A);
        assert!(!returned(&cpu, &mem).contains(Flags::CF));

        cpu.regs.set16(Reg16::BX, 0x0010);
        function(&mut dos, &mut cpu, &mut mem, 0x48);
        assert!(!returned(&cpu, &mem).contains(Flags::CF));
        let block = cpu.regs.get16(Reg16::AX);
        assert_eq!(block, psp + 0x1001);
        // The new block is the program's.
        let chain = arena::blocks(&mem).unwrap();
        assert_eq!(
            (chain[2].segment(), chain[2].owner, chain[2].size),
            (block, psp, 0x10)
        );

        cpu.regs.set_seg(SegReg::ES, block);
        function(&mut dos, &mut cpu, &mut mem, 0x49);
        assert!(!returned(&cpu, &mem).contains(Flags::CF));
        assert_eq!(arena::largest_free(&mut mem), Ok(0xA000 - psp - 0x1001));
    }

    #[test]
    fn asking_for_memory_when_there_is_none_says_how_much_there_is() {
        let (mut dos, mut cpu, mut mem, _) = in_call(Flags::empty());
        // The program has all of memory, as a .COM program does.
        cpu.regs.set16(Reg16::BX, 0x0010);
        function(&mut dos, &mut cpu, &mut mem, 0x48);
        assert!(returned(&cpu, &mem).contains(Flags::CF));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0008);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0x0000);
    }

    #[test]
    fn a_block_that_cannot_grow_says_how_large_it_can_be() {
        let (mut dos, mut cpu, mut mem, psp) = in_call(Flags::empty());
        cpu.regs.set_seg(SegReg::ES, psp);
        cpu.regs.set16(Reg16::BX, 0xF000);
        function(&mut dos, &mut cpu, &mut mem, 0x4A);
        assert!(returned(&cpu, &mem).contains(Flags::CF));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0008);
        assert_eq!(cpu.regs.get16(Reg16::BX), 0xA000 - psp);
    }

    #[test]
    fn freeing_or_resizing_what_is_not_a_block_fails() {
        let (mut dos, mut cpu, mut mem, psp) = in_call(Flags::empty());
        cpu.regs.set_seg(SegReg::ES, psp + 5);
        function(&mut dos, &mut cpu, &mut mem, 0x49);
        assert!(returned(&cpu, &mem).contains(Flags::CF));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0009);

        cpu.regs.set16(Reg16::BX, 0x0010);
        function(&mut dos, &mut cpu, &mut mem, 0x4A);
        assert!(returned(&cpu, &mem).contains(Flags::CF));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0009);
    }

    #[test]
    fn a_damaged_chain_of_blocks_is_reported() {
        let (mut dos, mut cpu, mut mem, _) = in_call(Flags::empty());
        mem.write_u8(0x10000, 0x00);
        cpu.regs.set16(Reg16::BX, 0x0010);
        function(&mut dos, &mut cpu, &mut mem, 0x48);
        assert!(returned(&cpu, &mem).contains(Flags::CF));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0007);
    }

    #[test]
    fn a_function_that_is_not_there_fails_as_invalid() {
        let (mut dos, mut cpu, mut mem, _) = in_call(Flags::empty());
        function(&mut dos, &mut cpu, &mut mem, 0xF0);
        assert!(returned(&cpu, &mem).contains(Flags::CF));
        assert_eq!(cpu.regs.get16(Reg16::AX), 0x0001);
    }

    #[test]
    fn function_4ch_ends_the_program_with_its_return_code() {
        let (mut dos, mut cpu, mut mem, _) = in_call(Flags::empty());
        cpu.regs.set8(Reg8::AL, 0x2A);
        function(&mut dos, &mut cpu, &mut mem, 0x4C);
        assert_eq!(dos.exit_code, Some(0x2A));
        assert_eq!(dos.current_psp, None);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0xD000);
        assert_eq!(arena::largest_free(&mut mem), Ok(0x8FFF));
    }

    #[test]
    fn function_00h_ends_the_program_with_a_return_code_of_zero() {
        let (mut dos, mut cpu, mut mem, _) = in_call(Flags::empty());
        cpu.regs.set8(Reg8::AL, 0x2A);
        function(&mut dos, &mut cpu, &mut mem, 0x00);
        assert_eq!(dos.exit_code, Some(0));
        assert_eq!(dos.current_psp, None);
    }

    #[test]
    fn the_ctrl_c_setting_is_kept_and_given_back() {
        let mut machine = crate::dos::testing::Machine::new();
        machine.cpu.regs.set8(Reg8::DL, 0xEE);
        machine.function(0x3300);
        assert_eq!(machine.cpu.regs.get8(Reg8::DL), 0);

        machine.cpu.regs.set8(Reg8::DL, 1);
        machine.function(0x3301);
        machine.cpu.regs.set8(Reg8::DL, 0xEE);
        machine.function(0x3300);
        assert_eq!(machine.cpu.regs.get8(Reg8::DL), 1);

        machine.function(0x3309);
        assert_eq!(machine.al(), 0xFF);
    }

    #[test]
    fn the_disk_functions_with_nothing_to_do_succeed_quietly() {
        let mut machine = crate::dos::testing::Machine::new();
        let before = machine.returned();
        machine.function(0x0D00);
        machine.function(0x2E01);
        machine.function(0x54EE);
        assert_eq!(machine.al(), 0);
        assert_eq!(machine.returned(), before);
    }
}
