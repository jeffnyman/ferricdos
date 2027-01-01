//! DOS: the operating system.
//!
//! The BIOS knows about hardware. DOS is what knows about programs and
//! files: it loads a program into memory, hands it a command line,
//! gives it memory and files when it asks, and cleans up when it ends.
//! A program asks through software interrupts 20h to 2Fh, and almost
//! always through 21h.
//!
//! FerricDOS does not run Microsoft's DOS, and it is not a clone of it
//! either. Like the BIOS here, it is the interface and not the
//! insides: what a program puts in which register, what comes back,
//! and what the program finds in memory. That interface is built from
//! Ralf Brown's Interrupt List.
//!
//! It is also built the way the BIOS is. The services are Rust code,
//! behind real entry points in the ROM (see [`rom`]) that the
//! interrupt vectors point at. What a program can look at is kept in
//! the machine's own memory, where it would be under a real DOS: the
//! program segment prefix, the environment, and the chain of memory
//! blocks. What is kept on the Rust side, in [`Dos`], is what a
//! program has no business looking at.
//!
//! There is no command interpreter. Whoever owns the emulator names a
//! program, and DOS runs it. When the machine starts, the BIOS raises
//! interrupt 19h to start an operating system, which is where DOS sets
//! itself up. Then it waits, and whenever it is waiting and a program
//! has been named, it loads the program and lets it run. When the
//! program ends, DOS goes back to waiting.

mod ansi;
mod arena;
mod clock;
mod console;
mod directories;
mod exec;
mod fcb;
mod files;
mod functions;
mod paths;
mod program;
mod rom;
mod search;
#[cfg(test)]
mod testing;

pub(crate) use rom::install;

use self::exec::Ending;
use crate::bios;
use crate::cpu::{Cpu, Reg16, SegReg};
use crate::host::{Access, DosError, DosPath, Drive, Host};
use crate::io::Ports;
use crate::memory::Memory;

/// A piece of DOS that runs as Rust code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Service {
    /// Waiting with no program running, and starting one if one has
    /// been named.
    Idle,
    /// Interrupt 20h: ending a program.
    Terminate,
    /// Interrupt 21h: the DOS functions.
    Functions,
    /// A program's routine for interrupt 23h has returned, after
    /// Ctrl-C was typed.
    BreakReturned,
    /// Interrupt 23h, when no program has replaced it: Ctrl-C ends
    /// the program.
    BreakDefault,
    /// Interrupt 29h: printing a character.
    FastOutput,
}

/// The service whose entry point is at an offset into the ROM's
/// segment, if there is one there.
pub(crate) fn service_at(offset: u16) -> Option<Service> {
    match offset {
        rom::IDLE => Some(Service::Idle),
        rom::TERMINATE => Some(Service::Terminate),
        rom::FUNCTIONS_ENTRY => Some(Service::Functions),
        rom::BREAK_RETURNED => Some(Service::BreakReturned),
        rom::BREAK_DEFAULT => Some(Service::BreakDefault),
        rom::FAST_OUTPUT => Some(Service::FastOutput),
        _ => None,
    }
}

/// The most of a file DOS will read in as a program: all of
/// conventional memory. Nothing past that can be part of what gets
/// loaded, so there is no use reading it.
const LARGEST_PROGRAM: u32 = 640 * 1024;

/// What DOS keeps to itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Dos {
    /// A program that has been named and not yet started.
    waiting: Option<program::Program>,
    /// The PSP of the program that is running, if one is.
    current_psp: Option<u16>,
    /// The return code of the last program to end.
    exit_code: Option<u8>,
    /// What the console functions have to remember from one call to
    /// the next.
    console: console::Console,
    /// The files that are open.
    files: files::Files,
    /// The current drive, and the current directory of each drive.
    directories: paths::Directories,
    /// The date, as far as DOS knows it.
    clock: clock::Clock,
    /// Where the disk transfer area is, and the directories that have
    /// been searched.
    searches: search::Searches,
    /// Whether a program has asked for Ctrl-C to be watched for during
    /// every function. It is remembered and has no effect yet.
    break_checking: bool,
    /// How the last program to end ended and its return code, as
    /// function 4Dh gives them, until one that started it has asked.
    child_ended: u16,
    /// The ANSI driver, if the machine has one: what `ANSI.SYS` is on
    /// a PC.
    ansi: Option<ansi::Ansi>,
    /// Whether a mouse driver is loaded. DOS has nothing to do with
    /// the driver except this: when it puts its own interrupt vectors
    /// back, the driver's goes back to the driver.
    mouse_driver: bool,
}

