//! Setting the machine up at power-on.
//!
//! When a PC is switched on, nothing is ready. The interrupt controller
//! does not know which interrupt numbers to use, the timer is not
//! counting, the keyboard is held in reset, the video adapter has no
//! mode and shows nothing, and the table of interrupt
//! vectors is whatever the memory chips woke up holding. The first job
//! of the BIOS is to fix all of that, in what IBM called the power-on
//! self-test. This one skips the testing, since there is no hardware
//! here that can be broken, and keeps the setting up.
//!
//! What gets set up, and to what, follows the system BIOS section of
//! IBM's Technical Reference for the Personal Computer XT: the
//! interrupt vectors the BIOS owns, the fields of the BIOS data area,
//! and how the BIOS programs each chip.

use super::{data_area, rom, video};
use crate::cpu::{Cpu, Flags, Reg16, SegReg};
use crate::io::{IoBus, Ports};
use crate::memory::Memory;

/// How many interrupt vectors there are. Each is four bytes, starting
/// at the bottom of memory.
const VECTOR_COUNT: u32 = 256;

/// What the equipment word claims: an 80-column color display, a full
/// set of memory on the system board, and nothing else. No diskette
/// drives, no math coprocessor, no serial or printer ports.
const EQUIPMENT: u16 = 0x002C;

/// How much memory the machine has, in kilobytes. This is all a PC can
/// have below the space set aside for video and ROM.
pub(crate) const MEMORY_KILOBYTES: u16 = 640;

/// The video mode the machine starts in: 80 columns by 25 rows of
/// color text.
const VIDEO_MODE: u8 = 0x03;

/// The stack the BIOS uses while it starts the machine: a small area
/// just above the interrupt vectors that IBM's BIOS sets aside for the
/// purpose.
const STACK_SEGMENT: u16 = 0x0030;
const STACK_TOP: u16 = 0x0100;

/// Sets the machine up as the BIOS leaves it for an operating system.
pub(super) fn power_on(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    set_up_vectors(mem, ports.has_second_interrupt_controller());
    set_up_data_area(mem);
    if ports.has_second_interrupt_controller() {
        set_up_both_interrupt_controllers(ports);
    } else {
        set_up_interrupt_controller(ports);
    }
    set_up_timer(ports);
    set_up_keyboard(ports);
    video::set_mode(mem, ports, VIDEO_MODE);

    cpu.regs.set_seg(SegReg::SS, STACK_SEGMENT);
    cpu.regs.set16(Reg16::SP, STACK_TOP);
    cpu.flags = Flags::IF;
}

/// Clears the interrupt vector table, then points the vectors the BIOS
/// owns at their routines in the ROM. On a machine with a second
/// interrupt controller, the BIOS owns that controller's interrupts
/// too.
fn set_up_vectors(mem: &mut Memory, second_controller: bool) {
    for interrupt in 0..VECTOR_COUNT {
        let vector = interrupt * 4;
        let routine = rom::routine(interrupt as u8).or_else(|| {
            second_controller
                .then(|| rom::second_controller_routine(interrupt as u8))
                .flatten()
        });
        mem.write_u16(vector, routine.unwrap_or(0));
        mem.write_u16(vector + 2, routine.map_or(0, |_| rom::SEGMENT));
    }
}

/// Clears the BIOS data area and fills in what is known at the start.
fn set_up_data_area(mem: &mut Memory) {
    for offset in 0..data_area::SIZE {
        mem.write_u8(data_area::address(offset), 0);
    }

    let mut set = |offset, value| mem.write_u16(data_area::address(offset), value);
    set(data_area::EQUIPMENT, EQUIPMENT);
    set(data_area::MEMORY_SIZE, MEMORY_KILOBYTES);
    // An empty keyboard buffer: the head and the tail in the same place.
    set(data_area::KEYBOARD_HEAD, data_area::KEYBOARD_BUFFER);
    set(data_area::KEYBOARD_TAIL, data_area::KEYBOARD_BUFFER);
    set(
        data_area::KEYBOARD_BUFFER_START_POINTER,
        data_area::KEYBOARD_BUFFER,
    );
    set(
        data_area::KEYBOARD_BUFFER_END_POINTER,
        data_area::KEYBOARD_BUFFER_END,
    );
}

/// Programs the interrupt controller: edge-triggered, on its own, with
/// request lines 0 to 7 leading to interrupts 8 to 15.
///
/// Lines 0 and 1, the timer's and the keyboard's, are unmasked. The
/// rest stay masked, since the BIOS has no routine to answer them.
fn set_up_interrupt_controller(ports: &mut Ports) {
    ports.write_u8(0x20, 0x13);
    ports.write_u8(0x21, 0x08);
    ports.write_u8(0x21, 0x09);
    ports.write_u8(0x21, 0xFC);
}

