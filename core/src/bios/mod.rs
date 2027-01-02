//! The BIOS: the software built into the machine.
//!
//! A PC comes with a program in ROM called the Basic Input/Output System.
//! It does two jobs. At power-on it sets the hardware up: the interrupt
//! controller, the timer, the keyboard, the video adapter, and the tables
//! in low memory that everything else relies on. After that it stays around as a library.
//! A program that wants a key from the keyboard or a character on the
//! screen does not touch the hardware. It raises a software interrupt,
//! and the BIOS does the work.
//!
//! FerricDOS does not run IBM's BIOS, or anyone's. What a program can
//! see of a BIOS is its interface: which interrupt to raise, what to put
//! in which register, what comes back, and what the data area in low
//! memory holds. That interface is built here from the BIOS sections of
//! IBM's Technical Reference for the Personal Computer XT and from Ralf
//! Brown's Interrupt List.
//!
//! The services themselves are written in Rust, not in 8088 code, and
//! work on the processor and memory from outside. What makes that fit
//! into a real machine is a small ROM, described in [`rom`], with a real
//! entry point for every service. Interrupt vectors point at those entry
//! points like they would at any routine. When the processor arrives at
//! one, the emulator runs the Rust service for it in place of the
//! instruction there, and the processor carries on with the real code
//! that follows, which is usually just a return.
//!
//! Nothing the BIOS remembers is kept on the Rust side. As on a real PC
//! it all lives in the BIOS data area, in the machine's own memory,
//! where programs expect to find it.

mod data_area;
mod fonts;
mod graphics;
mod keyboard;
mod keys;
mod palette;
mod post;
mod rom;
mod state;
mod system;
#[cfg(test)]
mod testing;
mod timer;
mod video;

pub(crate) use post::MEMORY_KILOBYTES as BASE_MEMORY_KILOBYTES;
pub(crate) use rom::{SEGMENT, install};

use crate::cpu::{Cpu, Flags, Reg16, SegReg};
use crate::io::Ports;
use crate::memory::{Memory, physical_address};

/// A piece of the BIOS that runs as Rust code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Service {
    /// Setting the machine up after power-on or a reset.
    PowerOn,
    /// Interrupt 19h: starting an operating system. The BIOS has
    /// nothing to do here itself. The entry point is where the
    /// emulator lets DOS set itself up, if the machine has DOS.
    Bootstrap,
    /// Interrupt 9: taking a byte from the keyboard.
    KeyPressed,
    /// Interrupt 16h: giving a program the keys that were typed.
    Keyboard,
    /// Interrupt 10h: putting text on the screen.
    Video,
    /// Interrupt 11h: what equipment the machine has.
    Equipment,
    /// Interrupt 12h: how much memory the machine has.
    MemorySize,
    /// Interrupt 8: counting a tick of the timer.
    TimerTick,
    /// Interrupt 1Ah: reading and setting the time of day.
    TimeOfDay,
    /// Interrupt 15h: system services. An XT has none, and a machine
    /// with memory past one megabyte has the ones for reaching it.
    SystemServices,
}

/// The service whose entry point is at an offset into the BIOS's
/// segment, if there is one there.
pub(crate) fn service_at(offset: u16) -> Option<Service> {
    match offset {
        rom::POWER_ON => Some(Service::PowerOn),
        rom::BOOTSTRAP => Some(Service::Bootstrap),
        rom::KEY_PRESSED => Some(Service::KeyPressed),
        rom::KEYBOARD_SERVICE => Some(Service::Keyboard),
        rom::VIDEO => Some(Service::Video),
        rom::EQUIPMENT => Some(Service::Equipment),
        rom::MEMORY_SIZE => Some(Service::MemorySize),
        rom::SYSTEM_SERVICES => Some(Service::SystemServices),
        rom::TIMER_TICK => Some(Service::TimerTick),
        rom::TIME_OF_DAY => Some(Service::TimeOfDay),
        _ => None,
    }
}

