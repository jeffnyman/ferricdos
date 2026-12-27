//! The keyboard, as the BIOS presents it.
//!
//! The keyboard sends a byte whenever a key moves, and each byte raises
//! interrupt 9. The routine for it is where raw key movements become
//! typing. It keeps track of which of Shift, Ctrl, and Alt are down
//! and which locks are on, works out what each key press means given
//! those, and queues the result in a small buffer in the BIOS data
//! area for a program to collect later. That buffer is why you can
//! type ahead of a busy program.
//!
//! Collecting is interrupt 16h. A program asks it for the next key,
//! and waits there if nothing has been typed yet. It can also ask
//! whether a key is ready without taking it, or how the Shift keys
//! and locks stand.
//!
//! This follows the description of the keyboard routines and their
//! data in IBM's Technical Reference for the Personal Computer XT, and
//! of interrupts 9, 16h, and 1Bh in Ralf Brown's Interrupt List.
//!
//! Some of what the real routine does is left out for now: Ctrl-Alt-Del
//! restarting the machine, Ctrl-Num Lock pausing it, typing a character
//! by its number on the keypad with Alt held, and the beep when the
//! buffer is full.

use super::keys::{self, Modifiers};
use super::{data_area, rom, set_returned_flags};
use crate::cpu::{Cpu, Flags, Reg8, Reg16};
use crate::io::{IoBus, Ports};
use crate::keyboard::OVERRUN;
use crate::memory::Memory;

/// The bit of a scan code that says the key came up.
const RELEASED: u8 = 0x80;

const RIGHT_SHIFT_KEY: u8 = 0x36;
const LEFT_SHIFT_KEY: u8 = 0x2A;
const CTRL_KEY: u8 = 0x1D;
const ALT_KEY: u8 = 0x38;
const CAPS_LOCK_KEY: u8 = 0x3A;
const NUM_LOCK_KEY: u8 = 0x45;
const SCROLL_LOCK_KEY: u8 = 0x46;
const INSERT_KEY: u8 = 0x52;
const PRINT_SCREEN_KEY: u8 = 0x37;

/// The bits of the first keyboard flag byte: what is held down, and
/// which locks are on.
const RIGHT_SHIFT: u8 = 0x01;
const LEFT_SHIFT: u8 = 0x02;
const CTRL: u8 = 0x04;
const ALT: u8 = 0x08;
const SCROLL_LOCK: u8 = 0x10;
const NUM_LOCK: u8 = 0x20;
const CAPS_LOCK: u8 = 0x40;
const INSERT: u8 = 0x80;

/// What Insert gives when it is acting as Insert and not as a 0.
const INSERT_CODE: u16 = 0x5200;

/// What is left in the buffer after Ctrl-Break, for a program that was
/// waiting on a key to wake up to.
const BREAK_CODE: u16 = 0x0000;

/// The bit of the break flag byte that Ctrl-Break sets.
const BREAK_PRESSED: u8 = 0x80;

/// The interrupt raised for Ctrl-Break, and for Shift-PrtSc.
const BREAK_INTERRUPT: u8 = 0x1B;
const PRINT_SCREEN_INTERRUPT: u8 = 0x05;

