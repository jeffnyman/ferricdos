//! A machine for the tests of the DOS functions.

use super::{Dos, Service, functions, rom};
use crate::bios;
use crate::cpu::{Cpu, CpuModel, Flags, Reg8, Reg16, SegReg};
use crate::host::{Access, DosPath, Host, MemoryDrive};
use crate::io::Ports;
use crate::memory::{Memory, physical_address};

/// Where the tests' program has its stack when it calls DOS.
pub(super) const STACK: u16 = 0x8000;

/// Where the tests put a path or a buffer in the program's memory.
pub(super) const SCRATCH: u16 = 0x0200;

/// A machine the BIOS has set up, with DOS and a small program
/// loaded, and the processor as the program's `INT 21h` leaves it.
///
/// Its drive C holds the program, `README.TXT` ("Hello, world") and
/// `GAMES\ROGUE.EXE` ("MZ").
pub(super) struct Machine {
    pub dos: Dos,
    pub cpu: Cpu,
    pub mem: Memory,
    pub ports: Ports,
    pub host: Host,
    pub psp: u16,
}

impl Machine {
    pub fn new() -> Machine {
        Machine::build(false)
    }

    /// A machine whose DOS has the ANSI driver.
    pub fn with_ansi() -> Machine {
        Machine::build(true)
    }

    fn build(ansi: bool) -> Machine {
        let mut drive = MemoryDrive::new();
        drive.insert("TEST.COM", &[0x90]).unwrap();
        drive.insert("README.TXT", b"Hello, world").unwrap();
        drive.insert("GAMES\\ROGUE.EXE", b"MZ").unwrap();
        let mut host = Host::default();
        host.mount('C', Box::new(drive)).unwrap();

        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut ports = Ports::new();
        bios::install(&mut mem);
        rom::install(&mut mem);
        bios::run(bios::Service::PowerOn, &mut cpu, &mut mem, &mut ports);
        let mut dos = Dos::new(ansi);
        dos.boot(&mut cpu, &mut mem, &mut host);
        dos.run_program(&mut host, "C:\\TEST.COM", "").unwrap();
        dos.run(Service::Idle, &mut cpu, &mut mem, &mut ports, &mut host);
        let psp = dos.current_psp.unwrap();

        let mut machine = Machine {
            dos,
            cpu,
            mem,
            ports,
            host,
            psp,
        };
        machine.cpu.regs.set_seg(SegReg::DS, psp);
        machine.cpu.regs.set_seg(SegReg::ES, psp);
        machine.enter();
        machine
    }

    /// Puts the processor where an `INT 21h` from the program leaves
    /// it: past the entry point, with the return address and flags on
    /// the program's stack.
    pub fn enter(&mut self) {
        self.cpu.regs.set_seg(SegReg::SS, self.psp);
        self.cpu.regs.set16(Reg16::SP, STACK);
        self.cpu.regs.set_seg(SegReg::CS, 0xF000);
        self.cpu.ip = rom::FUNCTIONS_ENTRY + 1;
        let stack = physical_address(self.psp, STACK);
        self.mem.write_u16(stack, 0x0102);
        self.mem.write_u16(stack + 2, self.psp);
        self.mem.write_u16(stack + 4, 0);
    }

    /// Calls a function with a value in `DL`.
    pub fn call(&mut self, ah: u8, dl: u8) {
        self.cpu.regs.set8(Reg8::AH, ah);
        self.cpu.regs.set8(Reg8::DL, dl);
        self.again();
    }

    /// Calls a function with `AX` set whole and the other registers as
    /// they are.
    pub fn function(&mut self, ax: u16) {
        self.cpu.regs.set16(Reg16::AX, ax);
        self.again();
    }

    /// Runs the function over, as the processor does after waiting.
    pub fn again(&mut self) {
        self.cpu.ip = rom::FUNCTIONS_ENTRY + 1;
        functions::call(
            &mut self.dos,
            &mut self.cpu,
            &mut self.mem,
            &mut self.ports,
            &mut self.host,
        );
    }

    /// Types a key with a character.
    pub fn key(&mut self, character: u8) {
        bios::console::type_key(&mut self.mem, u16::from(character) | 0x1E00);
    }

    pub fn keys(&mut self, text: &[u8]) {
        for &character in text {
            self.key(character);
        }
    }

    pub fn al(&self) -> u8 {
        self.cpu.regs.get8(Reg8::AL)
    }

    pub fn ax(&self) -> u16 {
        self.cpu.regs.get16(Reg16::AX)
    }

    pub fn is_waiting(&self) -> bool {
        self.cpu.ip == rom::FUNCTIONS_WAIT
    }

    /// The flags the program gets back.
    pub fn returned(&self) -> Flags {
        Flags::from_image(self.mem.read_u16(physical_address(self.psp, STACK + 4)))
    }

    /// Whether the function reported failure, and if so the error
    /// code it left in `AX`.
    pub fn error(&self) -> Option<u16> {
        self.returned().contains(Flags::CF).then(|| self.ax())
    }

    /// A row of the screen, without the blanks at its end.
    pub fn row(&self, row: u32) -> String {
        let text: String = (0..80)
            .map(|column| char::from(self.mem.read_u8(0xB8000 + (row * 80 + column) * 2)))
            .collect();
        text.trim_end().to_string()
    }

    /// Where the cursor is, as (row, column).
    pub fn cursor(&self) -> (u8, u8) {
        let [column, row] = self.mem.read_u16(0x00450).to_le_bytes();
        (row, column)
    }

    /// Puts bytes in the program's memory at an offset.
    pub fn poke(&mut self, offset: u16, bytes: &[u8]) {
        self.mem.load(physical_address(self.psp, offset), bytes);
    }

    pub fn peek(&self, offset: u16, count: u16) -> Vec<u8> {
        (0..count)
            .map(|i| self.mem.read_u8(physical_address(self.psp, offset + i)))
            .collect()
    }

    /// Calls function 0Ah with a buffer at 0200h that holds `capacity`
    /// characters.
    pub fn read_line(&mut self, capacity: u8) {
        self.poke(SCRATCH, &[capacity, 0xEE]);
        self.cpu.regs.set_seg(SegReg::DS, self.psp);
        self.cpu.regs.set16(Reg16::DX, SCRATCH);
        self.call(0x0A, 0);
    }

    /// Leaves a path in the program's memory with `DS:DX` pointing at
    /// it.
    pub fn path(&mut self, path: &str) {
        self.poke(SCRATCH, path.as_bytes());
        self.poke(SCRATCH + path.len() as u16, &[0]);
        self.cpu.regs.set_seg(SegReg::DS, self.psp);
        self.cpu.regs.set16(Reg16::DX, SCRATCH);
    }

    /// What a file on drive C holds, read from outside DOS.
    pub fn file(&mut self, path: &str) -> Option<Vec<u8>> {
        let path = DosPath::parse(path).ok()?;
        let drive = self.host.drive('C')?;
        let file = drive.open(&path, Access::Read).ok()?;
        let mut bytes = vec![0; 4096];
        let count = drive.read(file, &mut bytes).ok()?;
        drive.close(file);
        bytes.truncate(count);
        Some(bytes)
    }
}
