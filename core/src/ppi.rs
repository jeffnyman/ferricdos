//! The 8255 programmable peripheral interface, as a PC XT wires it.
//!
//! The 8255 is a general-purpose chip: three 8-bit ports, called A, B,
//! and C, that a program can read pins through or drive pins with. What
//! makes it interesting is what the system board connects those pins to,
//! which is a collection of odds and ends that had no chip of their own:
//!
//! - Port A reads the byte the keyboard last sent. The keyboard sends
//!   its bytes one bit at a time, and a shift register on the board
//!   collects them. When a byte is complete the board raises an
//!   interrupt request and holds the keyboard off until the program has
//!   read the byte and cleared the register.
//! - Port B is eight switches the program controls: the speaker, the
//!   gate of the timer's third counter, and the lines that clear the
//!   keyboard's byte and reset the keyboard.
//! - Port C reads a few signals back, among them the output of the
//!   timer's third counter.
//!
//! The chip follows Intel's 8255A datasheet, and what each pin is wired
//! to follows the system board section of IBM's Technical Reference for
//! the Personal Computer XT.
//!
//! The chip can be set up many ways. Only the one the board is built for
//! is here: port A reading, port B driving, port C reading. Several
//! things on the board are left for later too. The configuration
//! switches read as zero, the two bits of port C that report a memory
//! or expansion card fault never do, and the speaker bit is kept but
//! makes no sound yet.

/// Port B, bit 0: the gate of the timer's third counter.
const TIMER_2_GATE: u8 = 0x01;

/// Port B, bit 1: lets the timer's third counter drive the speaker.
const SPEAKER: u8 = 0x02;

/// Port B, bit 6: low holds the clock wire of the keyboard cable low,
/// which stops the keyboard from sending and, held long enough, resets
/// it.
const KEYBOARD_CLOCK: u8 = 0x40;

/// Port B, bit 7: high clears the keyboard's byte and drops its
/// interrupt request.
const KEYBOARD_CLEAR: u8 = 0x80;

/// Port C, bit 5: the output of the timer's third counter.
const TIMER_2_OUTPUT: u8 = 0x20;

/// The bit of a byte written to the control port that makes it a mode
/// word. Without it the byte sets or clears one pin of port C.
const MODE_SET: u8 = 0x80;

/// The 8255 and the keyboard's shift register behind its port A.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ppi {
    /// What was last written to port B.
    port_b: u8,
    /// The byte the keyboard last sent, which port A reads.
    scan_code: u8,
    /// Whether that byte is still waiting for the program to clear it.
    full: bool,
}

impl Ppi {
    /// Creates the chip as it is at power-on, with every bit of port B
    /// low.
    ///
    /// That leaves the keyboard's clock held low, so nothing arrives
    /// from the keyboard until a program releases it.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one of the chip's four ports. `offset` is 0 to 3 for ports
    /// A, B, C, and the control port.
    ///
    /// Port C reports the output of the timer's third counter, and the
    /// chip has no way to find that out by itself, so the caller passes
    /// it in.
    ///
    /// The control port cannot be read, and gives what an unconnected
    /// port does.
    pub fn read(&mut self, offset: u8, timer_2_output: bool) -> u8 {
        match offset & 3 {
            0 => self.scan_code,
            1 => self.port_b,
            2 => {
                if timer_2_output {
                    TIMER_2_OUTPUT
                } else {
                    0
                }
            }
            _ => 0xFF,
        }
    }

    /// Writes one of the chip's four ports.
    ///
    /// Only port B and the control port take anything. Ports A and C
    /// are inputs, and writing to them does nothing.
    pub fn write(&mut self, offset: u8, value: u8) {
        match offset & 3 {
            1 => self.set_port_b(value),
            // Choosing a mode clears every output, whatever the mode.
            3 if value & MODE_SET != 0 => self.set_port_b(0),
            _ => {}
        }
    }

    fn set_port_b(&mut self, value: u8) {
        self.port_b = value;
        if value & KEYBOARD_CLEAR != 0 {
            self.scan_code = 0;
            self.full = false;
        }
    }

    /// Takes a byte from the keyboard. Port A reads it from now on, and
    /// the interrupt request goes up.
    ///
    /// The keyboard should only send when
    /// [`ready_for_byte`](Self::ready_for_byte) says so.
    pub fn receive(&mut self, byte: u8) {
        self.scan_code = byte;
        self.full = true;
    }

    /// Whether the keyboard may send a byte: its clock is not held low,
    /// its last byte has been cleared, and the clear line has been let
    /// go.
    pub fn ready_for_byte(&self) -> bool {
        !self.full && !self.keyboard_clock_held() && self.port_b & KEYBOARD_CLEAR == 0
    }

    /// Whether a byte from the keyboard is waiting. This is the signal
    /// wired to request line 1 of the interrupt controller.
    pub fn interrupt_request(&self) -> bool {
        self.full
    }

    /// Whether the program is holding the keyboard's clock low. Letting
    /// it go again is what resets the keyboard.
    pub fn keyboard_clock_held(&self) -> bool {
        self.port_b & KEYBOARD_CLOCK == 0
    }

