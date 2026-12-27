//! The console: keys in and characters out.
//!
//! These are the functions DOS inherited from CP/M, and the ones a
//! small program reaches for first. They are built from their
//! descriptions in Ralf Brown's Interrupt List:
//!
//! ```text
//! 01h  wait for a key, show it, and return it in AL
//! 02h  print the character in DL
//! 06h  with DL = FFh, return a key in AL if one is waiting and say
//!      through the zero flag whether one was; otherwise print DL
//! 07h  wait for a key and return it in AL
//! 08h  the same, watching for Ctrl-C
//! 09h  print the string at DS:DX, which ends with a dollar sign
//! 0Ah  read a line into the buffer at DS:DX
//! 0Bh  return FFh in AL if a key is waiting and 00h if not
//! 0Ch  forget the keys typed so far, then do function AL if it is
//!      one of 01h, 06h, 07h, 08h or 0Ah
//! ```
//!
//! and interrupt 29h, which prints the character in `AL` and nothing
//! more.
//!
//! **Keys.** A key comes from the BIOS's keyboard buffer as a
//! character and a scan code. A key with no character, such as F1 or
//! an arrow, reaches the program as two bytes: a zero, and then the
//! scan code the next time the program asks.
//!
//! **Waiting.** A key only arrives when the processor takes the
//! keyboard's interrupt, so a function cannot wait inside Rust. It
//! sends the processor to a spot in the ROM that halts until an
//! interrupt has been handled and then starts the function over. For
//! that to work a function changes nothing until it has what it needs,
//! or else keeps what it has done so far where it will find it again.
//!
//! **Printing.** Characters go out through the BIOS's teletype
//! routine, which obeys carriage return, line feed, backspace and
//! bell. DOS adds one thing: a tab moves to the next column that is a
//! multiple of eight. Function 06h and interrupt 29h do not get that.
//!
//! **Ctrl-C.** Every function here except 06h and 07h watches for
//! Ctrl-C, and for Ctrl-Break, which the BIOS reports separately. When
//! it sees one, DOS prints `^C` and raises interrupt 23h. A program
//! that has not replaced that interrupt's routine is ended. One that
//! has gets to decide: if its routine returns with `IRET`, or with a
//! far return and the carry flag clear, the function starts over. A
//! far return with the carry flag set ends the program.
//!
//! **Reading a line.** The buffer's first byte says how many
//! characters it can hold, counting the carriage return that ends the
//! line. DOS fills in the second byte with how many were typed, not
//! counting the carriage return, and the characters follow. Backspace
//! rubs out a character and Esc throws the line away. When the buffer
//! is full, further keys are refused.
//!
//! Left out for now: the editing keys that recall the previous line
//! (F1 to F5 and friends), Ctrl-S to pause output and Ctrl-P to copy
//! it to the printer, and input or output that has been redirected to
//! a file. A tab rubbed out of a line being typed takes one column
//! with it, however many it filled.

use super::{Dos, rom};
use crate::bios::console as bios;
use crate::bios::set_returned_flags;
use crate::cpu::{Cpu, Flags, Reg8, Reg16, SegReg};
use crate::io::Ports;
use crate::memory::{Memory, physical_address};

const CTRL_C: u8 = 0x03;
const BELL: u8 = 0x07;
const BACKSPACE: u8 = 0x08;
const TAB: u8 = 0x09;
const LINE_FEED: u8 = 0x0A;
const CARRIAGE_RETURN: u8 = 0x0D;
const ESCAPE: u8 = 0x1B;

/// What ends a string for function 09h.
const END_OF_STRING: u8 = b'$';

/// How far apart tab stops are.
const TAB_WIDTH: u8 = 8;

/// What the console functions remember between calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Console {
    /// The scan code of a key with no character, once the zero that
    /// announces it has been returned and until the program asks for
    /// the rest.
    scan_code: Option<u8>,
    /// How many characters of a line have been typed, while function
    /// 0Ah is waiting for more.
    line_length: Option<u8>,
    /// Where the stack pointer was when interrupt 23h was raised, for
    /// telling how the program's routine returned.
    break_stack: Option<u16>,
}