impl Dos {
    /// A DOS that has not started yet, with or without the ANSI
    /// driver.
    pub(crate) fn new(ansi: bool) -> Dos {
        Dos {
            ansi: ansi.then(ansi::Ansi::default),
            ..Dos::default()
        }
    }

    /// Notes that the machine has a mouse driver, at
    /// [`mouse::ENTRY`](crate::mouse::ENTRY) in the ROM, for
    /// interrupt 33h to lead to.
    pub(crate) fn load_mouse_driver(&mut self) {
        self.mouse_driver = true;
    }

    /// Points DOS's interrupt vectors at their routines, and the
    /// mouse driver's at the driver if there is one.
    fn set_up_vectors(&self, mem: &mut Memory) {
        rom::set_up_vectors(mem);
        if self.mouse_driver {
            rom::set_vector(mem, 0x33, bios::SEGMENT, crate::mouse::ENTRY);
        }
    }

    /// Sets DOS up, as it is when the machine has just started: its
    /// interrupt vectors in place, all of memory free, and no program
    /// running. A program that was named and has not started yet is
    /// still waiting. The processor is sent off to wait.
    pub(crate) fn boot(&mut self, cpu: &mut Cpu, mem: &mut Memory, host: &mut Host) {
        self.reset(host);
        self.clock.start(mem, host.now());
        self.set_up_vectors(mem);
        arena::init(mem);
        cpu.regs.set_seg(SegReg::CS, bios::SEGMENT);
        cpu.ip = rom::IDLE;
        // The interrupt that led here is never returned from, so what
        // it left on the stack is dropped.
        cpu.regs.set_seg(SegReg::SS, program::DOS_STACK_SEGMENT);
        cpu.regs.set16(Reg16::SP, program::DOS_STACK_TOP);
    }

    /// Forgets the program that was running, for when the machine is
    /// reset under it. Whatever files it had open are closed.
    pub(crate) fn reset(&mut self, host: &mut Host) {
        self.current_psp = None;
        self.exit_code = None;
        self.console = console::Console::default();
        self.files.close_all(host, None);
        self.directories = paths::Directories::at_start(host);
        self.searches = search::Searches::default();
        self.break_checking = false;
        self.child_ended = 0;
        if let Some(ansi) = &mut self.ansi {
            *ansi = ansi::Ansi::default();
        }
    }

    /// Runs a service against the machine. The caller has already
    /// moved the processor past the entry point.
    pub(crate) fn run(
        &mut self,
        service: Service,
        cpu: &mut Cpu,
        mem: &mut Memory,
        ports: &mut Ports,
        host: &mut Host,
    ) {
        match service {
            Service::Idle => self.start_waiting_program(cpu, mem, host),
            Service::Terminate => self.end_program(cpu, mem, host, 0, Ending::Normal),
            Service::Functions => functions::call(self, cpu, mem, ports, host),
            Service::BreakReturned => console::break_returned(self, cpu, mem, host),
            Service::BreakDefault => self.end_program(cpu, mem, host, 0, Ending::CtrlC),
            Service::FastOutput => console::fast_output(self, cpu, mem, ports),
        }
    }

    /// Names a program to run and what to put on its command line.
    ///
    /// The file is read from its drive here and now. The program
    /// starts the next time DOS is waiting with nothing running, which
    /// is at once if the machine has not started yet.
    pub(crate) fn run_program(
        &mut self,
        host: &mut Host,
        path: &str,
        arguments: &str,
    ) -> Result<(), DosError> {
        if self.current_psp.is_some() {
            return Err(DosError::AccessDenied);
        }
        let tail = command_tail(arguments)?;
        // No program is running, so the path counts from where DOS
        // starts: the root of drive C, or of the first drive there is.
        let location = paths::Directories::at_start(host).resolve(path.as_bytes())?;
        let (letter, path) = (location.letter(), location.path);
        let name = path
            .name()
            .ok_or(DosError::FileNotFound)?
            .base()
            .to_string();
        let drive = host.drive(letter).ok_or(DosError::InvalidDrive)?;
        let image = read_file(drive, &path)?;
        program::check(&image)?;

        self.exit_code = None;
        self.waiting = Some(program::Program {
            path: format!("{letter}:{path}"),
            name,
            image,
            tail,
            variables: None,
            fcbs: None,
        });
        Ok(())
    }