    /// The gate of the timer's third counter.
    pub fn timer_2_gate(&self) -> bool {
        self.port_b & TIMER_2_GATE != 0
    }

    /// Whether the timer's third counter is connected to the speaker.
    pub fn speaker_enabled(&self) -> bool {
        self.port_b & SPEAKER != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chip with the keyboard's clock released, ready for a byte.
    fn listening() -> Ppi {
        let mut ppi = Ppi::new();
        ppi.write(1, 0x40);
        ppi
    }

    #[test]
    fn at_power_on_the_keyboard_is_held_off() {
        let mut ppi = Ppi::new();

        assert_eq!(ppi.read(1, false), 0x00);
        assert!(ppi.keyboard_clock_held());
        assert!(!ppi.ready_for_byte());
        assert!(!ppi.interrupt_request());
    }

    #[test]
    fn port_b_reads_back_what_was_written() {
        let mut ppi = Ppi::new();
        ppi.write(1, 0x5A);

        assert_eq!(ppi.read(1, false), 0x5A);
    }

    #[test]
    fn releasing_the_clock_lets_the_keyboard_send() {
        let mut ppi = Ppi::new();
        ppi.write(1, 0x40);

        assert!(!ppi.keyboard_clock_held());
        assert!(ppi.ready_for_byte());
    }

    #[test]
    fn a_received_byte_reads_on_port_a_and_requests_an_interrupt() {
        let mut ppi = listening();
        ppi.receive(0x1E);

        assert!(ppi.interrupt_request());
        assert_eq!(ppi.read(0, false), 0x1E);
    }

    #[test]
    fn reading_port_a_does_not_clear_the_byte() {
        let mut ppi = listening();
        ppi.receive(0x1E);

        assert_eq!(ppi.read(0, false), 0x1E);
        assert_eq!(ppi.read(0, false), 0x1E);
        assert!(ppi.interrupt_request());
        assert!(!ppi.ready_for_byte());
    }

    #[test]
    fn the_keyboard_is_held_off_until_the_byte_is_cleared() {
        let mut ppi = listening();
        ppi.receive(0x1E);
        assert!(!ppi.ready_for_byte());

        // Raising bit 7 clears the byte and the request.
        ppi.write(1, 0xC0);
        assert!(!ppi.interrupt_request());
        assert_eq!(ppi.read(0, false), 0x00);
        // The keyboard still has to wait for the bit to drop again.
        assert!(!ppi.ready_for_byte());

        ppi.write(1, 0x40);
        assert!(ppi.ready_for_byte());
    }

    #[test]
    fn holding_the_clock_low_keeps_a_waiting_byte() {
        let mut ppi = listening();
        ppi.receive(0x1E);

        ppi.write(1, 0x00);

        assert!(ppi.keyboard_clock_held());
        assert!(ppi.interrupt_request());
        assert_eq!(ppi.read(0, false), 0x1E);
    }

    #[test]
    fn bit_0_of_port_b_is_the_gate_of_the_timers_third_counter() {
        let mut ppi = Ppi::new();
        assert!(!ppi.timer_2_gate());

        ppi.write(1, 0x01);
        assert!(ppi.timer_2_gate());
        assert!(!ppi.speaker_enabled());
    }

    #[test]
    fn bit_1_of_port_b_connects_the_speaker() {
        let mut ppi = Ppi::new();
        assert!(!ppi.speaker_enabled());

        ppi.write(1, 0x02);
        assert!(ppi.speaker_enabled());
        assert!(!ppi.timer_2_gate());
    }

    #[test]
    fn port_c_reports_the_output_of_the_timers_third_counter() {
        let mut ppi = Ppi::new();

        assert_eq!(ppi.read(2, false), 0x00);
        assert_eq!(ppi.read(2, true), 0x20);
    }

    #[test]
    fn choosing_a_mode_clears_port_b() {
        let mut ppi = listening();
        ppi.write(1, 0x43);

        // 99h is what the BIOS writes: A reading, B driving, C reading.
        ppi.write(3, 0x99);

        assert_eq!(ppi.read(1, false), 0x00);
        assert!(ppi.keyboard_clock_held());
        assert!(!ppi.timer_2_gate());
    }

    #[test]
    fn a_control_byte_without_the_top_bit_leaves_port_b_alone() {
        let mut ppi = listening();

        // This form sets one pin of port C, which is not driven here.
        ppi.write(3, 0x0B);

        assert_eq!(ppi.read(1, false), 0x40);
        assert_eq!(ppi.read(2, false), 0x00);
    }

    #[test]
    fn the_control_port_cannot_be_read() {
        let mut ppi = Ppi::new();
        ppi.write(3, 0x99);

        assert_eq!(ppi.read(3, false), 0xFF);
    }

    #[test]
    fn writing_to_the_input_ports_does_nothing() {
        let mut ppi = listening();
        ppi.receive(0x1E);

        ppi.write(0, 0x55);
        ppi.write(2, 0xFF);

        assert_eq!(ppi.read(0, false), 0x1E);
        assert_eq!(ppi.read(2, false), 0x00);
    }
}