/// Runs the console function in `AH`.
pub(super) fn call(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let mut function = cpu.regs.get8(Reg8::AH);

    if function == 0x0C {
        bios::discard_keys(mem);
        dos.console.scan_code = None;
        dos.console.line_length = None;
        function = cpu.regs.get8(Reg8::AL);
        if !matches!(function, 0x01 | 0x06 | 0x07 | 0x08 | 0x0A) {
            return;
        }
        // From here on this is a call to that function. If it has to
        // wait and start over, it must not forget the keys again.
        cpu.regs.set8(Reg8::AH, function);
    }

    let watches_for_break = !matches!(function, 0x06 | 0x07);
    if watches_for_break && break_typed(mem) {
        return raise_break(dos, cpu, mem, ports);
    }

    match function {
        0x01 => match read(dos, mem) {
            Some(character) => {
                print(mem, ports, character);
                cpu.regs.set8(Reg8::AL, character);
            }
            None => wait(cpu),
        },
        0x02 => {
            let character = cpu.regs.get8(Reg8::DL);
            print(mem, ports, character);
            // DOS returns the last character it sent to the screen,
            // which for a tab is a space.
            let last = if character == TAB { b' ' } else { character };
            cpu.regs.set8(Reg8::AL, last);
        }
        0x06 => direct(dos, cpu, mem, ports),
        0x07 | 0x08 => match read(dos, mem) {
            Some(character) => cpu.regs.set8(Reg8::AL, character),
            None => wait(cpu),
        },
        0x09 => print_string(cpu, mem, ports),
        0x0A => read_line(dos, cpu, mem, ports),
        0x0B => {
            let waiting = dos.console.scan_code.is_some() || bios::next_key(mem).is_some();
            cpu.regs.set8(Reg8::AL, if waiting { 0xFF } else { 0x00 });
        }
        _ => {}
    }
}

/// Interrupt 29h: prints the character in `AL`.
pub(super) fn fast_output(cpu: &Cpu, mem: &mut Memory, ports: &mut Ports) {
    bios::print(mem, ports, cpu.regs.get8(Reg8::AL));
}

/// Function 06h: reads a key without waiting if `DL` is FFh, and
/// prints `DL` if it is anything else.
fn direct(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let character = cpu.regs.get8(Reg8::DL);
    if character != 0xFF {
        bios::print(mem, ports, character);
        cpu.regs.set8(Reg8::AL, character);
        return;
    }
    let key = read(dos, mem);
    cpu.regs.set8(Reg8::AL, key.unwrap_or(0));
    set_returned_flags(cpu, mem, Flags::ZF, key.is_none());
}

/// Function 09h: prints the string at `DS:DX` up to its dollar sign.
fn print_string(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let segment = cpu.regs.seg(SegReg::DS);
    let start = cpu.regs.get16(Reg16::DX);
    // A string with no dollar sign runs once around the segment and
    // stops.
    for distance in 0..=u16::MAX {
        let character = mem.read_u8(physical_address(segment, start.wrapping_add(distance)));
        if character == END_OF_STRING {
            break;
        }
        print(mem, ports, character);
    }
    cpu.regs.set8(Reg8::AL, END_OF_STRING);
}

/// Function 0Ah: reads a line into the buffer at `DS:DX`.
fn read_line(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let segment = cpu.regs.seg(SegReg::DS);
    let buffer = cpu.regs.get16(Reg16::DX);
    let at = |offset: u8| physical_address(segment, buffer.wrapping_add(u16::from(offset)));

    let capacity = mem.read_u8(at(0));
    if capacity == 0 {
        return;
    }
    // The characters typed so far are in the buffer. How many there
    // are is kept here, since the buffer's own count is only filled
    // in at the end.
    let mut length = dos.console.line_length.take().unwrap_or(0);

    loop {
        let Some(character) = read(dos, mem) else {
            dos.console.line_length = Some(length);
            return wait(cpu);
        };
        match character {
            CTRL_C => return raise_break(dos, cpu, mem, ports),
            CARRIAGE_RETURN => {
                mem.write_u8(at(2).wrapping_add(u32::from(length)), CARRIAGE_RETURN);
                mem.write_u8(at(1), length);
                print(mem, ports, CARRIAGE_RETURN);
                return;
            }
            BACKSPACE => {
                if length > 0 {
                    length -= 1;
                    let erased = mem.read_u8(at(2).wrapping_add(u32::from(length)));
                    for _ in 0..width(erased) {
                        for step in [BACKSPACE, b' ', BACKSPACE] {
                            bios::print(mem, ports, step);
                        }
                    }
                }
            }
            ESCAPE => {
                for step in [b'\\', CARRIAGE_RETURN, LINE_FEED] {
                    bios::print(mem, ports, step);
                }
                length = 0;
            }
            // A key with no character: take its scan code too, and
            // ignore it.
            0 => {
                read(dos, mem);
            }
            LINE_FEED => {}
            // One place is kept for the carriage return.
            _ if length < capacity - 1 => {
                mem.write_u8(at(2).wrapping_add(u32::from(length)), character);
                length += 1;
                if width(character) == 2 {
                    bios::print(mem, ports, b'^');
                    bios::print(mem, ports, character + b'@');
                } else {
                    print(mem, ports, character);
                }
            }
            _ => bios::print(mem, ports, BELL),
        }
    }
}