    /// The return code of the last program to end, until another is
    /// named.
    pub(crate) fn exit_code(&self) -> Option<u8> {
        self.exit_code
    }

    /// Starts the program that is waiting, if one is and nothing is
    /// running.
    fn start_waiting_program(&mut self, cpu: &mut Cpu, mem: &mut Memory, host: &mut Host) {
        if self.current_psp.is_some() {
            return;
        }
        let Some(program) = self.waiting.take() else {
            return;
        };
        // Nothing stays in memory between programs, so each one starts
        // with all of it, whatever state the last one left the chain
        // of blocks in. With all of memory free, a program that passed
        // the check when it was named always fits.
        arena::init(mem);
        self.set_up_vectors(mem);
        if let Ok(psp) = program::load(cpu, mem, &program, None) {
            self.current_psp = Some(psp);
            self.console = console::Console::default();
            self.files.close_all(host, None);
            self.files.open_standard(mem, psp);
            self.searches = search::Searches::for_program(psp);
        }
    }

    /// Ends the program that is running and notes its return code.
    ///
    /// If another program started it, that one carries on from where
    /// it asked. If not, the machine has nothing left to run.
    fn end_program(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        host: &mut Host,
        code: u8,
        ending: Ending,
    ) {
        let Some(psp) = self.current_psp else {
            return;
        };
        let now = Some(self.clock.now(mem));
        self.files.close_handles(mem, host, psp, now);
        self.current_psp = program::end(cpu, mem, psp);
        self.child_ended = u16::from_be_bytes([ending as u8, code]);
        self.console = console::Console::default();
        if let Some(parent) = self.current_psp {
            let dta = program::resume(cpu, mem, parent);
            self.searches.restore_dta(dta);
        } else {
            self.exit_code = Some(code);
            // With no program left, nothing has a use for a file that
            // was left open some other way.
            self.files.close_all(host, now);
        }
    }
}

/// What goes in the PSP for a command line: the arguments, led by a
/// space as they are when typed after a program's name.
fn command_tail(arguments: &str) -> Result<Vec<u8>, DosError> {
    let plain = arguments
        .bytes()
        .all(|byte| byte.is_ascii() && byte != b'\r' && byte != b'\n' && byte != 0);
    if !plain {
        return Err(DosError::InvalidData);
    }
    let mut tail = Vec::new();
    if !arguments.is_empty() && !arguments.starts_with(' ') {
        tail.push(b' ');
    }
    tail.extend_from_slice(arguments.as_bytes());
    if tail.len() > program::TAIL_LIMIT {
        return Err(DosError::InvalidData);
    }
    Ok(tail)
}

