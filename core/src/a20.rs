//! The gate on address line 20, and the two ways a program works it.
//!
//! The 80286 has address lines the 8088 lacked, and the first of
//! them, line 20, changes what old programs see: an address just past
//! one megabyte no longer wraps around to the bottom of memory. So
//! the PC AT put a gate on that line. Closed, the line is held low
//! and the machine addresses memory as a PC does. Open, the processor
//! reaches everything it has lines for. See
//! [`memory`](crate::memory) for what that does to an address.
//!
//! IBM had no spare output on the AT's system board to work the gate
//! with, and found one on the keyboard controller, an 8042
//! microcomputer with a few pins to spare. Bit 1 of that chip's
//! output port is the gate. A program reaches the output port by
//! sending the controller a command on port 64h and then a byte on
//! port 60h, waiting each time for the controller to say it is ready.
//! That follows the keyboard controller section of IBM's Technical
//! Reference for the Personal Computer AT.
//!
//! Going through the keyboard controller is slow, and the PS/2 added
//! a quicker way: bit 1 of port 92h, which IBM's Technical Reference
//! for the Personal System/2 calls system control port A. Later
//! machines have both, and so does this one. The line is open when
//! either asks for it to be.
//!
//! What is here is the gate, not an AT's keyboard controller. Of the
//! controller's commands only the ones that read and write the output
//! port do anything. The keyboard itself still comes in the way it
//! does on a PC XT, through the [peripheral interface](crate::ppi),
//! and bytes from it never show in the status this reports.
//!
//! Both ways of working the gate can also reset the processor: bit 0
//! of the output port, when written low, and bit 0 of port 92h, when
//! written high. Programs for the 80286 use that to get back out of
//! protected mode. This machine has no protected mode to get out of
//! yet, and both bits are ignored.

/// The controller's command that puts its output port where port 60h
/// reads it.
const READ_OUTPUT_PORT: u8 = 0xD0;

/// The controller's command that makes the next byte written to port
/// 60h its output port.
const WRITE_OUTPUT_PORT: u8 = 0xD1;

/// Output port, bit 0: the processor's reset line, which is low to
/// reset. It always reads high here.
const OUTPUT_NO_RESET: u8 = 0x01;

/// Output port, bit 1: the gate.
const OUTPUT_LINE_20: u8 = 0x02;

/// Port 92h, bit 1: the gate.
const FAST_LINE_20: u8 = 0x02;

/// Status, bit 0: a byte is waiting to be read from port 60h.
const STATUS_OUTPUT_FULL: u8 = 0x01;

/// Status, bit 2: the controller has passed its self-test.
const STATUS_SYSTEM: u8 = 0x04;

/// Status, bit 3: the last byte written was a command, on port 64h,
/// and not data, on port 60h.
const STATUS_COMMAND: u8 = 0x08;

/// Status, bit 4: the keyboard is not locked.
const STATUS_UNLOCKED: u8 = 0x10;

/// The gate on address line 20.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    /// The keyboard controller's output port, as last written.
    output_port: u8,
    /// Bit 1 of port 92h.
    fast: bool,
    /// Whether the controller has been told that the next byte on
    /// port 60h is for its output port.
    expecting_output_port: bool,
    /// A byte the controller has been asked for and that port 60h
    /// has not read yet.
    answer: Option<u8>,
    /// Whether the last byte written was a command.
    command_last: bool,
}

impl Gate {
    /// Creates the gate closed, which is how the BIOS of an AT
    /// leaves it for DOS.
    pub fn new() -> Self {
        Self {
            output_port: OUTPUT_NO_RESET,
            fast: false,
            expecting_output_port: false,
            answer: None,
            command_last: false,
        }
    }

    /// Whether the gate is open: whether either the keyboard
    /// controller or port 92h asks for it to be.
    pub fn open(&self) -> bool {
        self.fast || self.output_port & OUTPUT_LINE_20 != 0
    }

    /// Opens or closes the gate, as the BIOS does for a program that
    /// asks it to. Closing it takes both bits low, since either one
    /// would hold it open.
    pub fn set_open(&mut self, open: bool) {
        self.fast = open;
        if !open {
            self.output_port &= !OUTPUT_LINE_20;
        }
    }

    /// Takes a command for the keyboard controller: a write to port
    /// 64h.
    ///
    /// A command the controller does not know is dropped. That
    /// includes the commands that pulse its output pins, which
    /// programs send after opening the gate to be sure the controller
    /// has finished with the byte before.
    pub fn write_command(&mut self, command: u8) {
        self.command_last = true;
        self.expecting_output_port = false;
        match command {
            READ_OUTPUT_PORT => self.answer = Some(self.output_port),
            WRITE_OUTPUT_PORT => self.expecting_output_port = true,
            _ => {}
        }
    }

    /// Offers the controller a byte written to port 60h. Returns
    /// whether the controller took it, which it does when it was
    /// waiting for its output port.
    pub fn write_data(&mut self, value: u8) -> bool {
        self.command_last = false;
        if !self.expecting_output_port {
            return false;
        }
        self.expecting_output_port = false;
        self.output_port = value | OUTPUT_NO_RESET;
        true
    }