/// Runs a service against the machine.
///
/// The caller has already moved the processor past the entry point, so
/// that it carries on with the code after it. A service that wants the
/// processor to go somewhere else first is free to send it there.
/// Raising an interrupt of its own is one way, and the return from
/// that leads back to the code after the entry point.
pub(crate) fn run(service: Service, cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    match service {
        Service::PowerOn => post::power_on(cpu, mem, ports),
        Service::Bootstrap => {}
        Service::KeyPressed => keyboard::key_pressed(cpu, mem, ports),
        Service::Keyboard => keyboard::keyboard_service(cpu, mem),
        Service::Video => video::video_service(cpu, mem, ports),
        Service::Equipment => system::equipment(cpu, mem),
        Service::MemorySize => system::memory_size(cpu, mem),
        Service::SystemServices => system::system_services(cpu, mem, ports),
        Service::TimerTick => timer::tick(mem),
        Service::TimeOfDay => timer::time_of_day(cpu, mem),
    }
}

/// What DOS asks of the BIOS for its console: keys from the keyboard
/// buffer and characters on the screen.
///
/// A real DOS gets these by raising interrupts 16h and 10h, like any
/// program. This DOS is Rust code and calls the Rust behind those
/// interrupts directly. The difference shows only to a program that
/// has taken over one of those interrupts to watch or change what
/// DOS does with it, and such a program is not seen here.
pub(crate) mod console {
    use super::{keyboard, video};
    use crate::io::Ports;
    use crate::memory::Memory;

    /// The oldest key that has been typed, left in the buffer: its
    /// character in the low byte and its scan code in the high.
    pub(crate) fn next_key(mem: &Memory) -> Option<u16> {
        keyboard::next_key(mem)
    }

    /// Takes the oldest key that has been typed.
    pub(crate) fn take_key(mem: &mut Memory) -> Option<u16> {
        keyboard::take_key(mem)
    }

    /// Throws away every key that has been typed.
    pub(crate) fn discard_keys(mem: &mut Memory) {
        keyboard::empty_buffer(mem);
    }

    /// Whether Ctrl-Break has been pressed since this was last asked.
    pub(crate) fn take_break(mem: &mut Memory) -> bool {
        keyboard::take_break(mem)
    }

    /// Prints a character at the cursor, as a teletype would.
    pub(crate) fn print(mem: &mut Memory, ports: &mut Ports, character: u8) {
        video::print(mem, ports, character);
    }

    /// The column the cursor is in, counted from 0.
    pub(crate) fn cursor_column(mem: &Memory) -> u8 {
        video::cursor_column(mem)
    }

    /// How many rows the screen has in the mode it is in.
    pub(crate) fn rows(mem: &Memory) -> u8 {
        video::rows(mem)
    }

    /// How many columns the screen has in the mode it is in.
    pub(crate) fn columns(mem: &Memory) -> u8 {
        video::columns(mem)
    }

    /// Where the cursor is on the page being shown: its row and its
    /// column, each counted from 0.
    pub(crate) fn cursor(mem: &Memory) -> (u8, u8) {
        video::cursor(mem)
    }

    /// Moves the cursor of the page being shown.
    pub(crate) fn move_cursor(mem: &mut Memory, ports: &mut Ports, row: u8, column: u8) {
        video::move_cursor(mem, ports, row, column);
    }

    /// Puts a character and its colors at a place on the page being
    /// shown, without moving the cursor.
    pub(crate) fn put(mem: &mut Memory, row: u8, column: u8, character: u8, attribute: u8) {
        video::put_on_screen(mem, row, column, character, attribute);
    }

    /// Fills part of a row of the page being shown with spaces in the
    /// colors given: the columns from `left` to `right`, both
    /// included.
    pub(crate) fn blank(mem: &mut Memory, attribute: u8, row: u8, left: u8, right: u8) {
        video::scroll_screen(mem, 0, attribute, (row, left), (row, right));
    }

    /// Fills the whole page being shown with spaces in the colors
    /// given.
    pub(crate) fn clear(mem: &mut Memory, attribute: u8) {
        video::scroll_screen(mem, 0, attribute, (0, 0), (rows(mem) - 1, columns(mem) - 1));
    }