/// Interrupt 9: takes the byte the keyboard sent and acts on it.
///
/// A key that means a character is queued in the keyboard buffer. A
/// Shift, Ctrl, Alt, or lock key changes the keyboard flags. A full
/// buffer drops the key.
///
/// Two combinations raise an interrupt of their own, for a program to
/// catch: Ctrl-Break raises 1Bh after emptying the buffer, and
/// Shift-PrtSc raises 5. Either one runs before the rest of this
/// routine, and returns into it.
///
/// This is only the part of the routine that reads the key. Ending the
/// interrupt is done by real code in the ROM after this returns.
pub(super) fn key_pressed(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let byte = take_scan_code(ports);
    if byte == OVERRUN {
        return;
    }
    let scan_code = byte & !RELEASED;
    let pressed = byte & RELEASED == 0;

    let flags = mem.read_u8(data_area::address(data_area::KEYBOARD_FLAGS));
    let set_flags = |mem: &mut Memory, flags: u8| {
        mem.write_u8(data_area::address(data_area::KEYBOARD_FLAGS), flags);
    };

    match scan_code {
        RIGHT_SHIFT_KEY | LEFT_SHIFT_KEY | CTRL_KEY | ALT_KEY => {
            let bit = match scan_code {
                RIGHT_SHIFT_KEY => RIGHT_SHIFT,
                LEFT_SHIFT_KEY => LEFT_SHIFT,
                CTRL_KEY => CTRL,
                _ => ALT,
            };
            let flags = if pressed { flags | bit } else { flags & !bit };
            set_flags(mem, flags);
        }
        SCROLL_LOCK_KEY if pressed && flags & CTRL != 0 => {
            // Ctrl-Break. Break shares a key with Scroll Lock.
            empty_buffer(mem);
            mem.write_u8(data_area::address(data_area::BREAK_FLAG), BREAK_PRESSED);
            queue(mem, BREAK_CODE);
            cpu.interrupt(mem, BREAK_INTERRUPT);
        }
        // Ctrl-Num Lock is Pause, which is not here yet.
        NUM_LOCK_KEY if pressed && flags & CTRL != 0 => {}
        CAPS_LOCK_KEY | NUM_LOCK_KEY | SCROLL_LOCK_KEY => {
            let bit = match scan_code {
                CAPS_LOCK_KEY => CAPS_LOCK,
                NUM_LOCK_KEY => NUM_LOCK,
                _ => SCROLL_LOCK,
            };
            if let Some(flags) = lock_key_moved(mem, flags, bit, pressed) {
                set_flags(mem, flags);
            }
        }
        _ if !pressed => {
            if scan_code == INSERT_KEY {
                lock_key_moved(mem, flags, INSERT, false);
            }
        }
        _ => {
            let modifiers = Modifiers {
                shift: flags & (LEFT_SHIFT | RIGHT_SHIFT) != 0,
                ctrl: flags & CTRL != 0,
                alt: flags & ALT != 0,
                caps_lock: flags & CAPS_LOCK != 0,
                num_lock: flags & NUM_LOCK != 0,
            };

            if scan_code == PRINT_SCREEN_KEY && modifiers.shift && !modifiers.ctrl && !modifiers.alt
            {
                cpu.interrupt(mem, PRINT_SCREEN_INTERRUPT);
                return;
            }

            let Some(code) = keys::translate(scan_code, modifiers) else {
                return;
            };
            // Insert is a lock as well as a key: it switches insert
            // mode and is also passed on for the program to see.
            if code == INSERT_CODE
                && let Some(flags) = lock_key_moved(mem, flags, INSERT, true)
            {
                set_flags(mem, flags);
            }
            queue(mem, code);
        }
    }
}

/// Interrupt 16h: gives a program what was typed, as `AH` asks.
///
/// - `AH` = 0 takes the next key out of the buffer and returns it in
///   `AX`: the character in `AL` and the scan code in `AH`. If there
///   is no key, the call does not return until there is one.
/// - `AH` = 1 looks without taking. With a key ready, the zero flag
///   comes back clear and the key is in `AX`, still in the buffer.
///   With none, the zero flag comes back set.
/// - `AH` = 2 returns the keyboard flags in `AL`.
///
/// Anything else returns with every register as it was.
///
/// Waiting cannot be done here, since a key only arrives when the
/// processor takes the keyboard's interrupt. So for a wait the
/// processor is sent to a spot in the ROM where it halts until an
/// interrupt has been handled and then comes back to ask again.
pub(super) fn keyboard_service(cpu: &mut Cpu, mem: &mut Memory) {
    match cpu.regs.get8(Reg8::AH) {
        0 => match take_key(mem) {
            Some(code) => cpu.regs.set16(Reg16::AX, code),
            None => cpu.ip = rom::KEYBOARD_WAIT,
        },
        1 => {
            let key = next_key(mem);
            if let Some(code) = key {
                cpu.regs.set16(Reg16::AX, code);
            }
            set_returned_flags(cpu, mem, Flags::ZF, key.is_none());
        }
        2 => {
            let flags = mem.read_u8(data_area::address(data_area::KEYBOARD_FLAGS));
            cpu.regs.set8(Reg8::AL, flags);
        }
        _ => {}
    }
}