/// Reads a program's file from a drive: all of it, or as much of it
/// as could be loaded.
///
/// A file can be far longer than the program in it. An `.EXE` header
/// says how much of the file to load, and a large program keeps the
/// rest for itself, to read in pieces as it runs: Fractint's file is
/// 1.4 megabytes, of which DOS loads 285 kilobytes. Whether what was
/// read is a program that fits is for [`program::check`] to say.
fn read_file(drive: &mut dyn Drive, path: &DosPath) -> Result<Vec<u8>, DosError> {
    let size = drive.entry(path)?.size.min(LARGEST_PROGRAM);
    let file = drive.open(path, Access::Read)?;
    let mut image = vec![0; size as usize];
    let mut filled = 0;
    let result = loop {
        match drive.read(file, &mut image[filled..]) {
            Ok(0) => break Ok(()),
            Ok(count) => filled += count,
            Err(error) => break Err(error),
        }
    };
    drive.close(file);
    image.truncate(filled);
    result.map(|()| image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuModel;
    use crate::host::MemoryDrive;

    /// A program that does nothing but end.
    const IMAGE: [u8; 5] = [0xB8, 0x2A, 0x4C, 0xCD, 0x21];

    /// A host with a drive C holding a program in a directory, and a
    /// drive A holding another.
    fn host() -> Host {
        let mut c = MemoryDrive::new();
        c.insert("GAMES\\ROGUE.COM", &IMAGE).unwrap();
        c.insert("NOTES.TXT", b"not a program, but DOS cannot tell")
            .unwrap();
        c.insert("WINDOWS.EXE", b"MZ\x90\x00").unwrap();
        c.insert("HUGE.COM", &vec![0x90; 70_000]).unwrap();
        let mut a = MemoryDrive::new();
        a.insert("FLOPPY.COM", &IMAGE).unwrap();

        let mut host = Host::default();
        host.mount('C', Box::new(c)).unwrap();
        host.mount('A', Box::new(a)).unwrap();
        host
    }

    fn booted() -> (Dos, Cpu, Memory) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut dos = Dos::default();
        dos.boot(&mut cpu, &mut mem, &mut Host::default());
        (dos, cpu, mem)
    }

    #[test]
    fn the_entry_points_are_where_the_rom_puts_them() {
        assert_eq!(service_at(0xD000), Some(Service::Idle));
        assert_eq!(service_at(0xD010), Some(Service::Terminate));
        assert_eq!(service_at(0xD021), Some(Service::Functions));
        assert_eq!(service_at(0xD042), Some(Service::BreakReturned));
        assert_eq!(service_at(0xD050), Some(Service::BreakDefault));
        assert_eq!(service_at(0xD060), Some(Service::FastOutput));
        assert_eq!(service_at(0xD020), None);
        assert_eq!(service_at(0xD030), None);
        assert_eq!(service_at(0xD001), None);
    }

    #[test]
    fn booting_sets_up_the_vectors_and_the_arena_and_waits() {
        let (dos, cpu, mem) = booted();
        assert_eq!(mem.read_u16(0x21 * 4), 0xD020);
        assert_eq!(mem.read_u16(0x21 * 4 + 2), 0xF000);
        assert_eq!(arena::blocks(&mem).unwrap().len(), 1);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0xD000);
        assert_eq!(cpu.regs.seg(SegReg::SS), 0x0030);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
        assert_eq!(dos.exit_code(), None);
    }

    #[test]
    fn with_no_program_named_waiting_changes_nothing() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        let before = (dos.clone(), cpu.clone(), mem.clone());
        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        assert_eq!((dos, cpu, mem), before);
    }

    #[test]
    fn a_named_program_starts_when_dos_is_next_waiting() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        assert_eq!(
            dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "/A"),
            Ok(())
        );
        // Naming it loads nothing.
        assert_eq!(arena::blocks(&mem).unwrap().len(), 1);

        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );

        let psp = dos.current_psp.unwrap();
        assert_eq!(cpu.regs.seg(SegReg::CS), psp);
        assert_eq!(cpu.ip, 0x0100);
        assert_eq!(mem.read_u8(u32::from(psp) * 16 + 0x100), 0xB8);
        assert_eq!(mem.read_u8(u32::from(psp) * 16 + 0x80), 3);
        assert_eq!(dos.waiting, None);
    }

    #[test]
    fn a_program_named_before_the_machine_starts_waits_through_the_boot() {
        let mut dos = Dos::default();
        let mut host = host();
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        dos.boot(&mut cpu, &mut mem, &mut Host::default());
        assert!(dos.waiting.is_some());
    }

    #[test]
    fn the_program_knows_the_path_it_came_from_in_capitals() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        dos.run_program(&mut host, "c:/games/rogue.com", "")
            .unwrap();
        let waiting = dos.waiting.unwrap();
        assert_eq!(waiting.path, "C:\\GAMES\\ROGUE.COM");
        assert_eq!(waiting.name, "ROGUE");
        assert_eq!(waiting.image, IMAGE);
    }

    #[test]
    fn a_path_with_no_drive_is_on_drive_c() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        assert_eq!(dos.run_program(&mut host, "\\GAMES\\ROGUE.COM", ""), Ok(()));
        assert_eq!(dos.waiting.unwrap().path, "C:\\GAMES\\ROGUE.COM");
    }

    #[test]
    fn with_no_drive_c_a_path_with_no_drive_is_on_the_first_drive() {
        let (mut dos, _, _) = booted();
        let mut drive = MemoryDrive::new();
        drive.insert("FLOPPY.COM", &IMAGE).unwrap();
        let mut host = Host::default();
        host.mount('B', Box::new(drive)).unwrap();
        assert_eq!(dos.run_program(&mut host, "FLOPPY.COM", ""), Ok(()));
        assert_eq!(dos.waiting.unwrap().path, "B:\\FLOPPY.COM");
    }

    #[test]
    fn a_program_can_come_from_any_drive() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        assert_eq!(dos.run_program(&mut host, "a:floppy.com", ""), Ok(()));
        assert_eq!(dos.waiting.unwrap().path, "A:\\FLOPPY.COM");
    }

    #[test]
    fn a_program_that_cannot_be_found_is_not_named() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        let mut run = |path| dos.run_program(&mut host, path, "");
        assert_eq!(run("C:\\MISSING.COM"), Err(DosError::FileNotFound));
        assert_eq!(run("C:\\NOWHERE\\ROGUE.COM"), Err(DosError::PathNotFound));
        assert_eq!(run("D:\\ROGUE.COM"), Err(DosError::InvalidDrive));
        assert_eq!(run("C:\\"), Err(DosError::FileNotFound));
        assert_eq!(run(""), Err(DosError::PathNotFound));
        assert_eq!(run("C:\\GAMES"), Err(DosError::AccessDenied));
        assert_eq!(run("C:\\..\\NOTES.TXT"), Err(DosError::PathNotFound));
        assert_eq!(dos.waiting, None);
    }

    #[test]
    fn a_program_can_be_named_the_long_way_round() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        assert_eq!(
            dos.run_program(&mut host, "c:/games/../GAMES/./rogue.com", ""),
            Ok(())
        );
        assert_eq!(dos.waiting.unwrap().path, "C:\\GAMES\\ROGUE.COM");
    }

    #[test]
    fn with_no_drives_at_all_there_is_nothing_to_run() {
        let (mut dos, _, _) = booted();
        let mut host = Host::default();
        assert_eq!(
            dos.run_program(&mut host, "ROGUE.COM", ""),
            Err(DosError::InvalidDrive)
        );
    }

    #[test]
    fn a_file_dos_cannot_load_is_not_named() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        assert_eq!(
            dos.run_program(&mut host, "C:\\WINDOWS.EXE", ""),
            Err(DosError::InvalidFormat)
        );
        assert_eq!(
            dos.run_program(&mut host, "C:\\HUGE.COM", ""),
            Err(DosError::InsufficientMemory)
        );
    }

    #[test]
    fn a_program_with_much_more_after_it_in_its_file_is_loaded() {
        // A header of 512 bytes that says the program is the 16 bytes
        // after it, and then far more than memory could hold: what a
        // large program keeps in its file to read in later.
        let mut file = vec![0; 512];
        file[..2].copy_from_slice(b"MZ");
        file[2..4].copy_from_slice(&16u16.to_le_bytes()); // bytes in the last page
        file[4..6].copy_from_slice(&2u16.to_le_bytes()); // pages
        file[8..10].copy_from_slice(&32u16.to_le_bytes()); // header paragraphs
        file[0x10..0x12].copy_from_slice(&0x0100u16.to_le_bytes()); // SP
        file[0x18..0x1A].copy_from_slice(&0x001Cu16.to_le_bytes());
        file.extend(IMAGE);
        file.resize(512 + 16 + 700_000, 0xEE);

        let (mut dos, _, _) = booted();
        let mut drive = MemoryDrive::new();
        drive.insert("LAYERS.EXE", &file).unwrap();
        let mut host = Host::default();
        host.mount('C', Box::new(drive)).unwrap();
        assert_eq!(dos.run_program(&mut host, "LAYERS.EXE", ""), Ok(()));
    }

    #[test]
    fn a_file_far_too_big_to_be_a_program_is_refused() {
        let (mut dos, _, _) = booted();
        let mut drive = MemoryDrive::new();
        drive.insert("VAST.COM", &vec![0; 700_000]).unwrap();
        let mut host = Host::default();
        host.mount('C', Box::new(drive)).unwrap();
        assert_eq!(
            dos.run_program(&mut host, "VAST.COM", ""),
            Err(DosError::InsufficientMemory)
        );
        // The file was closed again: it can be deleted.
        let path = DosPath::parse("VAST.COM").unwrap();
        assert_eq!(host.drive('C').unwrap().delete(&path), Ok(()));
    }

    #[test]
    fn any_file_that_is_not_an_exe_loads_as_a_com_program() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        assert_eq!(dos.run_program(&mut host, "C:\\NOTES.TXT", ""), Ok(()));
    }

    #[test]
    fn the_file_is_closed_once_it_has_been_read() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        let path = DosPath::parse("GAMES\\ROGUE.COM").unwrap();
        assert_eq!(host.drive('C').unwrap().delete(&path), Ok(()));
    }

    #[test]
    fn arguments_become_a_command_tail_led_by_a_space() {
        assert_eq!(command_tail(""), Ok(b"".to_vec()));
        assert_eq!(command_tail("/A file"), Ok(b" /A file".to_vec()));
        assert_eq!(command_tail(" /A file"), Ok(b" /A file".to_vec()));
        assert_eq!(command_tail("  two"), Ok(b"  two".to_vec()));
    }

    #[test]
    fn arguments_must_fit_and_be_plain_text() {
        assert!(command_tail(&"x".repeat(125)).is_ok());
        assert_eq!(command_tail(&"x".repeat(126)), Err(DosError::InvalidData));
        assert!(command_tail(&format!(" {}", "x".repeat(125))).is_ok());
        assert_eq!(command_tail("caf\u{e9}"), Err(DosError::InvalidData));
        assert_eq!(command_tail("one\rtwo"), Err(DosError::InvalidData));
        assert_eq!(command_tail("one\ntwo"), Err(DosError::InvalidData));
        assert_eq!(command_tail("one\0two"), Err(DosError::InvalidData));
    }

    #[test]
    fn bad_arguments_keep_a_program_from_being_named() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        assert_eq!(
            dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "one\rtwo"),
            Err(DosError::InvalidData)
        );
        assert_eq!(dos.waiting, None);
    }

    #[test]
    fn a_program_cannot_be_named_while_another_runs() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        assert_eq!(
            dos.run_program(&mut host, "A:\\FLOPPY.COM", ""),
            Err(DosError::AccessDenied)
        );
    }

    #[test]
    fn naming_a_second_program_before_the_first_starts_replaces_it() {
        let (mut dos, _, _) = booted();
        let mut host = host();
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        dos.run_program(&mut host, "A:\\FLOPPY.COM", "").unwrap();
        assert_eq!(dos.waiting.unwrap().name, "FLOPPY");
    }

    #[test]
    fn interrupt_20h_ends_the_program_with_a_return_code_of_zero() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        assert_eq!(dos.exit_code(), None);

        dos.run(
            Service::Terminate,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );

        assert_eq!(dos.exit_code(), Some(0));
        assert_eq!(dos.current_psp, None);
        assert_eq!(cpu.regs.seg(SegReg::CS), 0xF000);
        assert_eq!(cpu.ip, 0xD000);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
    }

    #[test]
    fn ending_a_program_when_none_is_running_does_nothing() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        cpu.ip = 0xD011;
        dos.run(
            Service::Terminate,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        assert_eq!(dos.exit_code(), None);
        assert_eq!(cpu.ip, 0xD011);
    }

    #[test]
    fn a_second_program_can_run_after_the_first_ends() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        let first = dos.current_psp;
        dos.run(
            Service::Terminate,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );

        assert_eq!(dos.run_program(&mut host, "A:\\FLOPPY.COM", ""), Ok(()));
        // Naming a program forgets the last one's return code.
        assert_eq!(dos.exit_code(), None);
        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        assert_eq!(dos.current_psp, first);
        assert_eq!(cpu.ip, 0x0100);
    }

    #[test]
    fn a_program_starts_with_all_of_memory_even_after_one_that_wrecked_it() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        mem.write_u8(0x01000, 0x00);
        mem.write_u16(0x22 * 4, 0x1234);
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        assert!(dos.current_psp.is_some());
        assert_eq!(arena::blocks(&mem).unwrap().len(), 2);
        // The program will come back to DOS when it ends.
        let psp = u32::from(dos.current_psp.unwrap()) * 16;
        assert_eq!(mem.read_u16(psp + 0x0A), 0xD000);
    }

    #[test]
    fn a_reset_forgets_the_running_program_and_keeps_one_that_is_waiting() {
        let (mut dos, mut cpu, mut mem) = booted();
        let mut host = host();
        dos.run_program(&mut host, "C:\\GAMES\\ROGUE.COM", "")
            .unwrap();
        dos.run(
            Service::Idle,
            &mut cpu,
            &mut mem,
            &mut Ports::new(),
            &mut host,
        );
        dos.reset(&mut host);
        assert_eq!(dos.current_psp, None);
        assert_eq!(dos.run_program(&mut host, "A:\\FLOPPY.COM", ""), Ok(()));
        dos.reset(&mut host);
        assert!(dos.waiting.is_some());
    }
}