/// Programs the two interrupt controllers of a PC AT, as the
/// interrupt section of IBM's Technical Reference for that machine
/// describes them: the first with request lines 0 to 7 leading to
/// interrupts 8 to 15 and the second controller behind line 2, and
/// the second with lines 8 to 15 leading to interrupts 70h to 77h.
///
/// On the first, lines 0 and 1 are unmasked as on a PC, and so is
/// line 2, or nothing on the second controller could get through.
/// On the second every line stays masked. Nothing is wired to them
/// yet, and a program that puts something there unmasks its line.
fn set_up_both_interrupt_controllers(ports: &mut Ports) {
    ports.write_u8(0x20, 0x11);
    ports.write_u8(0x21, 0x08);
    ports.write_u8(0x21, 0x04);
    ports.write_u8(0x21, 0x01);
    ports.write_u8(0x21, 0xF8);

    ports.write_u8(0xA0, 0x11);
    ports.write_u8(0xA1, 0x70);
    ports.write_u8(0xA1, 0x02);
    ports.write_u8(0xA1, 0x01);
    ports.write_u8(0xA1, 0xFF);
}

/// Starts the timer's first counter as the system clock: a square wave
/// with the longest count there is, 65,536, which comes to 18.2 ticks a
/// second.
///
/// A real BIOS also starts the second counter, which paces the refresh
/// of the memory chips. There is nothing here to refresh.
fn set_up_timer(ports: &mut Ports) {
    ports.write_u8(0x43, 0x36);
    ports.write_u8(0x40, 0x00);
    ports.write_u8(0x40, 0x00);
}