/// The oldest key in the keyboard buffer, if there is one. The key
/// stays in the buffer.
pub(super) fn next_key(mem: &Memory) -> Option<u16> {
    let head = pointer(mem, data_area::KEYBOARD_HEAD);
    if head == pointer(mem, data_area::KEYBOARD_TAIL) {
        return None;
    }
    Some(mem.read_u16(data_area::address(head)))
}

/// Takes the oldest key out of the keyboard buffer, if there is one.
pub(super) fn take_key(mem: &mut Memory) -> Option<u16> {
    let code = next_key(mem)?;
    let head = pointer(mem, data_area::KEYBOARD_HEAD);
    let next = position_after(mem, head);
    mem.write_u16(data_area::address(data_area::KEYBOARD_HEAD), next);
    Some(code)
}

/// Reports whether Ctrl-Break has been pressed since this was last
/// asked, and forgets that it was.
///
/// Ctrl-Break leaves two things behind: a flag in the data area, and a
/// key code of zero in the buffer. Both are cleared here.
pub(super) fn take_break(mem: &mut Memory) -> bool {
    let flag = data_area::address(data_area::BREAK_FLAG);
    let pressed = mem.read_u8(flag) & BREAK_PRESSED != 0;
    if pressed {
        mem.write_u8(flag, mem.read_u8(flag) & !BREAK_PRESSED);
        if next_key(mem) == Some(BREAK_CODE) {
            take_key(mem);
        }
    }
    pressed
}

/// Reads the keyboard's byte, then clears it so the keyboard can send
/// the next one: bit 7 of port 61h raised and lowered again, with the
/// other bits of the port as they were.
fn take_scan_code(ports: &mut Ports) -> u8 {
    let scan_code = ports.read_u8(0x60);
    let port_b = ports.read_u8(0x61);
    ports.write_u8(0x61, port_b | 0x80);
    ports.write_u8(0x61, port_b & 0x7F);
    scan_code
}

/// Records a lock key going down or coming up, and returns the new
/// keyboard flags if the lock it controls should switch.
///
/// A lock switches when its key goes down. The second flag byte
/// remembers that the key is down, so that the repeats a held key
/// sends do not switch it back and forth.
fn lock_key_moved(mem: &mut Memory, flags: u8, bit: u8, pressed: bool) -> Option<u8> {
    let held_address = data_area::address(data_area::KEYBOARD_FLAGS_2);
    let held = mem.read_u8(held_address);

    if !pressed {
        mem.write_u8(held_address, held & !bit);
        return None;
    }
    if held & bit != 0 {
        return None;
    }
    mem.write_u8(held_address, held | bit);
    Some(flags ^ bit)
}

/// Reads one of the keyboard buffer's four pointers. Each is an offset
/// into the data area's segment.
fn pointer(mem: &Memory, which: u16) -> u16 {
    mem.read_u16(data_area::address(which))
}

/// The buffer position after a given one. The buffer is a ring, so
/// after the last position comes the first.
///
/// Where the buffer starts and ends is read from the data area and
/// not assumed, since a program is allowed to move it.
fn position_after(mem: &Memory, position: u16) -> u16 {
    let next = position.wrapping_add(2);
    if next >= pointer(mem, data_area::KEYBOARD_BUFFER_END_POINTER) {
        pointer(mem, data_area::KEYBOARD_BUFFER_START_POINTER)
    } else {
        next
    }
}