/// How many columns a character of a typed line takes on the screen.
/// A control character shows as a caret and a letter.
fn width(character: u8) -> u8 {
    if character < b' ' && character != TAB {
        2
    } else {
        1
    }
}

/// Takes the next byte the keyboard has for a program, if there is
/// one: a key's character, or for a key with no character a zero and
/// then, the next time, its scan code.
fn read(dos: &mut Dos, mem: &mut Memory) -> Option<u8> {
    if let Some(scan_code) = dos.console.scan_code.take() {
        return Some(scan_code);
    }
    let [character, scan_code] = bios::take_key(mem)?.to_le_bytes();
    if character == 0 {
        dos.console.scan_code = Some(scan_code);
    }
    Some(character)
}

/// Prints a character as DOS does, with a tab filled out with spaces
/// to the next tab stop.
fn print(mem: &mut Memory, ports: &mut Ports, character: u8) {
    if character != TAB {
        return bios::print(mem, ports, character);
    }
    loop {
        bios::print(mem, ports, b' ');
        if bios::cursor_column(mem).is_multiple_of(TAB_WIDTH) {
            break;
        }
    }
}

/// Sends the processor to wait for an interrupt and then start the
/// function over.
fn wait(cpu: &mut Cpu) {
    cpu.ip = rom::FUNCTIONS_WAIT;
}

/// Whether Ctrl-Break has been pressed, or Ctrl-C is the next key
/// waiting. Either is taken out of the way.
fn break_typed(mem: &mut Memory) -> bool {
    if bios::take_break(mem) {
        return true;
    }
    let next_is_ctrl_c = bios::next_key(mem).is_some_and(|key| key.to_le_bytes()[0] == CTRL_C);
    if next_is_ctrl_c {
        bios::take_key(mem);
    }
    next_is_ctrl_c
}

/// Answers a Ctrl-C: prints `^C` and sends the processor to raise
/// interrupt 23h, noting where the stack is so that
/// [`break_returned`] can tell how the routine came back.
fn raise_break(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    for character in [b'^', b'C', CARRIAGE_RETURN, LINE_FEED] {
        bios::print(mem, ports, character);
    }
    dos.console.scan_code = None;
    dos.console.line_length = None;
    dos.console.break_stack = Some(cpu.regs.get16(Reg16::SP));
    cpu.ip = rom::BREAK;
}