/// Sets up the peripheral interface and brings the keyboard out of
/// reset.
///
/// Letting the keyboard's clock go makes the keyboard test itself and
/// answer AAh. A real BIOS waits for that byte to be sure a keyboard
/// is attached. This one takes it and clears it, so that the first
/// byte a program sees is a key.
fn set_up_keyboard(ports: &mut Ports) {
    // Port A reading, port B driving, port C reading.
    ports.write_u8(0x63, 0x99);
    ports.write_u8(0x61, 0x40);
    ports.poll_keyboard();
    ports.write_u8(0x61, 0xC0);
    ports.write_u8(0x61, 0x40);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios;
    use crate::cpu::CpuModel;
    use crate::io::InterruptLine;

    /// A machine's parts just after the BIOS has set them up.
    fn set_up() -> (Cpu, Memory, Ports) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut ports = Ports::new();
        bios::install(&mut mem);
        power_on(&mut cpu, &mut mem, &mut ports);
        (cpu, mem, ports)
    }

    /// The segment and offset an interrupt's vector holds.
    fn vector(mem: &Memory, interrupt: u32) -> (u16, u16) {
        (mem.read_u16(interrupt * 4 + 2), mem.read_u16(interrupt * 4))
    }

    #[test]
    fn the_vectors_the_bios_owns_point_into_the_rom() {
        let (_, mem, _) = set_up();

        assert_eq!(vector(&mem, 0x02), (0xF000, 0xE2C3));
        assert_eq!(vector(&mem, 0x05), (0xF000, 0xFF54));
        assert_eq!(vector(&mem, 0x08), (0xF000, 0xFEA5));
        assert_eq!(vector(&mem, 0x09), (0xF000, 0xE987));
        assert_eq!(vector(&mem, 0x10), (0xF000, 0xF065));
        assert_eq!(vector(&mem, 0x16), (0xF000, 0xE82E));
        assert_eq!(vector(&mem, 0x19), (0xF000, 0xE6F2));
        assert_eq!(vector(&mem, 0x1A), (0xF000, 0xFE6E));
        assert_eq!(vector(&mem, 0x00), (0xF000, 0xFF53));
        assert_eq!(vector(&mem, 0x1C), (0xF000, 0xFF53));
    }

    #[test]
    fn the_other_vectors_are_cleared() {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut ports = Ports::new();
        bios::install(&mut mem);
        // Something left over from before a reset.
        mem.write_u16(0x21 * 4, 0x1234);
        mem.write_u16(0x1E * 4 + 2, 0x5678);

        power_on(&mut cpu, &mut mem, &mut ports);

        assert_eq!(vector(&mem, 0x1D), (0, 0));
        assert_eq!(vector(&mem, 0x1E), (0, 0));
        assert_eq!(vector(&mem, 0x21), (0, 0));
        assert_eq!(vector(&mem, 0xFF), (0, 0));
    }

    #[test]
    fn the_data_area_holds_the_equipment_and_memory_size() {
        let (_, mem, _) = set_up();

        assert_eq!(mem.read_u16(0x00410), 0x002C);
        assert_eq!(mem.read_u16(0x00413), 640);
    }

    #[test]
    fn the_keyboard_buffer_starts_empty() {
        let (_, mem, _) = set_up();

        assert_eq!(mem.read_u16(0x0041A), 0x001E);
        assert_eq!(mem.read_u16(0x0041C), 0x001E);
        assert_eq!(mem.read_u16(0x00480), 0x001E);
        assert_eq!(mem.read_u16(0x00482), 0x003E);
    }

    #[test]
    fn the_data_area_is_cleared_of_whatever_was_there() {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut ports = Ports::new();
        bios::install(&mut mem);
        mem.write_u8(0x00417, 0xFF);
        mem.write_u8(0x004FF, 0xFF);
        // The byte after the data area is not the BIOS's to clear.
        mem.write_u8(0x00500, 0xFF);

        power_on(&mut cpu, &mut mem, &mut ports);

        assert_eq!(mem.read_u8(0x00417), 0x00);
        assert_eq!(mem.read_u8(0x004FF), 0x00);
        assert_eq!(mem.read_u8(0x00500), 0xFF);
    }

    #[test]
    fn the_processor_gets_a_stack_and_has_interrupts_enabled() {
        let (cpu, _, _) = set_up();

        assert_eq!(cpu.regs.seg(SegReg::SS), 0x0030);
        assert_eq!(cpu.regs.get16(Reg16::SP), 0x0100);
        assert_eq!(cpu.flags, Flags::IF);
    }

    #[test]
    fn the_interrupt_controller_is_set_up_with_the_timer_and_keyboard_unmasked() {
        let (_, _, mut ports) = set_up();

        assert_eq!(ports.read_u8(0x21), 0xFC);

        // Unmasked, a request on line 2 leads to interrupt 10, which
        // shows the controller was given 8 as its first interrupt.
        ports.write_u8(0x21, 0x00);
        ports.pic_mut().set_line(2, true);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x0A);
    }

    /// The parts of a machine with two interrupt controllers just
    /// after the BIOS has set them up.
    fn set_up_at_class() -> (Cpu, Memory, Ports) {
        let mut cpu = Cpu::new(CpuModel::Intel80286);
        let mut mem = Memory::with_extended(0);
        let mut ports = Ports::new().at_class();
        bios::install(&mut mem);
        power_on(&mut cpu, &mut mem, &mut ports);
        (cpu, mem, ports)
    }

    #[test]
    fn a_machine_with_one_controller_has_no_vectors_at_70h() {
        let (_, mem, _) = set_up();

        for interrupt in 0x70..=0x77 {
            assert_eq!(vector(&mem, interrupt), (0, 0));
        }
    }

    #[test]
    fn the_second_controller_has_its_vectors_and_stays_masked() {
        let (_, mem, mut ports) = set_up_at_class();

        assert_eq!(vector(&mem, 0x70), (0xF000, 0xE010));
        assert_eq!(vector(&mem, 0x71), (0xF000, 0xE020));
        assert_eq!(vector(&mem, 0x77), (0xF000, 0xE010));
        assert_eq!(vector(&mem, 0x78), (0, 0));
        // The timer and the keyboard as before, and the line the
        // second controller is behind.
        assert_eq!(ports.read_u8(0x21), 0xF8);
        assert_eq!(ports.read_u8(0xA1), 0xFF);

        // Unmasked, line 8 leads to interrupt 70h.
        ports.write_u8(0xA1, 0xFE);
        ports.request_interrupt(8, true);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x70);
    }

    #[test]
    fn starting_the_timer_makes_the_first_tick_at_once() {
        let (_, _, mut ports) = set_up();

        // The timer's output goes high as its mode is set, and that
        // rise is a request on line 0, which leads to interrupt 8.
        ports.advance(4);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x08);
    }

    #[test]
    fn the_timer_is_counting_as_the_system_clock() {
        let (_, _, mut ports) = set_up();

        // Mode 3 counts down by two for each pulse. Latch counter 0
        // before and after 100 pulses and compare.
        ports.advance(4);
        ports.write_u8(0x43, 0x00);
        let before = ports.read_u16_twice(0x40);
        ports.advance(400);
        ports.write_u8(0x43, 0x00);
        let after = ports.read_u16_twice(0x40);

        assert_eq!(before.wrapping_sub(after), 200);
    }

    #[test]
    fn the_keyboard_is_out_of_reset_with_its_answer_already_taken() {
        let (_, _, mut ports) = set_up();

        assert_eq!(ports.read_u8(0x61), 0x40);
        // The AAh from the reset is gone, and nothing is waiting.
        ports.advance(100);
        assert_eq!(ports.read_u8(0x60), 0x00);

        // The first byte to arrive is a key.
        ports.key_event(0x1E, true);
        ports.advance(1);
        assert_eq!(ports.read_u8(0x60), 0x1E);
    }

    impl Ports {
        /// Reads a 16-bit count from a timer port, which gives it one
        /// byte at a time through the same port.
        fn read_u16_twice(&mut self, port: u16) -> u16 {
            let low = self.read_u8(port);
            let high = self.read_u8(port);
            u16::from_le_bytes([low, high])
        }
    }
}