    /// Gives up the byte the controller was asked for, if it has one
    /// waiting, as a read of port 60h. It can be read once.
    pub fn read_data(&mut self) -> Option<u8> {
        self.answer.take()
    }

    /// The controller's status: a read of port 64h.
    ///
    /// The bit that says the controller is still busy with the last
    /// byte written never shows, because this one is never busy.
    pub fn read_status(&self) -> u8 {
        let mut status = STATUS_SYSTEM | STATUS_UNLOCKED;
        if self.answer.is_some() {
            status |= STATUS_OUTPUT_FULL;
        }
        if self.command_last {
            status |= STATUS_COMMAND;
        }
        status
    }

    /// Reads port 92h. Only the gate's bit is here, and the others
    /// read as zero.
    pub fn read_fast(&self) -> u8 {
        if self.fast { FAST_LINE_20 } else { 0 }
    }

    /// Writes port 92h.
    pub fn write_fast(&mut self, value: u8) {
        self.fast = value & FAST_LINE_20 != 0;
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_starts_closed() {
        let gate = Gate::new();

        assert!(!gate.open());
        assert_eq!(gate.read_fast(), 0x00);
    }

    #[test]
    fn the_keyboard_controller_opens_and_closes_the_gate() {
        let mut gate = Gate::new();

        gate.write_command(0xD1);
        assert!(gate.write_data(0xDF));
        assert!(gate.open());

        gate.write_command(0xD1);
        assert!(gate.write_data(0xDD));
        assert!(!gate.open());
    }

    #[test]
    fn a_byte_the_controller_was_not_waiting_for_is_not_taken() {
        let mut gate = Gate::new();

        assert!(!gate.write_data(0xDF));
        assert!(!gate.open());

        // It waits for one byte, not for every byte after.
        gate.write_command(0xD1);
        assert!(gate.write_data(0xDD));
        assert!(!gate.write_data(0xDF));
        assert!(!gate.open());
    }

    #[test]
    fn another_command_ends_the_wait_for_the_output_port() {
        let mut gate = Gate::new();

        gate.write_command(0xD1);
        gate.write_command(0xFF);

        assert!(!gate.write_data(0xDF));
        assert!(!gate.open());
    }

    #[test]
    fn the_output_port_reads_back_once() {
        let mut gate = Gate::new();
        gate.write_command(0xD1);
        gate.write_data(0xDF);
        assert_eq!(gate.read_data(), None);

        gate.write_command(0xD0);

        assert_eq!(gate.read_status() & 0x01, 0x01);
        assert_eq!(gate.read_data(), Some(0xDF));
        assert_eq!(gate.read_status() & 0x01, 0x00);
        assert_eq!(gate.read_data(), None);
    }

    #[test]
    fn the_reset_line_always_reads_high() {
        let mut gate = Gate::new();
        gate.write_command(0xD0);
        assert_eq!(gate.read_data(), Some(0x01));

        // Written low, it would reset the processor. It is ignored.
        gate.write_command(0xD1);
        gate.write_data(0x02);
        gate.write_command(0xD0);
        assert_eq!(gate.read_data(), Some(0x03));
    }

    #[test]
    fn the_controller_is_never_busy() {
        let mut gate = Gate::new();
        assert_eq!(gate.read_status(), 0x14);

        gate.write_command(0xD1);
        assert_eq!(gate.read_status(), 0x1C);

        gate.write_data(0xDF);
        assert_eq!(gate.read_status(), 0x14);
    }

    #[test]
    fn port_92h_opens_and_closes_the_gate() {
        let mut gate = Gate::new();

        gate.write_fast(0x02);
        assert!(gate.open());
        assert_eq!(gate.read_fast(), 0x02);

        gate.write_fast(0x00);
        assert!(!gate.open());
    }

    #[test]
    fn the_reset_bit_of_port_92h_is_ignored() {
        let mut gate = Gate::new();

        gate.write_fast(0x03);

        assert!(gate.open());
        assert_eq!(gate.read_fast(), 0x02);
    }

    #[test]
    fn either_way_of_asking_holds_the_gate_open() {
        let mut gate = Gate::new();
        gate.write_command(0xD1);
        gate.write_data(0xDF);
        gate.write_fast(0x02);

        gate.write_fast(0x00);
        assert!(gate.open());

        gate.write_command(0xD1);
        gate.write_data(0xDD);
        assert!(!gate.open());
    }

    #[test]
    fn the_bios_closes_the_gate_whichever_way_it_was_opened() {
        let mut gate = Gate::new();
        gate.write_command(0xD1);
        gate.write_data(0xDF);
        gate.write_fast(0x02);

        gate.set_open(false);
        assert!(!gate.open());

        gate.set_open(true);
        assert!(gate.open());
        assert_eq!(gate.read_fast(), 0x02);
    }
}