    /// Moves the page being shown up a row, and fills the row left
    /// empty at the bottom with spaces in the colors given.
    pub(crate) fn scroll_up(mem: &mut Memory, attribute: u8) {
        video::scroll_screen(mem, 1, attribute, (0, 0), (rows(mem) - 1, columns(mem) - 1));
    }

    /// Sets the video mode, as interrupt 10h function 00h does.
    pub(crate) fn set_mode(mem: &mut Memory, ports: &mut Ports, mode: u8) {
        video::set_mode(mem, ports, mode);
    }

    /// Puts a key in the buffer as though it had been typed.
    #[cfg(test)]
    pub(crate) fn type_key(mem: &mut Memory, code: u16) {
        keyboard::queue(mem, code);
    }
}

/// The time of day, for DOS.
///
/// A real DOS reads and sets the BIOS's count of ticks through
/// interrupt 1Ah. As with the console, DOS here calls the code behind
/// that interrupt directly.
/// The dots of the picture in a graphics mode, for the mouse driver
/// to draw its cursor with.
///
/// A real driver works the adapter's registers itself to reach video
/// memory. This one is Rust code beside the BIOS, which already knows
/// where every mode keeps its dots, so it borrows that. As with the
/// BIOS's own drawing, the adapter's registers are left alone.
pub(crate) mod dots {
    use super::{data_area, graphics};
    use crate::memory::Memory;

    /// The page of the picture that is being shown.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Picture(graphics::Screen);

    /// The picture, or nothing in a text mode.
    pub(crate) fn picture(mem: &Memory) -> Option<Picture> {
        let page = mem.read_u8(data_area::address(data_area::ACTIVE_PAGE));
        graphics::Screen::of(mem, page).map(Picture)
    }

    impl Picture {
        /// How many dots there are across and down.
        pub(crate) fn size(&self) -> (i32, i32) {
            let (width, height) = self.0.size();
            (width as i32, height as i32)
        }

        /// How many bits of video memory make up one dot.
        pub(crate) fn depth(&self) -> u8 {
            self.0.depth()
        }

        /// The color of a dot.
        pub(crate) fn read(&self, mem: &Memory, x: u16, y: u16) -> u8 {
            self.0.read_dot(mem, x, y)
        }

        /// Sets the color of a dot.
        pub(crate) fn write(&self, mem: &mut Memory, x: u16, y: u16, color: u8) {
            self.0.write_dot(mem, x, y, color);
        }
    }
}

pub(crate) mod clock {
    use super::timer;
    use crate::memory::Memory;

    /// How many ticks the BIOS counts in a day.
    pub(crate) const TICKS_PER_DAY: u32 = timer::TICKS_PER_DAY;

    /// How many ticks have been counted since midnight.
    pub(crate) fn ticks(mem: &Memory) -> u32 {
        timer::tick_count(mem)
    }

    /// Sets the count of ticks since midnight.
    pub(crate) fn set_ticks(mem: &mut Memory, count: u32) {
        timer::set_tick_count(mem, count);
    }

    /// Whether the count has passed midnight and started over since
    /// this was last asked.
    pub(crate) fn take_midnight(mem: &mut Memory) -> bool {
        timer::take_midnight(mem)
    }
}

/// Sets or clears flags as the caller of a service will see them.
///
/// A service is reached by an interrupt, which saved the caller's
/// flags on the stack above the return address, and the `IRET` that
/// ends the service puts them back. So a service that answers through
/// a flag, as many do with the carry flag, has to change the saved
/// copy. Changing the processor's own flags would be undone by the
/// return.
pub(crate) fn set_returned_flags(cpu: &Cpu, mem: &mut Memory, flags: Flags, on: bool) {
    // Above the stack pointer: the return offset, the return segment,
    // and then the flags.
    let saved = physical_address(
        cpu.regs.seg(SegReg::SS),
        cpu.regs.get16(Reg16::SP).wrapping_add(4),
    );
    let mut image = Flags::from_image(mem.read_u16(saved));
    image.set(flags, on);
    mem.write_u16(saved, image.image());
}