/// Decides what happens after a program's routine for interrupt 23h
/// has returned.
///
/// A routine that returned with `IRET` has left the stack where it
/// was, and the function that was interrupted starts over. A far
/// return leaves the flags on the stack. Those are dropped, and what
/// the routine left in the carry flag decides: set ends the program,
/// clear starts the function over.
pub(super) fn break_returned(dos: &mut Dos, cpu: &mut Cpu, mem: &mut Memory) {
    let Some(stack) = dos.console.break_stack.take() else {
        return;
    };
    if cpu.regs.get16(Reg16::SP) == stack {
        return;
    }
    cpu.regs.set16(Reg16::SP, stack);
    if cpu.flags.contains(Flags::CF) {
        dos.end_program(cpu, mem, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios as firmware;
    use crate::cpu::CpuModel;
    use crate::dos::{functions, program};

    /// Where the tests' program has its stack when it calls DOS.
    const STACK: u16 = 0x8000;

    /// A machine the BIOS has set up, with DOS and a small program
    /// loaded, and the processor as the program's `INT 21h` leaves it.
    struct Machine {
        dos: Dos,
        cpu: Cpu,
        mem: Memory,
        ports: Ports,
        psp: u16,
    }

    impl Machine {
        fn new() -> Machine {
            let mut cpu = Cpu::new(CpuModel::Intel8088);
            let mut mem = Memory::new();
            let mut ports = Ports::new();
            firmware::install(&mut mem);
            rom::install(&mut mem);
            firmware::run(firmware::Service::PowerOn, &mut cpu, &mut mem, &mut ports);
            let mut dos = Dos::default();
            dos.boot(&mut cpu, &mut mem);
            let image = program::Program {
                path: "C:\\TEST.COM".into(),
                name: "TEST".into(),
                image: vec![0x90],
                tail: Vec::new(),
            };
            let psp = program::load(&mut cpu, &mut mem, &image, None).unwrap();
            dos.current_psp = Some(psp);

            let mut machine = Machine {
                dos,
                cpu,
                mem,
                ports,
                psp,
            };
            machine.enter();
            machine
        }

        /// Puts the processor where an `INT 21h` from the program
        /// leaves it: past the entry point, with the return address
        /// and flags on the program's stack.
        fn enter(&mut self) {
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
        fn call(&mut self, ah: u8, dl: u8) {
            self.cpu.regs.set8(Reg8::AH, ah);
            self.cpu.regs.set8(Reg8::DL, dl);
            self.again();
        }

        /// Runs the function over, as the processor does after waiting.
        fn again(&mut self) {
            self.cpu.ip = rom::FUNCTIONS_ENTRY + 1;
            functions::call(&mut self.dos, &mut self.cpu, &mut self.mem, &mut self.ports);
        }

        /// Types a key with a character.
        fn key(&mut self, character: u8) {
            bios::type_key(&mut self.mem, u16::from(character) | 0x1E00);
        }

        fn keys(&mut self, text: &[u8]) {
            for &character in text {
                self.key(character);
            }
        }

        fn al(&self) -> u8 {
            self.cpu.regs.get8(Reg8::AL)
        }

        fn is_waiting(&self) -> bool {
            self.cpu.ip == rom::FUNCTIONS_WAIT
        }

        /// The flags the program gets back.
        fn returned(&self) -> Flags {
            Flags::from_image(self.mem.read_u16(physical_address(self.psp, STACK + 4)))
        }

        /// A row of the screen, without the blanks at its end.
        fn row(&self, row: u32) -> String {
            let text: String = (0..80)
                .map(|column| char::from(self.mem.read_u8(0xB8000 + (row * 80 + column) * 2)))
                .collect();
            text.trim_end().to_string()
        }

        /// Where the cursor is, as (row, column).
        fn cursor(&self) -> (u8, u8) {
            let [column, row] = self.mem.read_u16(0x00450).to_le_bytes();
            (row, column)
        }

        /// Puts bytes in the program's memory at an offset.
        fn poke(&mut self, offset: u16, bytes: &[u8]) {
            self.mem.load(physical_address(self.psp, offset), bytes);
        }

        fn peek(&self, offset: u16, count: u16) -> Vec<u8> {
            (0..count)
                .map(|i| self.mem.read_u8(physical_address(self.psp, offset + i)))
                .collect()
        }

        /// Calls function 0Ah with a buffer at 0200h that holds
        /// `capacity` characters.
        fn read_line(&mut self, capacity: u8) {
            self.poke(0x0200, &[capacity, 0xEE]);
            self.cpu.regs.set_seg(SegReg::DS, self.psp);
            self.cpu.regs.set16(Reg16::DX, 0x0200);
            self.call(0x0A, 0);
        }
    }

    // --- Printing ----------------------------------------------------------

    #[test]
    fn function_02h_prints_a_character_and_moves_the_cursor() {
        let mut machine = Machine::new();
        machine.call(0x02, b'A');
        machine.call(0x02, b'b');
        assert_eq!(machine.row(0), "Ab");
        assert_eq!(machine.cursor(), (0, 2));
        assert_eq!(machine.al(), b'b');
    }

    #[test]
    fn a_carriage_return_and_line_feed_start_a_new_line() {
        let mut machine = Machine::new();
        for &character in b"one\r\ntwo" {
            machine.call(0x02, character);
        }
        assert_eq!(machine.row(0), "one");
        assert_eq!(machine.row(1), "two");
        assert_eq!(machine.cursor(), (1, 3));
    }

    #[test]
    fn a_tab_moves_to_the_next_multiple_of_eight() {
        let mut machine = Machine::new();
        machine.call(0x02, b'a');
        machine.call(0x02, TAB);
        assert_eq!(machine.cursor(), (0, 8));
        // What DOS last sent to the screen was a space.
        assert_eq!(machine.al(), b' ');
        machine.call(0x02, b'b');
        assert_eq!(machine.row(0), "a       b");
        // From a tab stop, a tab goes all the way to the next.
        machine.call(0x02, TAB);
        machine.call(0x02, TAB);
        assert_eq!(machine.cursor(), (0, 24));
    }

    #[test]
    fn a_tab_near_the_end_of_a_row_goes_to_the_start_of_the_next() {
        let mut machine = Machine::new();
        for _ in 0..77 {
            machine.call(0x02, b'x');
        }
        machine.call(0x02, TAB);
        assert_eq!(machine.cursor(), (1, 0));
    }

    #[test]
    fn function_09h_prints_up_to_the_dollar_sign() {
        let mut machine = Machine::new();
        machine.poke(0x0200, b"Hello, world!\r\n$ not this");
        machine.cpu.regs.set_seg(SegReg::DS, machine.psp);
        machine.cpu.regs.set16(Reg16::DX, 0x0200);
        machine.call(0x09, 0);
        assert_eq!(machine.row(0), "Hello, world!");
        assert_eq!(machine.cursor(), (1, 0));
        assert_eq!(machine.al(), b'$');
    }

    #[test]
    fn a_string_that_is_only_a_dollar_sign_prints_nothing() {
        let mut machine = Machine::new();
        machine.poke(0x0200, b"$");
        machine.cpu.regs.set_seg(SegReg::DS, machine.psp);
        machine.cpu.regs.set16(Reg16::DX, 0x0200);
        machine.call(0x09, 0);
        assert_eq!(machine.cursor(), (0, 0));
    }

    #[test]
    fn a_string_with_no_dollar_sign_stops_after_one_trip_around_the_segment() {
        let mut machine = Machine::new();
        // An empty segment: 64 KB of zeros and no dollar sign.
        machine.cpu.regs.set_seg(SegReg::DS, 0x9000);
        machine.cpu.regs.set16(Reg16::DX, 0x0000);
        machine.call(0x09, 0);
        assert_eq!(machine.al(), b'$');
    }

    #[test]
    fn a_string_expands_its_tabs() {
        let mut machine = Machine::new();
        machine.poke(0x0200, b"a\tb$");
        machine.cpu.regs.set_seg(SegReg::DS, machine.psp);
        machine.cpu.regs.set16(Reg16::DX, 0x0200);
        machine.call(0x09, 0);
        assert_eq!(machine.row(0), "a       b");
    }

    #[test]
    fn interrupt_29h_prints_the_character_in_al() {
        let mut machine = Machine::new();
        machine.cpu.regs.set8(Reg8::AL, b'Z');
        fast_output(&machine.cpu, &mut machine.mem, &mut machine.ports);
        assert_eq!(machine.row(0), "Z");
        assert_eq!(machine.cursor(), (0, 1));
    }

    #[test]
    fn function_06h_prints_a_character_as_it_is() {
        let mut machine = Machine::new();
        machine.call(0x06, b'Q');
        assert_eq!(machine.row(0), "Q");
        assert_eq!(machine.al(), b'Q');
        // A tab is not filled out: the BIOS prints its symbol.
        machine.call(0x06, TAB);
        assert_eq!(machine.cursor(), (0, 2));
    }

    // --- Reading keys ------------------------------------------------------

    #[test]
    fn function_07h_returns_a_key_without_showing_it() {
        let mut machine = Machine::new();
        machine.key(b'k');
        machine.call(0x07, 0);
        assert_eq!(machine.al(), b'k');
        assert_eq!(machine.row(0), "");
        assert!(!machine.is_waiting());
    }

    #[test]
    fn function_08h_does_the_same() {
        let mut machine = Machine::new();
        machine.key(b'k');
        machine.call(0x08, 0);
        assert_eq!(machine.al(), b'k');
        assert_eq!(machine.row(0), "");
    }

    #[test]
    fn function_01h_returns_a_key_and_shows_it() {
        let mut machine = Machine::new();
        machine.key(b'k');
        machine.call(0x01, 0);
        assert_eq!(machine.al(), b'k');
        assert_eq!(machine.row(0), "k");
        assert_eq!(machine.cursor(), (0, 1));
    }

    #[test]
    fn with_no_key_a_function_waits_and_changes_nothing() {
        for function in [0x01, 0x07, 0x08] {
            let mut machine = Machine::new();
            machine.cpu.regs.set8(Reg8::AL, 0x55);
            machine.call(function, 0);
            assert!(machine.is_waiting(), "function {function:02X}h");
            assert_eq!(machine.al(), 0x55);
            assert_eq!(machine.cpu.regs.get8(Reg8::AH), function);

            // A key arrives, and the function starts over.
            machine.key(b'z');
            machine.again();
            assert!(!machine.is_waiting());
            assert_eq!(machine.al(), b'z');
        }
    }

    #[test]
    fn keys_come_out_in_the_order_they_were_typed() {
        let mut machine = Machine::new();
        machine.keys(b"abc");
        let mut read = Vec::new();
        for _ in 0..3 {
            machine.call(0x07, 0);
            read.push(machine.al());
        }
        assert_eq!(read, b"abc");
    }

    #[test]
    fn a_key_with_no_character_comes_as_a_zero_and_then_its_scan_code() {
        let mut machine = Machine::new();
        // F1: scan code 3Bh and no character.
        bios::type_key(&mut machine.mem, 0x3B00);
        machine.key(b'a');

        machine.call(0x07, 0);
        assert_eq!(machine.al(), 0x00);
        machine.call(0x07, 0);
        assert_eq!(machine.al(), 0x3B);
        machine.call(0x07, 0);
        assert_eq!(machine.al(), b'a');
    }

    #[test]
    fn the_scan_code_is_ready_without_another_key_being_typed() {
        let mut machine = Machine::new();
        bios::type_key(&mut machine.mem, 0x4800);
        machine.call(0x07, 0);
        machine.call(0x0B, 0);
        assert_eq!(machine.al(), 0xFF);
        machine.call(0x07, 0);
        assert!(!machine.is_waiting());
        assert_eq!(machine.al(), 0x48);
    }

    #[test]
    fn function_0bh_says_whether_a_key_is_waiting_and_leaves_it() {
        let mut machine = Machine::new();
        machine.call(0x0B, 0);
        assert_eq!(machine.al(), 0x00);
        machine.key(b'k');
        machine.call(0x0B, 0);
        assert_eq!(machine.al(), 0xFF);
        machine.call(0x0B, 0);
        assert_eq!(machine.al(), 0xFF);
        machine.call(0x07, 0);
        assert_eq!(machine.al(), b'k');
    }

    #[test]
    fn function_06h_reads_a_key_if_there_is_one_and_never_waits() {
        let mut machine = Machine::new();
        machine.call(0x06, 0xFF);
        assert!(!machine.is_waiting());
        assert_eq!(machine.al(), 0x00);
        assert!(machine.returned().contains(Flags::ZF));

        machine.key(b'k');
        machine.call(0x06, 0xFF);
        assert_eq!(machine.al(), b'k');
        assert!(!machine.returned().contains(Flags::ZF));
        assert_eq!(machine.row(0), "");
    }

    #[test]
    fn function_0ch_forgets_what_was_typed() {
        let mut machine = Machine::new();
        machine.keys(b"abc");
        machine.cpu.regs.set8(Reg8::AL, 0x00);
        machine.call(0x0C, 0);
        machine.call(0x0B, 0);
        assert_eq!(machine.al(), 0x00);
    }

    #[test]
    fn function_0ch_forgets_half_of_a_key_too() {
        let mut machine = Machine::new();
        bios::type_key(&mut machine.mem, 0x3B00);
        machine.call(0x07, 0);
        machine.cpu.regs.set8(Reg8::AL, 0x00);
        machine.call(0x0C, 0);
        machine.call(0x0B, 0);
        assert_eq!(machine.al(), 0x00);
    }

    #[test]
    fn function_0ch_can_go_on_to_read_a_key_typed_afterward() {
        let mut machine = Machine::new();
        machine.keys(b"old");
        machine.cpu.regs.set8(Reg8::AL, 0x07);
        machine.call(0x0C, 0);
        // The old keys are gone, so it waits, now as function 07h.
        assert!(machine.is_waiting());
        assert_eq!(machine.cpu.regs.get8(Reg8::AH), 0x07);

        machine.key(b'n');
        machine.again();
        assert!(!machine.is_waiting());
        assert_eq!(machine.al(), b'n');
    }

    #[test]
    fn function_0ch_ignores_a_function_it_does_not_chain_to() {
        let mut machine = Machine::new();
        machine.cpu.regs.set8(Reg8::AL, 0x02);
        machine.call(0x0C, b'X');
        assert_eq!(machine.row(0), "");
        assert_eq!(machine.cpu.regs.get8(Reg8::AH), 0x0C);
    }

    // --- Reading a line ------------------------------------------------------

    #[test]
    fn a_line_is_read_up_to_the_enter_key() {
        let mut machine = Machine::new();
        machine.keys(b"dir\r");
        machine.read_line(10);
        assert!(!machine.is_waiting());
        // The capacity, the count, the characters, a carriage return.
        assert_eq!(machine.peek(0x0200, 6), b"\x0A\x03dir\r");
        assert_eq!(machine.row(0), "dir");
        // The cursor is back at the start of the line.
        assert_eq!(machine.cursor(), (0, 0));
    }

    #[test]
    fn a_line_waits_for_more_keys_and_keeps_what_was_typed() {
        let mut machine = Machine::new();
        machine.keys(b"di");
        machine.read_line(10);
        assert!(machine.is_waiting());
        assert_eq!(machine.row(0), "di");
        // The count is not filled in until the line is finished.
        assert_eq!(machine.peek(0x0201, 1), [0xEE]);

        machine.keys(b"r\r");
        machine.again();
        assert!(!machine.is_waiting());
        assert_eq!(machine.peek(0x0200, 6), b"\x0A\x03dir\r");
        assert_eq!(machine.row(0), "dir");
    }

    #[test]
    fn an_empty_line_is_a_count_of_zero_and_a_carriage_return() {
        let mut machine = Machine::new();
        machine.keys(b"\r");
        machine.read_line(10);
        assert_eq!(machine.peek(0x0201, 2), [0x00, 0x0D]);
    }

    #[test]
    fn backspace_rubs_out_the_last_character() {
        let mut machine = Machine::new();
        machine.keys(b"dix\x08r\r");
        machine.read_line(10);
        assert_eq!(machine.peek(0x0201, 5), b"\x03dir\r");
        assert_eq!(machine.row(0), "dir");
    }

    #[test]
    fn backspace_at_the_start_of_a_line_does_nothing() {
        let mut machine = Machine::new();
        machine.keys(b"\x08\x08a\r");
        machine.read_line(10);
        assert_eq!(machine.peek(0x0201, 3), b"\x01a\r");
        assert_eq!(machine.row(0), "a");
    }

    #[test]
    fn escape_throws_the_line_away_and_starts_a_new_one() {
        let mut machine = Machine::new();
        machine.keys(b"wrong\x1Bright\r");
        machine.read_line(10);
        assert_eq!(machine.peek(0x0201, 7), b"\x05right\r");
        assert_eq!(machine.row(0), "wrong\\");
        assert_eq!(machine.row(1), "right");
    }

    #[test]
    fn a_full_buffer_refuses_more_characters_and_still_takes_enter() {
        let mut machine = Machine::new();
        machine.keys(b"abcdef\r");
        // Room for three characters and the carriage return.
        machine.read_line(4);
        assert_eq!(machine.peek(0x0200, 6), b"\x04\x03abc\r");
        assert_eq!(machine.row(0), "abc");
        // What lies past the buffer is not written.
        assert_eq!(machine.peek(0x0206, 1), [0x00]);
    }

    #[test]
    fn a_buffer_for_one_character_holds_only_the_carriage_return() {
        let mut machine = Machine::new();
        machine.keys(b"abc\r");
        machine.read_line(1);
        assert_eq!(machine.peek(0x0200, 3), b"\x01\x00\r");
    }

    #[test]
    fn a_buffer_for_no_characters_returns_at_once() {
        let mut machine = Machine::new();
        machine.keys(b"abc\r");
        machine.read_line(0);
        assert!(!machine.is_waiting());
        assert_eq!(machine.peek(0x0200, 2), [0x00, 0xEE]);
        // The keys are still there.
        machine.call(0x0B, 0);
        assert_eq!(machine.al(), 0xFF);
    }

    #[test]
    fn a_control_character_in_a_line_shows_as_a_caret_and_a_letter() {
        let mut machine = Machine::new();
        machine.keys(b"a\x01b\r");
        machine.read_line(10);
        assert_eq!(machine.peek(0x0201, 5), b"\x03a\x01b\r");
        assert_eq!(machine.row(0), "a^Ab");
    }

    #[test]
    fn rubbing_out_a_control_character_takes_both_of_its_columns() {
        let mut machine = Machine::new();
        machine.keys(b"a\x01\x08");
        machine.read_line(10);
        assert_eq!(machine.row(0), "a");
        assert_eq!(machine.cursor(), (0, 1));
    }

    #[test]
    fn keys_with_no_character_are_ignored_in_a_line() {
        let mut machine = Machine::new();
        machine.key(b'a');
        bios::type_key(&mut machine.mem, 0x3B00);
        machine.keys(b"b\r");
        machine.read_line(10);
        assert_eq!(machine.peek(0x0201, 4), b"\x02ab\r");
    }

    #[test]
    fn a_new_line_does_not_carry_on_from_an_old_one() {
        let mut machine = Machine::new();
        machine.keys(b"one\r");
        machine.read_line(10);
        machine.keys(b"two\r");
        machine.read_line(10);
        assert_eq!(machine.peek(0x0201, 5), b"\x03two\r");
    }

    #[test]
    fn function_0ch_can_go_on_to_read_a_line() {
        let mut machine = Machine::new();
        machine.keys(b"old");
        machine.poke(0x0200, &[10, 0]);
        machine.cpu.regs.set_seg(SegReg::DS, machine.psp);
        machine.cpu.regs.set16(Reg16::DX, 0x0200);
        machine.cpu.regs.set8(Reg8::AL, 0x0A);
        machine.call(0x0C, 0);
        assert!(machine.is_waiting());

        machine.keys(b"new\r");
        machine.again();
        assert_eq!(machine.peek(0x0201, 5), b"\x03new\r");
    }

    // --- Ctrl-C --------------------------------------------------------------

    /// Whether the processor has been sent to raise interrupt 23h.
    fn is_breaking(machine: &Machine) -> bool {
        machine.cpu.ip == rom::BREAK
    }

    #[test]
    fn ctrl_c_waiting_at_the_keyboard_interrupts_a_function() {
        for function in [0x01, 0x02, 0x08, 0x09, 0x0A, 0x0B] {
            let mut machine = Machine::new();
            machine.key(CTRL_C);
            machine.poke(0x0200, b"\x10$");
            machine.cpu.regs.set_seg(SegReg::DS, machine.psp);
            machine.cpu.regs.set16(Reg16::DX, 0x0200);
            machine.call(function, b'x');

            assert!(is_breaking(&machine), "function {function:02X}h");
            assert_eq!(machine.row(0), "^C");
            assert_eq!(machine.cursor(), (1, 0));
            // The Ctrl-C itself is gone.
            assert_eq!(bios::next_key(&machine.mem), None);
        }
    }

    #[test]
    fn functions_06h_and_07h_take_ctrl_c_as_a_key_like_any_other() {
        let mut machine = Machine::new();
        machine.key(CTRL_C);
        machine.call(0x07, 0);
        assert!(!is_breaking(&machine));
        assert_eq!(machine.al(), CTRL_C);

        machine.key(CTRL_C);
        machine.call(0x06, 0xFF);
        assert!(!is_breaking(&machine));
        assert_eq!(machine.al(), CTRL_C);
        assert_eq!(machine.row(0), "");
    }

    #[test]
    fn ctrl_c_behind_another_key_waits_its_turn() {
        let mut machine = Machine::new();
        machine.keys(b"a\x03");
        machine.call(0x08, 0);
        assert!(!is_breaking(&machine));
        assert_eq!(machine.al(), b'a');
        machine.call(0x08, 0);
        assert!(is_breaking(&machine));
    }

    #[test]
    fn ctrl_c_typed_into_a_line_interrupts_it() {
        let mut machine = Machine::new();
        machine.keys(b"di\x03");
        machine.read_line(10);
        assert!(is_breaking(&machine));
        assert_eq!(machine.row(0), "di^C");
        assert_eq!(machine.dos.console.line_length, None);
    }

    #[test]
    fn ctrl_break_interrupts_a_function_too() {
        let mut machine = Machine::new();
        // What the BIOS leaves behind for Ctrl-Break.
        machine.mem.write_u8(0x00471, 0x80);
        bios::type_key(&mut machine.mem, 0x0000);
        machine.call(0x02, b'x');
        assert!(is_breaking(&machine));
        assert_eq!(machine.mem.read_u8(0x00471), 0x00);
        assert_eq!(bios::next_key(&machine.mem), None);
    }

    /// A machine in which Ctrl-C has interrupted function 08h and the
    /// program's routine for interrupt 23h is about to return.
    fn breaking() -> Machine {
        let mut machine = Machine::new();
        machine.key(CTRL_C);
        machine.call(0x08, 0);
        assert_eq!(machine.dos.console.break_stack, Some(STACK));
        machine.cpu.ip = rom::BREAK_RETURNED + 1;
        machine
    }

    #[test]
    fn a_routine_that_returns_with_iret_lets_the_function_start_over() {
        let mut machine = breaking();
        break_returned(&mut machine.dos, &mut machine.cpu, &mut machine.mem);
        assert_eq!(machine.cpu.regs.get16(Reg16::SP), STACK);
        assert_eq!(machine.cpu.ip, rom::BREAK_RETURNED + 1);
        assert!(machine.dos.current_psp.is_some());
        assert_eq!(machine.dos.console.break_stack, None);
    }

    #[test]
    fn a_far_return_with_carry_clear_lets_the_function_start_over() {
        let mut machine = breaking();
        // A far return leaves the flags from the interrupt on the stack.
        machine.cpu.regs.set16(Reg16::SP, STACK - 2);
        machine.cpu.flags.remove(Flags::CF);
        break_returned(&mut machine.dos, &mut machine.cpu, &mut machine.mem);
        assert_eq!(machine.cpu.regs.get16(Reg16::SP), STACK);
        assert!(machine.dos.current_psp.is_some());
    }

    #[test]
    fn a_far_return_with_carry_set_ends_the_program() {
        let mut machine = breaking();
        machine.cpu.regs.set16(Reg16::SP, STACK - 2);
        machine.cpu.flags.insert(Flags::CF);
        break_returned(&mut machine.dos, &mut machine.cpu, &mut machine.mem);
        assert_eq!(machine.dos.current_psp, None);
        assert_eq!(machine.dos.exit_code(), Some(0));
        assert_eq!(machine.cpu.ip, rom::IDLE);
    }

    #[test]
    fn the_entry_point_after_a_break_does_nothing_when_there_was_no_break() {
        let mut machine = Machine::new();
        machine.cpu.regs.set16(Reg16::SP, 0x1234);
        break_returned(&mut machine.dos, &mut machine.cpu, &mut machine.mem);
        assert_eq!(machine.cpu.regs.get16(Reg16::SP), 0x1234);
        assert!(machine.dos.current_psp.is_some());
    }

    #[test]
    fn a_break_forgets_half_of_a_key() {
        let mut machine = Machine::new();
        bios::type_key(&mut machine.mem, 0x3B00);
        machine.call(0x07, 0);
        machine.key(CTRL_C);
        machine.call(0x08, 0);
        assert!(is_breaking(&machine));
        assert_eq!(machine.dos.console.scan_code, None);
    }
}