/// Adds a key to the keyboard buffer, unless the buffer is full.
///
/// The buffer is empty when its head and tail are equal, so it is
/// counted as full one key short of its size. Its 32 bytes hold 15
/// keys.
pub(super) fn queue(mem: &mut Memory, code: u16) {
    let tail = pointer(mem, data_area::KEYBOARD_TAIL);
    let next = position_after(mem, tail);
    if next == pointer(mem, data_area::KEYBOARD_HEAD) {
        return;
    }

    mem.write_u16(data_area::address(tail), code);
    mem.write_u16(data_area::address(data_area::KEYBOARD_TAIL), next);
}

/// Throws away every key in the keyboard buffer.
pub(super) fn empty_buffer(mem: &mut Memory) {
    let start = pointer(mem, data_area::KEYBOARD_BUFFER_START_POINTER);
    mem.write_u16(data_area::address(data_area::KEYBOARD_HEAD), start);
    mem.write_u16(data_area::address(data_area::KEYBOARD_TAIL), start);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios::{self, post};
    use crate::cpu::{CpuModel, SegReg};

    /// A machine's parts just after the BIOS has set them up.
    fn set_up() -> (Cpu, Memory, Ports) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut ports = Ports::new();
        bios::install(&mut mem);
        post::power_on(&mut cpu, &mut mem, &mut ports);
        (cpu, mem, ports)
    }

    /// Moves a key and runs the keyboard routine on the byte it sends.
    fn key(machine: &mut (Cpu, Memory, Ports), scan_code: u8, pressed: bool) {
        let (cpu, mem, ports) = machine;
        ports.key_event(scan_code, pressed);
        ports.poll_keyboard();
        key_pressed(cpu, mem, ports);
    }

    /// Presses a key and lets it go.
    fn tap(machine: &mut (Cpu, Memory, Ports), scan_code: u8) {
        key(machine, scan_code, true);
        key(machine, scan_code, false);
    }

    /// Everything in the keyboard buffer, oldest first.
    fn buffered(mem: &Memory) -> Vec<u16> {
        let mut keys = Vec::new();
        let mut position = pointer(mem, data_area::KEYBOARD_HEAD);
        while position != pointer(mem, data_area::KEYBOARD_TAIL) {
            keys.push(mem.read_u16(data_area::address(position)));
            position = position_after(mem, position);
        }
        keys
    }

    fn flags(mem: &Memory) -> u8 {
        mem.read_u8(0x00417)
    }

    #[test]
    fn a_key_press_is_queued_as_its_character_and_scan_code() {
        let mut machine = set_up();
        key(&mut machine, 0x1E, true);

        assert_eq!(buffered(&machine.1), [0x1E61]);
        // The key sits at the start of the buffer, character first.
        assert_eq!(machine.1.read_u8(0x0041E), 0x61);
        assert_eq!(machine.1.read_u8(0x0041F), 0x1E);
        assert_eq!(machine.1.read_u16(0x0041C), 0x0020);
    }

    #[test]
    fn a_key_coming_up_queues_nothing() {
        let mut machine = set_up();
        tap(&mut machine, 0x1E);

        assert_eq!(buffered(&machine.1), [0x1E61]);
    }

    #[test]
    fn the_routine_clears_the_byte_so_the_next_can_arrive() {
        let mut machine = set_up();
        machine.2.key_event(0x1E, true);
        machine.2.key_event(0x30, true);
        machine.2.poll_keyboard();

        key_pressed(&mut machine.0, &mut machine.1, &mut machine.2);

        // Port 61h is back as it was, and the first byte is gone.
        assert_eq!(machine.2.read_u8(0x61), 0x40);
        assert_eq!(machine.2.read_u8(0x60), 0x00);
        machine.2.poll_keyboard();
        assert_eq!(machine.2.read_u8(0x60), 0x30);
    }

    #[test]
    fn keys_are_queued_in_the_order_they_were_typed() {
        let mut machine = set_up();
        // d, i, r, Enter.
        for scan_code in [0x20, 0x17, 0x13, 0x1C] {
            tap(&mut machine, scan_code);
        }

        assert_eq!(buffered(&machine.1), [0x2064, 0x1769, 0x1372, 0x1C0D]);
    }

    #[test]
    fn each_shift_key_has_its_own_flag_while_it_is_down() {
        let mut machine = set_up();

        key(&mut machine, 0x2A, true);
        assert_eq!(flags(&machine.1), 0x02);
        key(&mut machine, 0x36, true);
        assert_eq!(flags(&machine.1), 0x03);
        key(&mut machine, 0x2A, false);
        assert_eq!(flags(&machine.1), 0x01);
        key(&mut machine, 0x36, false);
        assert_eq!(flags(&machine.1), 0x00);
        assert_eq!(buffered(&machine.1), []);
    }

    #[test]
    fn ctrl_and_alt_have_flags_while_they_are_down() {
        let mut machine = set_up();

        key(&mut machine, 0x1D, true);
        assert_eq!(flags(&machine.1), 0x04);
        key(&mut machine, 0x38, true);
        assert_eq!(flags(&machine.1), 0x0C);
        key(&mut machine, 0x1D, false);
        key(&mut machine, 0x38, false);
        assert_eq!(flags(&machine.1), 0x00);
    }

    #[test]
    fn a_letter_typed_with_shift_held_is_uppercase() {
        let mut machine = set_up();
        key(&mut machine, 0x36, true);
        tap(&mut machine, 0x1E);
        key(&mut machine, 0x36, false);
        tap(&mut machine, 0x1E);

        assert_eq!(buffered(&machine.1), [0x1E41, 0x1E61]);
    }

    #[test]
    fn ctrl_and_alt_change_what_a_key_means() {
        let mut machine = set_up();
        key(&mut machine, 0x1D, true);
        tap(&mut machine, 0x2E);
        key(&mut machine, 0x1D, false);
        key(&mut machine, 0x38, true);
        tap(&mut machine, 0x2D);
        key(&mut machine, 0x38, false);

        // Ctrl-C, then Alt-X.
        assert_eq!(buffered(&machine.1), [0x2E03, 0x2D00]);
    }

    #[test]
    fn a_combination_that_means_nothing_queues_nothing() {
        let mut machine = set_up();
        // Ctrl-1.
        key(&mut machine, 0x1D, true);
        tap(&mut machine, 0x02);

        assert_eq!(buffered(&machine.1), []);
    }

    #[test]
    fn caps_lock_switches_each_time_the_key_goes_down() {
        let mut machine = set_up();

        tap(&mut machine, 0x3A);
        assert_eq!(flags(&machine.1), 0x40);
        tap(&mut machine, 0x1E);

        tap(&mut machine, 0x3A);
        assert_eq!(flags(&machine.1), 0x00);
        tap(&mut machine, 0x1E);

        assert_eq!(buffered(&machine.1), [0x1E41, 0x1E61]);
    }

    #[test]
    fn a_lock_key_held_down_switches_only_once() {
        let mut machine = set_up();

        // The key goes down, and repeats while it is held.
        key(&mut machine, 0x3A, true);
        assert_eq!(machine.1.read_u8(0x00418), 0x40);
        key(&mut machine, 0x3A, true);
        key(&mut machine, 0x3A, true);
        assert_eq!(flags(&machine.1), 0x40);

        key(&mut machine, 0x3A, false);
        assert_eq!(machine.1.read_u8(0x00418), 0x00);
        assert_eq!(flags(&machine.1), 0x40);
    }

    #[test]
    fn num_lock_turns_the_keypad_into_digits() {
        let mut machine = set_up();
        tap(&mut machine, 0x47);
        tap(&mut machine, 0x45);
        assert_eq!(flags(&machine.1), 0x20);
        tap(&mut machine, 0x47);

        // Home, then 7.
        assert_eq!(buffered(&machine.1), [0x4700, 0x4737]);
    }

    #[test]
    fn scroll_lock_switches_its_flag_and_queues_nothing() {
        let mut machine = set_up();
        tap(&mut machine, 0x46);

        assert_eq!(flags(&machine.1), 0x10);
        assert_eq!(buffered(&machine.1), []);
    }

    #[test]
    fn insert_switches_insert_mode_and_is_queued_too() {
        let mut machine = set_up();

        tap(&mut machine, 0x52);
        assert_eq!(flags(&machine.1), 0x80);
        tap(&mut machine, 0x52);
        assert_eq!(flags(&machine.1), 0x00);

        assert_eq!(buffered(&machine.1), [0x5200, 0x5200]);
    }

    #[test]
    fn insert_as_a_digit_does_not_switch_insert_mode() {
        let mut machine = set_up();
        tap(&mut machine, 0x45);
        tap(&mut machine, 0x52);

        assert_eq!(flags(&machine.1), 0x20);
        assert_eq!(buffered(&machine.1), [0x5230]);
    }

    #[test]
    fn the_buffer_holds_fifteen_keys_and_drops_the_rest() {
        let mut machine = set_up();
        for _ in 0..20 {
            tap(&mut machine, 0x1E);
        }

        assert_eq!(buffered(&machine.1), [0x1E61; 15]);
    }

    #[test]
    fn the_buffer_wraps_around_to_its_start() {
        let mut machine = set_up();
        // Leave the head and tail two keys from the end of the buffer,
        // as they would be after 14 keys had come and gone.
        machine.1.write_u16(0x0041A, 0x003A);
        machine.1.write_u16(0x0041C, 0x003A);

        for scan_code in [0x1E, 0x30, 0x2E] {
            tap(&mut machine, scan_code);
        }

        assert_eq!(buffered(&machine.1), [0x1E61, 0x3062, 0x2E63]);
        // The third key went in at the start, and the tail is past it.
        assert_eq!(machine.1.read_u16(0x0041E), 0x2E63);
        assert_eq!(machine.1.read_u16(0x0041C), 0x0020);
    }

    #[test]
    fn a_buffer_a_program_moved_is_used_where_it_now_is() {
        let mut machine = set_up();
        // A larger buffer at 0040:00B0 to 0040:00F0.
        for (pointer, value) in [
            (0x0480, 0xB0),
            (0x0482, 0xF0),
            (0x041A, 0xB0),
            (0x041C, 0xB0),
        ] {
            machine.1.write_u16(pointer, value);
        }

        for _ in 0..40 {
            tap(&mut machine, 0x1E);
        }

        assert_eq!(buffered(&machine.1).len(), 31);
        assert_eq!(machine.1.read_u16(0x004B0), 0x1E61);
        // The old buffer was not touched.
        assert_eq!(machine.1.read_u16(0x0041E), 0x0000);
    }

    #[test]
    fn the_overrun_code_is_ignored() {
        let mut machine = set_up();
        // Twenty keys with nobody taking them overflow the keyboard's
        // own buffer, and the seventeenth byte it sends is FFh.
        for _ in 0..20 {
            machine.2.key_event(0x1E, true);
        }
        for _ in 0..17 {
            machine.2.poll_keyboard();
            key_pressed(&mut machine.0, &mut machine.1, &mut machine.2);
        }

        assert_eq!(buffered(&machine.1), [0x1E61; 15]);
        assert_eq!(flags(&machine.1), 0x00);
    }

    /// Gives the processor a place to be interrupted from and a stack,
    /// and points an interrupt at 2000:0010.
    fn expect_interrupt(machine: &mut (Cpu, Memory, Ports), interrupt: u32) {
        let (cpu, mem, _) = machine;
        cpu.regs.set_seg(SegReg::CS, 0xF000);
        cpu.ip = 0xE988;
        cpu.regs.set_seg(SegReg::SS, 0x3000);
        cpu.regs.set16(Reg16::SP, 0x0100);
        mem.write_u16(interrupt * 4, 0x0010);
        mem.write_u16(interrupt * 4 + 2, 0x2000);
    }

    #[test]
    fn ctrl_break_empties_the_buffer_and_raises_interrupt_1b() {
        let mut machine = set_up();
        expect_interrupt(&mut machine, 0x1B);
        tap(&mut machine, 0x1E);
        tap(&mut machine, 0x30);
        key(&mut machine, 0x1D, true);

        key(&mut machine, 0x46, true);

        // What was typed is gone, and a code of zero is in its place.
        assert_eq!(buffered(&machine.1), [0x0000]);
        assert_eq!(machine.1.read_u8(0x00471), 0x80);
        // The processor is in the routine for interrupt 1Bh, and will
        // return to where it was.
        let (cpu, mem, _) = &machine;
        assert_eq!(cpu.regs.seg(SegReg::CS), 0x2000);
        assert_eq!(cpu.ip, 0x0010);
        assert_eq!(mem.read_u16(0x300FA), 0xE988);
        assert_eq!(mem.read_u16(0x300FC), 0xF000);
        // Scroll Lock itself did not switch.
        assert_eq!(flags(&machine.1), 0x04);
    }

    #[test]
    fn a_key_can_be_taken_out_of_the_buffer() {
        let mut machine = set_up();
        tap(&mut machine, 0x1E);
        tap(&mut machine, 0x30);

        assert_eq!(take_key(&mut machine.1), Some(0x1E61));
        assert_eq!(buffered(&machine.1), [0x3062]);
        assert_eq!(take_key(&mut machine.1), Some(0x3062));
        assert_eq!(take_key(&mut machine.1), None);
    }

    #[test]
    fn a_break_is_reported_once_and_leaves_nothing_behind() {
        let mut machine = set_up();
        assert!(!take_break(&mut machine.1));

        key(&mut machine, 0x1D, true);
        key(&mut machine, 0x46, true);

        assert!(take_break(&mut machine.1));
        assert_eq!(buffered(&machine.1), []);
        assert_eq!(machine.1.read_u8(0x00471), 0x00);
        assert!(!take_break(&mut machine.1));
    }

    #[test]
    fn a_break_does_not_take_a_key_typed_after_it() {
        let mut machine = set_up();
        key(&mut machine, 0x1D, true);
        key(&mut machine, 0x46, true);
        key(&mut machine, 0x1D, false);
        machine.1.write_u16(0x0041A, machine.1.read_u16(0x0041C));
        tap(&mut machine, 0x1E);

        assert!(take_break(&mut machine.1));
        assert_eq!(buffered(&machine.1), [0x1E61]);
    }

    #[test]
    fn shift_print_screen_raises_interrupt_5_and_queues_nothing() {
        let mut machine = set_up();
        expect_interrupt(&mut machine, 0x05);
        key(&mut machine, 0x2A, true);

        key(&mut machine, 0x37, true);

        assert_eq!(buffered(&machine.1), []);
        assert_eq!(machine.0.regs.seg(SegReg::CS), 0x2000);
        assert_eq!(machine.0.ip, 0x0010);
        assert!(!machine.0.flags.contains(Flags::IF));
    }

    /// Calls the keyboard service with `ah` as the function, as an
    /// interrupt from 1000:0102 with the zero flag as given would,
    /// and returns the flags the caller would get back.
    fn ask(machine: &mut (Cpu, Memory, Ports), ah: u8, zero: bool) -> Flags {
        let (cpu, mem, _) = machine;
        let caller_flags = if zero {
            Flags::IF | Flags::ZF
        } else {
            Flags::IF
        };
        cpu.regs.set_seg(SegReg::SS, 0x3000);
        cpu.regs.set16(Reg16::SP, 0x00FA);
        mem.write_u16(0x300FA, 0x0102);
        mem.write_u16(0x300FC, 0x1000);
        mem.write_u16(0x300FE, caller_flags.image());
        cpu.regs.set_seg(SegReg::CS, 0xF000);
        cpu.ip = 0xE830;
        cpu.regs.set8(Reg8::AH, ah);

        keyboard_service(cpu, mem);
        Flags::from_image(mem.read_u16(0x300FE))
    }

    #[test]
    fn function_0_takes_the_oldest_key_out_of_the_buffer() {
        let mut machine = set_up();
        tap(&mut machine, 0x1E);
        tap(&mut machine, 0x30);

        ask(&mut machine, 0, false);
        assert_eq!(machine.0.regs.get16(Reg16::AX), 0x1E61);
        assert_eq!(buffered(&machine.1), [0x3062]);
        // The processor goes on to the return.
        assert_eq!(machine.0.ip, 0xE830);

        ask(&mut machine, 0, false);
        assert_eq!(machine.0.regs.get16(Reg16::AX), 0x3062);
        assert_eq!(buffered(&machine.1), []);
    }

    #[test]
    fn function_0_with_no_key_sends_the_processor_to_wait() {
        let mut machine = set_up();

        ask(&mut machine, 0, false);

        assert_eq!(machine.0.ip, 0xE831);
        // Nothing else has changed: the question is still in AH, and
        // the return address is still on the stack.
        assert_eq!(machine.0.regs.get8(Reg8::AH), 0);
        assert_eq!(machine.0.regs.get16(Reg16::SP), 0x00FA);
    }

    #[test]
    fn function_0_follows_the_buffer_around_its_end() {
        let mut machine = set_up();
        machine.1.write_u16(0x0041A, 0x003C);
        machine.1.write_u16(0x0041C, 0x003C);
        tap(&mut machine, 0x1E);
        tap(&mut machine, 0x30);

        ask(&mut machine, 0, false);
        assert_eq!(machine.0.regs.get16(Reg16::AX), 0x1E61);
        assert_eq!(machine.1.read_u16(0x0041A), 0x001E);

        ask(&mut machine, 0, false);
        assert_eq!(machine.0.regs.get16(Reg16::AX), 0x3062);
    }

    #[test]
    fn function_1_reports_a_waiting_key_and_leaves_it_there() {
        let mut machine = set_up();
        tap(&mut machine, 0x1E);

        let returned = ask(&mut machine, 1, true);

        assert!(!returned.contains(Flags::ZF));
        assert_eq!(machine.0.regs.get16(Reg16::AX), 0x1E61);
        assert_eq!(buffered(&machine.1), [0x1E61]);
        // The caller's other flags come back as they were.
        assert!(returned.contains(Flags::IF));
    }

    #[test]
    fn function_1_with_no_key_sets_the_zero_flag_and_returns() {
        let mut machine = set_up();

        let returned = ask(&mut machine, 1, false);

        assert!(returned.contains(Flags::ZF));
        assert_eq!(machine.0.regs.get8(Reg8::AH), 1);
        assert_eq!(machine.0.ip, 0xE830);
    }

    #[test]
    fn function_2_returns_the_keyboard_flags() {
        let mut machine = set_up();
        key(&mut machine, 0x2A, true);
        tap(&mut machine, 0x3A);

        ask(&mut machine, 2, false);

        // Left Shift down and Caps Lock on.
        assert_eq!(machine.0.regs.get16(Reg16::AX), 0x0242);
    }

    #[test]
    fn other_functions_change_nothing() {
        let mut machine = set_up();
        tap(&mut machine, 0x1E);
        machine.0.regs.set8(Reg8::AL, 0x55);

        let returned = ask(&mut machine, 3, true);

        assert_eq!(machine.0.regs.get16(Reg16::AX), 0x0355);
        assert_eq!(returned, Flags::IF | Flags::ZF);
        assert_eq!(buffered(&machine.1), [0x1E61]);
    }

    #[test]
    fn print_screen_alone_is_an_asterisk() {
        let mut machine = set_up();
        tap(&mut machine, 0x37);

        assert_eq!(buffered(&machine.1), [0x372A]);
    }

    #[test]
    fn ctrl_num_lock_does_nothing_yet() {
        let mut machine = set_up();
        key(&mut machine, 0x1D, true);
        tap(&mut machine, 0x45);

        assert_eq!(flags(&machine.1), 0x04);
        assert_eq!(buffered(&machine.1), []);
    }
}
