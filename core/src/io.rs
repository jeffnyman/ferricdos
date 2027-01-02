//! I/O ports.
//!
//! Besides memory, the processor has a second, smaller address space of
//! 65,536 ports, reached only by the `IN` and `OUT` instructions. On a PC
//! this is where the hardware lives: the interrupt controller, the timer,
//! the keyboard, the video card's registers. This follows the description
//! of the I/O space in Intel's iAPX 86/88, 186/188 User's Manual.
//!
//! Where each device sits among the ports follows the I/O address map in
//! IBM's Technical Reference for the Personal Computer. The two ports
//! that belong to a later machine, the PC AT's keyboard controller
//! command port and the PS/2's system control port A, are where
//! IBM's references for those machines put them. So are the PC AT's
//! second interrupt controller and its real-time clock.

use crate::a20::Gate;
use crate::host::DateTime;
use crate::keyboard::Keyboard;
use crate::memory::Memory;
use crate::pic::Pic;
use crate::pit::Pit;
use crate::ppi::Ppi;
use crate::rtc::Rtc;
use crate::speaker::Speaker;
use crate::vga::Vga;
use crate::vga::planes::Access;

/// What the processor reads and writes ports through.
///
/// The processor knows nothing about what is on the other side. A device
/// only has to handle bytes; words are built from them.
pub trait IoBus {
    /// Reads a byte from a port.
    ///
    /// This takes `&mut self` because on real hardware reading a port is
    /// often an action in itself: it can acknowledge an interrupt or take
    /// a byte out of a buffer.
    fn read_u8(&mut self, port: u16) -> u8;

    /// Writes a byte to a port.
    fn write_u8(&mut self, port: u16, value: u8);

    /// Reads a word, as two bytes: the low byte from `port` and the high
    /// byte from the port after it.
    fn read_u16(&mut self, port: u16) -> u16 {
        let low = self.read_u8(port);
        let high = self.read_u8(port.wrapping_add(1));
        u16::from_le_bytes([low, high])
    }

    /// Writes a word, as two bytes: the low byte to `port` and the high
    /// byte to the port after it.
    fn write_u16(&mut self, port: u16, value: u16) {
        let [low, high] = value.to_le_bytes();
        self.write_u8(port, low);
        self.write_u8(port.wrapping_add(1), high);
    }
}

/// The processor's interrupt request input, seen from the processor.
///
/// The processor does not know what is asking. Between instructions it
/// looks at whether the signal is raised, and if it is willing to be
/// interrupted, it acknowledges and is told which interrupt to take.
pub trait InterruptLine {
    /// Whether an interrupt is being requested.
    fn interrupt_pending(&self) -> bool;

    /// Acknowledges the request and returns the interrupt number.
    fn acknowledge(&mut self) -> u8;
}

/// What reading a port with nothing behind it gives.
///
/// With no device driving the data lines they float high, so every bit
/// reads as one.
pub const UNCONNECTED: u8 = 0xFF;

/// The first of the interrupt controller's two ports. The second is the
/// one after it.
const PIC_BASE: u16 = 0x0020;

/// The first of the two ports of the PC AT's real-time clock.
const RTC_BASE: u16 = 0x0070;

/// The first of the two ports of the PC AT's second interrupt
/// controller.
const SECOND_PIC_BASE: u16 = 0x00A0;

/// The request line of the first interrupt controller that the
/// second one's output is wired to.
const CASCADE_LINE: u8 = 2;

/// The first of the timer's four ports.
const PIT_BASE: u16 = 0x0040;

/// How many cycles of the processor's clock make one pulse of the
/// timer's.
///
/// A PC derives both from one 14.31818 MHz crystal. The processor gets a
/// third of it, 4.77 MHz, and the timer a twelfth, 1.19 MHz.
const CYCLES_PER_TIMER_PULSE: u64 = 4;

/// The first of the peripheral interface's four ports.
const PPI_BASE: u16 = 0x0060;

/// The port of the peripheral interface that reads the keyboard's
/// byte. On a PC AT it is the keyboard controller's data port.
const KEYBOARD_DATA: u16 = 0x0060;

/// The PC AT's keyboard controller: commands when written, status
/// when read.
const KEYBOARD_CONTROLLER: u16 = 0x0064;

/// The PS/2's system control port A.
const SYSTEM_CONTROL_A: u16 = 0x0092;

/// The video adapter's ports. It does not answer on all of them, and
/// which it does answer on depends on how it has been set.
const VGA_BASE: u16 = 0x03B0;
const VGA_LAST: u16 = 0x03DF;

/// The interrupt controller's request line that the timer's first
/// counter is wired to.
const TIMER_REQUEST_LINE: u8 = 0;

/// The interrupt controller's request line that the keyboard's byte
/// arriving is wired to.
const KEYBOARD_REQUEST_LINE: u8 = 1;

/// The counter of the timer that the peripheral interface gates and
/// listens to. It is the one that makes the speaker's tone.
const SPEAKER_COUNTER: usize = 2;

/// The ports of one machine, and the devices behind them.
///
/// So far the devices are the interrupt controller, the timer, the
/// peripheral interface with the keyboard and the speaker behind it,
/// and the video adapter. Every other port is unconnected: reads give [`UNCONNECTED`] and writes go nowhere. Devices
/// will be added here as they are built.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ports {
    pic: Pic,
    pit: Pit,
    ppi: Ppi,
    vga: Vga,
    /// Not behind any port: the keyboard is on the end of a cable, and
    /// the machine only sees what it sends to the peripheral interface.
    keyboard: Keyboard,
    /// Not behind a port of its own either: it listens to the timer's
    /// third counter and to one bit of the peripheral interface.
    speaker: Speaker,
    /// The gate on address line 20, on a machine whose processor has
    /// such a line. See [`at_class`](Self::at_class).
    gate: Option<Gate>,
    /// The second interrupt controller, on the same kind of machine.
    /// Its request lines are numbered 8 to 15, and its output is
    /// wired to line 2 of the first.
    second_pic: Option<Pic>,
    /// The real-time clock, on the same kind of machine.
    rtc: Option<Rtc>,
    /// Cycles that have gone by without yet adding up to a timer pulse.
    spare_cycles: u64,
}

impl Ports {
    /// Creates the ports of a machine as it is at power-on.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates the ports of a machine as [`new`](Self::new) does, with
    /// a speaker that makes `sample_rate` samples of sound a second.
    /// The speaker of a machine made with `new` makes none.
    pub fn with_sample_rate(sample_rate: u32) -> Self {
        Self {
            speaker: Speaker::new(sample_rate),
            ..Self::default()
        }
    }

    /// Adds what a PC AT has that a PC XT does not, as far as it has
    /// been built:
    ///
    /// - The gate on address line 20, and the ports a program works
    ///   it through: the keyboard controller's at 60h and 64h, and
    ///   port 92h.
    /// - A second interrupt controller at ports A0h and A1h, with
    ///   request lines 8 to 15.
    /// - A real-time clock at ports 70h and 71h. It starts at the
    ///   beginning of 1980 and says the machine has 640 KB of
    ///   memory and no more; [`with_clock`](Self::with_clock) puts
    ///   in one that knows better.
    ///
    /// Without this those ports are unconnected, as they are on a PC
    /// XT. The rest of the machine stays a PC XT's either way. The
    /// keyboard still comes in through the peripheral interface.
    pub fn at_class(mut self) -> Self {
        self.gate = Some(Gate::new());
        self.second_pic = Some(Pic::new());
        self.rtc = Some(Rtc::new(DateTime::EARLIEST, 640, 0));
        self
    }

    /// Replaces the real-time clock of a machine made with
    /// [`at_class`](Self::at_class) with one set to the time, and
    /// told of the memory, that the machine really has. A machine
    /// with no clock stays without one.
    pub fn with_clock(mut self, rtc: Rtc) -> Self {
        if self.rtc.is_some() {
            self.rtc = Some(rtc);
        }
        self
    }

    /// Whether the machine has a second interrupt controller.
    pub(crate) fn has_second_interrupt_controller(&self) -> bool {
        self.second_pic.is_some()
    }

    /// Carries the second interrupt controller's output to the line
    /// of the first that it is wired to. This has to follow anything
    /// that could change that output.
    fn carry_cascade(&mut self) {
        if let Some(second) = &self.second_pic {
            self.pic.set_line(CASCADE_LINE, second.interrupt_pending());
        }
    }

    /// Whether the gate on address line 20 is open, or `None` on a
    /// machine with no such gate.
    ///
    /// The gate is behind the ports and what it gates is in memory,
    /// so the machine carries this across after every step.
    pub(crate) fn line_20(&self) -> Option<bool> {
        self.gate.as_ref().map(Gate::open)
    }

    /// Opens or closes the gate on address line 20, for the BIOS.
    /// Returns whether there is a gate.
    pub(crate) fn set_line_20(&mut self, open: bool) -> bool {
        match &mut self.gate {
            Some(gate) => {
                gate.set_open(open);
                true
            }
            None => false,
        }
    }

    /// Lets time pass for the devices: `cycles` cycles of the
    /// processor's clock.
    ///
    /// The timer counts one pulse for every four cycles, and whatever is
    /// left over is kept for the next call. After each pulse the output
    /// of the timer's first counter is passed on to the interrupt
    /// controller, which is how the system clock tick gets raised. The
    /// speaker hears every pulse too, with the output of the third
    /// counter and the bit of port B that lets it through.
    ///
    /// The keyboard gets its chance to send here as well, and the video
    /// adapter moves on through the frame it is drawing.
    pub(crate) fn advance(&mut self, cycles: u64) {
        let total = self.spare_cycles + cycles;
        self.spare_cycles = total % CYCLES_PER_TIMER_PULSE;

        // One pulse at a time, because an output can go low and come
        // back within two pulses, and the interrupt controller has to
        // see both edges.
        for _ in 0..total / CYCLES_PER_TIMER_PULSE {
            self.pit.tick(1);
            self.pic.set_line(TIMER_REQUEST_LINE, self.pit.output(0));
            self.speaker
                .tick(self.pit.output(SPEAKER_COUNTER), self.ppi.speaker_enabled());
        }

        if let Some(rtc) = &mut self.rtc {
            rtc.advance(cycles);
        }
        self.poll_keyboard();
        self.vga.advance(cycles);
    }

    /// Gives the keyboard its chance to send: if it has a byte and the
    /// peripheral interface is ready for one, the byte goes across and
    /// the keyboard's interrupt request is raised.
    ///
    /// This happens whenever time passes. The BIOS also asks for it
    /// directly while it sets the machine up, where a real one would
    /// sit and wait for the keyboard to answer.
    pub(crate) fn poll_keyboard(&mut self) {
        if self.ppi.ready_for_byte()
            && let Some(byte) = self.keyboard.next_byte()
        {
            self.ppi.receive(byte);
        }
        self.pic
            .set_line(KEYBOARD_REQUEST_LINE, self.ppi.interrupt_request());
    }

    /// How many frames the video adapter has finished since power-on.
    /// Raises or lowers an interrupt request line, for a device that
    /// is not one of the machine's own: the mouse driver stands in
    /// for a mouse this way.
    ///
    /// Lines 8 to 15 are the second controller's. On a machine with
    /// only one controller they lead nowhere.
    pub(crate) fn request_interrupt(&mut self, line: u8, high: bool) {
        if line < 8 {
            self.pic.set_line(line, high);
        } else if let Some(second) = &mut self.second_pic {
            second.set_line(line - 8, high);
            self.carry_cascade();
        }
    }

    pub(crate) fn frames(&self) -> u64 {
        self.vga.frames()
    }

    /// How the video adapter's registers say its memory is reached,
    /// if a program has written to those registers since this was
    /// last asked.
    pub(crate) fn take_video_access(&mut self) -> Option<Access> {
        self.vga.take_access()
    }

    /// Has the video adapter draw its picture from what is in memory.
    pub(crate) fn draw_frame(&mut self, mem: &Memory) {
        self.vga.render(mem);
    }

    /// The width and height of the picture the video adapter last
    /// drew.
    pub(crate) fn frame_size(&self) -> (usize, usize) {
        self.vga.frame_size()
    }

    /// The picture the video adapter last drew.
    pub(crate) fn framebuffer(&self) -> &[u32] {
        self.vga.framebuffer()
    }

    /// How many samples of sound the speaker makes a second.
    pub(crate) fn sample_rate(&self) -> u32 {
        self.speaker.sample_rate()
    }

    /// How many moments of sound are waiting. See
    /// [`Speaker::available`].
    pub(crate) fn audio_available(&self) -> usize {
        self.speaker.available()
    }

    /// Moves waiting sound into `out`. See [`Speaker::drain`].
    pub(crate) fn drain_audio(&mut self, out: &mut [i16]) -> usize {
        self.speaker.drain(out)
    }

    /// Reports that a key went down or came up. See
    /// [`Keyboard::key_event`].
    pub(crate) fn key_event(&mut self, scan_code: u8, pressed: bool) {
        self.keyboard.key_event(scan_code, pressed);
    }

    /// Writes one of the peripheral interface's ports, and carries the
    /// result along the wires that leave the chip.
    fn write_ppi(&mut self, offset: u8, value: u8) {
        let clock_was_held = self.ppi.keyboard_clock_held();
        self.ppi.write(offset, value);

        // The keyboard resets when its clock is let go after being held
        // low. A real one wants it held for 20 milliseconds. This one
        // does not time it.
        if clock_was_held && !self.ppi.keyboard_clock_held() {
            self.keyboard.reset();
        }
        self.pit.set_gate(SPEAKER_COUNTER, self.ppi.timer_2_gate());
        self.pic
            .set_line(KEYBOARD_REQUEST_LINE, self.ppi.interrupt_request());
    }

    /// The interrupt controller, for a test to raise a request line on.
    #[cfg(test)]
    pub(crate) fn pic_mut(&mut self) -> &mut Pic {
        &mut self.pic
    }
}

impl IoBus for Ports {
    fn read_u8(&mut self, port: u16) -> u8 {
        match port {
            PIC_BASE..=0x0021 => self.pic.read((port - PIC_BASE) as u8),
            PIT_BASE..=0x0043 => self.pit.read((port - PIT_BASE) as u8),
            SECOND_PIC_BASE..=0x00A1 => match &mut self.second_pic {
                Some(second) => second.read((port - SECOND_PIC_BASE) as u8),
                None => UNCONNECTED,
            },
            RTC_BASE..=0x0071 => match &mut self.rtc {
                Some(rtc) => rtc.read((port - RTC_BASE) as u8),
                None => UNCONNECTED,
            },
            KEYBOARD_CONTROLLER | SYSTEM_CONTROL_A => match &self.gate {
                Some(gate) if port == KEYBOARD_CONTROLLER => gate.read_status(),
                Some(gate) => gate.read_fast(),
                None => UNCONNECTED,
            },
            PPI_BASE..=0x0063 => {
                // A byte the keyboard controller was asked for comes
                // before anything from the keyboard.
                if port == KEYBOARD_DATA
                    && let Some(answer) = self.gate.as_mut().and_then(Gate::read_data)
                {
                    return answer;
                }
                let timer_output = self.pit.output(SPEAKER_COUNTER);
                self.ppi.read((port - PPI_BASE) as u8, timer_output)
            }
            VGA_BASE..=VGA_LAST => self.vga.read(port),
            _ => UNCONNECTED,
        }
    }

    fn write_u8(&mut self, port: u16, value: u8) {
        match port {
            PIC_BASE..=0x0021 => self.pic.write((port - PIC_BASE) as u8, value),
            PIT_BASE..=0x0043 => self.pit.write((port - PIT_BASE) as u8, value),
            SECOND_PIC_BASE..=0x00A1 => {
                if let Some(second) = &mut self.second_pic {
                    second.write((port - SECOND_PIC_BASE) as u8, value);
                    // A new mask or an end of interrupt can raise or
                    // drop its output.
                    self.carry_cascade();
                }
            }
            RTC_BASE..=0x0071 => {
                if let Some(rtc) = &mut self.rtc {
                    rtc.write((port - RTC_BASE) as u8, value);
                }
            }
            KEYBOARD_CONTROLLER => {
                if let Some(gate) = &mut self.gate {
                    gate.write_command(value);
                }
            }
            SYSTEM_CONTROL_A => {
                if let Some(gate) = &mut self.gate {
                    gate.write_fast(value);
                }
            }
            PPI_BASE..=0x0063 => {
                // The keyboard controller gets the first look at a
                // byte on its data port.
                let taken = port == KEYBOARD_DATA
                    && self
                        .gate
                        .as_mut()
                        .is_some_and(|gate| gate.write_data(value));
                if !taken {
                    self.write_ppi((port - PPI_BASE) as u8, value);
                }
            }
            VGA_BASE..=VGA_LAST => self.vga.write(port, value),
            _ => {}
        }
    }
}

/// The interrupt controller's output is the processor's input.
impl InterruptLine for Ports {
    fn interrupt_pending(&self) -> bool {
        self.pic.interrupt_pending()
    }

    /// With one controller, the controller answers. With two, the
    /// first says which line the request came in on, and if that is
    /// a line it was told has a controller behind it, that controller
    /// gives the interrupt number.
    fn acknowledge(&mut self) -> u8 {
        let Some(second) = &mut self.second_pic else {
            return self.pic.acknowledge();
        };
        let Some(line) = self.pic.acknowledge_line() else {
            // Nothing to deliver: the controller's own answer for
            // that.
            return self.pic.acknowledge();
        };
        if !self.pic.has_controller_on(line) {
            return self.pic.vector(line);
        }
        // Only line 2 has a controller wired to it, and that
        // controller answers only to the line it was told it is on.
        // If the two were set up to disagree, nothing drives the
        // data lines.
        if line != CASCADE_LINE || !second.answers_on(line) {
            return UNCONNECTED;
        }
        let number = second.acknowledge();
        // Its output drops as it answers, and comes back up if it
        // has another request to deliver, which the first controller
        // sees as a new one.
        self.pic.set_line(CASCADE_LINE, false);
        self.carry_cascade();
        number
    }
}

/// A stand-in for the machine's ports in tests of the processor: nothing
/// is connected, and a test can put one interrupt request on the line.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct RequestLine {
    /// The number of the interrupt being requested, if one is.
    pub request: Option<u8>,
}

#[cfg(test)]
impl IoBus for RequestLine {
    fn read_u8(&mut self, _port: u16) -> u8 {
        UNCONNECTED
    }

    fn write_u8(&mut self, _port: u16, _value: u8) {}
}

#[cfg(test)]
impl InterruptLine for RequestLine {
    fn interrupt_pending(&self) -> bool {
        self.request.is_some()
    }

    /// The request is gone once it has been acknowledged.
    fn acknowledge(&mut self) -> u8 {
        self.request.take().unwrap_or(UNCONNECTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus that hands back the low byte of the port number and keeps a
    /// record of everything asked of it.
    #[derive(Default)]
    struct EchoBus {
        reads: Vec<u16>,
        writes: Vec<(u16, u8)>,
    }

    impl IoBus for EchoBus {
        fn read_u8(&mut self, port: u16) -> u8 {
            self.reads.push(port);
            port as u8
        }

        fn write_u8(&mut self, port: u16, value: u8) {
            self.writes.push((port, value));
        }
    }

    #[test]
    fn a_machine_with_no_gate_has_nothing_on_its_ports() {
        let mut ports = Ports::new();
        assert_eq!(ports.line_20(), None);

        ports.write_u8(0x0092, 0x02);
        ports.write_u8(0x0064, 0xD1);
        ports.write_u8(0x0060, 0xDF);

        assert_eq!(ports.read_u8(0x0092), UNCONNECTED);
        assert_eq!(ports.read_u8(0x0064), UNCONNECTED);
        assert_eq!(ports.line_20(), None);
        assert!(!ports.set_line_20(true));
        assert_eq!(ports, Ports::new());
    }

    /// The ports of a machine with two interrupt controllers, set up
    /// as an AT's BIOS does it: interrupts 08h to 0Fh from the first
    /// and 70h to 77h from the second, which is behind line 2, and
    /// nothing masked.
    fn ports_with_two_controllers() -> Ports {
        let mut ports = Ports::new().at_class();
        for (port, value) in [
            (0x20, 0x11),
            (0x21, 0x08),
            (0x21, 0x04),
            (0x21, 0x01),
            (0x21, 0x00),
            (0xA0, 0x11),
            (0xA1, 0x70),
            (0xA1, 0x02),
            (0xA1, 0x01),
            (0xA1, 0x00),
        ] {
            ports.write_u8(port, value);
        }
        ports
    }

    #[test]
    fn a_machine_with_one_controller_has_nothing_at_port_a0h() {
        let mut ports = Ports::new();
        set_up_interrupt_controller(&mut ports);

        ports.write_u8(0xA0, 0x11);
        assert_eq!(ports.read_u8(0xA0), UNCONNECTED);
        assert_eq!(ports.read_u8(0xA1), UNCONNECTED);

        // And lines 8 to 15 lead nowhere.
        ports.request_interrupt(8, true);
        assert!(!ports.interrupt_pending());
        assert!(!ports.has_second_interrupt_controller());
    }

    #[test]
    fn a_request_on_the_second_controller_gets_its_interrupt_number() {
        let mut ports = ports_with_two_controllers();
        assert!(ports.has_second_interrupt_controller());

        ports.request_interrupt(8, true);

        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x70);
        // Both controllers have it in service: the second its line
        // 0, the first the line the second is behind.
        ports.write_u8(0xA0, 0x0B);
        assert_eq!(ports.read_u8(0xA0), 0x01);
        ports.write_u8(0x20, 0x0B);
        assert_eq!(ports.read_u8(0x20), 0x04);
    }

    #[test]
    fn the_second_controller_ranks_between_lines_1_and_3() {
        let mut ports = ports_with_two_controllers();

        ports.request_interrupt(3, true);
        ports.request_interrupt(15, true);
        ports.request_interrupt(1, true);

        assert_eq!(ports.acknowledge(), 0x09);
        ports.write_u8(0x20, 0x20);
        assert_eq!(ports.acknowledge(), 0x77);
        ports.write_u8(0xA0, 0x20);
        ports.write_u8(0x20, 0x20);
        assert_eq!(ports.acknowledge(), 0x0B);
    }

    #[test]
    fn both_controllers_have_to_be_told_an_interrupt_is_over() {
        let mut ports = ports_with_two_controllers();
        ports.request_interrupt(8, true);
        assert_eq!(ports.acknowledge(), 0x70);
        ports.request_interrupt(8, false);

        // Ended on the first only, the second still has line 8 in
        // service and will not deliver it again.
        ports.write_u8(0x20, 0x20);
        ports.request_interrupt(8, true);
        assert!(!ports.interrupt_pending());

        // Ended on the second as well, the request comes through.
        ports.write_u8(0xA0, 0x20);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x70);
    }

    #[test]
    fn a_second_request_waiting_on_the_second_controller_is_not_lost() {
        let mut ports = ports_with_two_controllers();
        ports.request_interrupt(9, true);
        ports.request_interrupt(12, true);

        assert_eq!(ports.acknowledge(), 0x71);
        ports.write_u8(0xA0, 0x20);
        ports.write_u8(0x20, 0x20);

        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x74);
    }

    #[test]
    fn masking_on_the_second_controller_holds_a_request_back() {
        let mut ports = ports_with_two_controllers();
        ports.write_u8(0xA1, 0x01);
        assert_eq!(ports.read_u8(0xA1), 0x01);

        ports.request_interrupt(8, true);
        assert!(!ports.interrupt_pending());

        ports.write_u8(0xA1, 0x00);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x70);
    }

    #[test]
    fn masking_line_2_holds_the_whole_second_controller_back() {
        let mut ports = ports_with_two_controllers();
        ports.write_u8(0x21, 0x04);

        ports.request_interrupt(8, true);
        assert!(!ports.interrupt_pending());

        ports.write_u8(0x21, 0x00);
        assert!(ports.interrupt_pending());
    }

    #[test]
    fn a_first_controller_set_up_on_its_own_sees_the_second_as_line_2() {
        // A program written for a PC XT sets the first controller up
        // the old way. To it the second controller is a device.
        let mut ports = ports_with_two_controllers();
        set_up_interrupt_controller(&mut ports);

        ports.request_interrupt(8, true);

        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x0A);
    }

    #[test]
    fn controllers_that_disagree_about_the_line_give_no_number() {
        let mut ports = ports_with_two_controllers();
        // The second is told it is on line 5.
        ports.write_u8(0xA0, 0x11);
        for value in [0x70, 0x05, 0x01, 0x00] {
            ports.write_u8(0xA1, value);
        }

        ports.request_interrupt(8, true);

        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), UNCONNECTED);
    }

    #[test]
    fn a_machine_with_no_clock_has_nothing_at_port_70h() {
        let mut ports = Ports::new();

        ports.write_u8(0x70, 0x0D);
        assert_eq!(ports.read_u8(0x71), UNCONNECTED);

        // And it cannot be given one without the rest of what an AT
        // has.
        let later = Rtc::new(DateTime::LATEST, 640, 0);
        assert_eq!(Ports::new().with_clock(later), Ports::new());
    }

    #[test]
    fn the_clock_is_at_ports_70h_and_71h() {
        let mut ports = Ports::new().at_class();

        // Status register D says the battery is good.
        ports.write_u8(0x70, 0x0D);
        assert_eq!(ports.read_u8(0x71), 0x80);
        // The year, until the machine is told otherwise, is 1980.
        ports.write_u8(0x70, 0x09);
        assert_eq!(ports.read_u8(0x71), 0x80);
        ports.write_u8(0x70, 0x32);
        assert_eq!(ports.read_u8(0x71), 0x19);
        // A byte of the memory keeps what is written to it.
        ports.write_u8(0x70, 0x3F);
        ports.write_u8(0x71, 0x5A);
        assert_eq!(ports.read_u8(0x71), 0x5A);
    }

    #[test]
    fn the_clock_moves_as_the_machine_runs() {
        let mut ports = Ports::new().at_class();
        ports.write_u8(0x70, 0x00);
        assert_eq!(ports.read_u8(0x71), 0x00);

        // Ten million cycles at 4.77 MHz are a little over two
        // seconds.
        ports.advance(10_000_000);

        assert_eq!(ports.read_u8(0x71), 0x02);
    }

    #[test]
    fn a_machine_can_be_given_a_clock_that_knows_the_time() {
        let now = DateTime {
            year: 1991,
            month: 6,
            day: 9,
            hour: 14,
            minute: 30,
            second: 22,
            hundredths: 0,
        };
        let mut ports = Ports::new().at_class().with_clock(Rtc::new(now, 640, 1024));

        ports.write_u8(0x70, 0x04);
        assert_eq!(ports.read_u8(0x71), 0x14);
        ports.write_u8(0x70, 0x18);
        assert_eq!(ports.read_u8(0x71), 0x04);
    }

    #[test]
    fn port_92h_works_the_gate() {
        let mut ports = Ports::new().at_class();
        assert_eq!(ports.line_20(), Some(false));

        ports.write_u8(0x0092, 0x02);
        assert_eq!(ports.line_20(), Some(true));
        assert_eq!(ports.read_u8(0x0092), 0x02);

        ports.write_u8(0x0092, 0x00);
        assert_eq!(ports.line_20(), Some(false));
    }

    #[test]
    fn the_keyboard_controller_works_the_gate() {
        let mut ports = Ports::new().at_class();

        // The way a program does it: wait until the controller is
        // not busy, send the command, wait, send the byte.
        assert_eq!(ports.read_u8(0x0064) & 0x02, 0x00);
        ports.write_u8(0x0064, 0xD1);
        assert_eq!(ports.read_u8(0x0064) & 0x02, 0x00);
        ports.write_u8(0x0060, 0xDF);
        assert_eq!(ports.line_20(), Some(true));

        ports.write_u8(0x0064, 0xD1);
        ports.write_u8(0x0060, 0xDD);
        assert_eq!(ports.line_20(), Some(false));
    }

    #[test]
    fn the_output_port_is_read_ahead_of_the_keyboard() {
        let mut ports = Ports::new().at_class();
        // Letting go of the keyboard's clock resets the keyboard,
        // and it answers AAh.
        ports.write_u8(0x0061, 0x40);
        ports.advance(4);
        assert_eq!(ports.read_u8(0x0060), 0xAA);

        ports.write_u8(0x0064, 0xD0);

        assert_eq!(ports.read_u8(0x0064) & 0x01, 0x01);
        assert_eq!(ports.read_u8(0x0060), 0x01);
        // Read once, it is out of the way of the keyboard's byte.
        assert_eq!(ports.read_u8(0x0064) & 0x01, 0x00);
        assert_eq!(ports.read_u8(0x0060), 0xAA);
    }

    #[test]
    fn the_bios_can_work_the_gate_directly() {
        let mut ports = Ports::new().at_class();

        assert!(ports.set_line_20(true));
        assert_eq!(ports.line_20(), Some(true));
        assert!(ports.set_line_20(false));
        assert_eq!(ports.line_20(), Some(false));
    }

    #[test]
    fn an_unconnected_port_reads_as_all_ones() {
        let mut ports = Ports::new();
        assert_eq!(ports.read_u8(0x0000), 0xFF);
        assert_eq!(ports.read_u8(0x03F8), 0xFF);
        assert_eq!(ports.read_u16(0xFFFF), 0xFFFF);
    }

    #[test]
    fn writing_to_an_unconnected_port_changes_nothing() {
        let mut ports = Ports::new();
        ports.write_u8(0x0080, 0x12);
        ports.write_u16(0x0080, 0x3456);

        assert_eq!(ports, Ports::new());
        assert_eq!(ports.read_u8(0x0080), 0xFF);
    }

    #[test]
    fn the_interrupt_controller_is_at_ports_20_and_21() {
        let mut ports = Ports::new();
        // Set the controller up, then mask every line but 1.
        ports.write_u8(0x20, 0x13);
        ports.write_u8(0x21, 0x08);
        ports.write_u8(0x21, 0x09);
        ports.write_u8(0x21, 0xFD);

        assert_eq!(ports.read_u8(0x21), 0xFD);
        // Nothing is waiting, so the request register reads as zero.
        assert_eq!(ports.read_u8(0x20), 0x00);
        // The ports on either side are still unconnected.
        assert_eq!(ports.read_u8(0x1F), 0xFF);
        assert_eq!(ports.read_u8(0x22), 0xFF);
    }

    #[test]
    fn the_interrupt_controller_drives_the_interrupt_line() {
        let mut ports = Ports::new();
        ports.write_u8(0x20, 0x13);
        ports.write_u8(0x21, 0x08);
        ports.write_u8(0x21, 0x09);
        assert!(!ports.interrupt_pending());

        ports.pic_mut().set_line(1, true);

        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x09);
        assert!(!ports.interrupt_pending());
    }

    /// Sets the interrupt controller up as a PC's BIOS does.
    fn set_up_interrupt_controller(ports: &mut Ports) {
        ports.write_u8(0x20, 0x13);
        ports.write_u8(0x21, 0x08);
        ports.write_u8(0x21, 0x09);
    }

    #[test]
    fn the_timer_is_at_ports_40_to_43() {
        let mut ports = Ports::new();
        // Counter 0 in mode 2 with a count of 1234h.
        ports.write_u8(0x43, 0x34);
        ports.write_u8(0x40, 0x34);
        ports.write_u8(0x40, 0x12);
        ports.advance(4);

        assert_eq!(ports.read_u8(0x40), 0x34);
        assert_eq!(ports.read_u8(0x40), 0x12);
        // Counter 2 has not been set up, and the control port and the
        // ports on either side give nothing.
        assert_eq!(ports.read_u8(0x42), 0x00);
        assert_eq!(ports.read_u8(0x43), 0xFF);
        assert_eq!(ports.read_u8(0x3F), 0xFF);
        assert_eq!(ports.read_u8(0x44), 0xFF);
    }

    #[test]
    fn the_timer_counts_one_pulse_for_every_four_cycles() {
        let mut ports = Ports::new();
        // Counter 0 in mode 0 with a count of 100.
        ports.write_u8(0x43, 0x10);
        ports.write_u8(0x40, 100);

        // Four cycles for the pulse that loads the count.
        ports.advance(4);
        assert_eq!(ports.read_u8(0x40), 100);

        // Cycles that do not make up a whole pulse are carried over.
        ports.advance(3);
        assert_eq!(ports.read_u8(0x40), 100);
        ports.advance(3);
        assert_eq!(ports.read_u8(0x40), 99);
        ports.advance(2);
        assert_eq!(ports.read_u8(0x40), 98);

        ports.advance(40);
        assert_eq!(ports.read_u8(0x40), 88);
    }

    #[test]
    fn the_timers_first_counter_raises_request_line_0() {
        let mut ports = Ports::new();
        set_up_interrupt_controller(&mut ports);
        // Counter 0 in mode 2 with a count of 3: low for one pulse in
        // three, and each return to high is a request.
        ports.write_u8(0x43, 0x14);
        ports.write_u8(0x40, 3);

        // The output starts high, and the first pulse passes that on.
        ports.advance(4);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x08);
        ports.write_u8(0x20, 0x20);
        assert!(!ports.interrupt_pending());

        // Two more pulses bring the output low, and the next brings it
        // back, even when all of that goes by in one call.
        ports.advance(12);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x08);
    }

    #[test]
    fn the_other_counters_raise_nothing() {
        let mut ports = Ports::new();
        set_up_interrupt_controller(&mut ports);
        // Counter 1 in mode 2 with a count of 3.
        ports.write_u8(0x43, 0x54);
        ports.write_u8(0x41, 3);

        ports.advance(400);

        assert!(!ports.interrupt_pending());
    }

    /// Clears the keyboard's byte the way a program does, by raising
    /// bit 7 of port 61h and lowering it again.
    fn clear_keyboard_byte(ports: &mut Ports) {
        ports.write_u8(0x61, 0xC0);
        ports.write_u8(0x61, 0x40);
    }

    /// Ports with the interrupt controller set up, the keyboard's clock
    /// released, and the AAh that the release makes the keyboard send
    /// already read and cleared.
    fn ports_with_keyboard() -> Ports {
        let mut ports = Ports::new();
        set_up_interrupt_controller(&mut ports);
        ports.write_u8(0x61, 0x40);
        ports.advance(1);
        clear_keyboard_byte(&mut ports);
        ports.acknowledge();
        ports.write_u8(0x20, 0x20);
        ports
    }

    #[test]
    fn the_peripheral_interface_is_at_ports_60_to_63() {
        let mut ports = Ports::new();
        ports.write_u8(0x61, 0x0C);

        assert_eq!(ports.read_u8(0x60), 0x00);
        assert_eq!(ports.read_u8(0x61), 0x0C);
        assert_eq!(ports.read_u8(0x62), 0x00);
        assert_eq!(ports.read_u8(0x63), 0xFF);
        // The ports on either side are still unconnected.
        assert_eq!(ports.read_u8(0x5F), 0xFF);
        assert_eq!(ports.read_u8(0x64), 0xFF);
    }

    #[test]
    fn releasing_the_keyboards_clock_resets_the_keyboard() {
        let mut ports = Ports::new();
        set_up_interrupt_controller(&mut ports);
        // A key pressed before the reset is forgotten by it.
        ports.key_event(0x1E, true);

        ports.write_u8(0x61, 0x40);
        ports.advance(1);

        assert_eq!(ports.read_u8(0x60), 0xAA);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x09);

        clear_keyboard_byte(&mut ports);
        ports.advance(1);
        assert_eq!(ports.read_u8(0x60), 0x00);
    }

    #[test]
    fn a_key_press_reads_on_port_60_and_raises_request_line_1() {
        let mut ports = ports_with_keyboard();
        ports.key_event(0x1E, true);
        // Nothing crosses the cable until time passes.
        assert_eq!(ports.read_u8(0x60), 0x00);
        assert!(!ports.interrupt_pending());

        ports.advance(1);

        assert_eq!(ports.read_u8(0x60), 0x1E);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x09);
    }

    #[test]
    fn the_next_byte_waits_until_the_first_is_cleared() {
        let mut ports = ports_with_keyboard();
        ports.key_event(0x1E, true);
        ports.key_event(0x1E, false);

        ports.advance(100);
        assert_eq!(ports.read_u8(0x60), 0x1E);
        assert_eq!(ports.acknowledge(), 0x09);
        ports.write_u8(0x20, 0x20);

        // Clearing the byte drops the request at once.
        ports.write_u8(0x61, 0xC0);
        assert_eq!(ports.read_u8(0x60), 0x00);
        ports.advance(100);
        assert!(!ports.interrupt_pending());

        // With the clear line let go, the second byte comes across and
        // makes a request of its own.
        ports.write_u8(0x61, 0x40);
        ports.advance(1);
        assert_eq!(ports.read_u8(0x60), 0x9E);
        assert!(ports.interrupt_pending());
        assert_eq!(ports.acknowledge(), 0x09);
    }

    #[test]
    fn a_held_clock_keeps_the_keyboard_from_sending() {
        let mut ports = Ports::new();
        set_up_interrupt_controller(&mut ports);
        ports.key_event(0x1E, true);

        ports.advance(100);

        assert_eq!(ports.read_u8(0x60), 0x00);
        assert!(!ports.interrupt_pending());
    }

    #[test]
    fn port_61_bit_0_gates_the_timers_third_counter() {
        let mut ports = Ports::new();
        // Counter 2 in mode 0 with a count of 100. The gate starts low,
        // so after the count is loaded it does not move.
        ports.write_u8(0x43, 0x90);
        ports.write_u8(0x42, 100);
        ports.advance(40);
        assert_eq!(ports.read_u8(0x42), 100);

        ports.write_u8(0x61, 0x01);
        ports.advance(40);
        assert_eq!(ports.read_u8(0x42), 90);

        ports.write_u8(0x61, 0x00);
        ports.advance(40);
        assert_eq!(ports.read_u8(0x42), 90);
    }

    #[test]
    fn port_62_bit_5_follows_the_timers_third_counter() {
        let mut ports = Ports::new();
        // Counter 2 in mode 0 with a count of 5: the output is low while
        // it counts and high once it has run out.
        ports.write_u8(0x43, 0x90);
        ports.write_u8(0x42, 5);
        ports.write_u8(0x61, 0x01);

        ports.advance(8);
        assert_eq!(ports.read_u8(0x62) & 0x20, 0x00);

        ports.advance(40);
        assert_eq!(ports.read_u8(0x62) & 0x20, 0x20);
    }

    #[test]
    fn the_video_adapter_is_at_ports_3c0_to_3da() {
        let mut ports = Ports::new();
        // Put the CRT controller at its color address, then set the
        // cursor's place with a word write: the register number and its
        // value in one go.
        ports.write_u8(0x3C2, 0x01);
        ports.write_u16(0x3D4, 0x340F);

        assert_eq!(ports.read_u8(0x3CC), 0x01);
        assert_eq!(ports.read_u8(0x3D4), 0x0F);
        assert_eq!(ports.read_u8(0x3D5), 0x34);
        // The ports on either side are still unconnected.
        assert_eq!(ports.read_u8(0x3AF), 0xFF);
        assert_eq!(ports.read_u8(0x3E0), 0xFF);
    }

    #[test]
    fn time_passing_moves_the_video_adapter_through_its_frame() {
        let mut ports = Ports::new();
        ports.write_u8(0x3C2, 0x01);
        // The beam starts out drawing the first line.
        assert_eq!(ports.read_u8(0x3DA), 0x00);

        // A line takes a little under 152 cycles, and the last fifth of
        // it is off the edge of the screen.
        ports.advance(140);
        assert_eq!(ports.read_u8(0x3DA), 0x01);

        ports.advance(12);
        assert_eq!(ports.read_u8(0x3DA), 0x00);
    }

    #[test]
    fn a_word_read_is_two_byte_reads_low_byte_first() {
        let mut bus = EchoBus::default();

        assert_eq!(bus.read_u16(0x0310), 0x1110);
        assert_eq!(bus.reads, [0x0310, 0x0311]);
    }

    #[test]
    fn a_word_write_is_two_byte_writes_low_byte_first() {
        let mut bus = EchoBus::default();

        bus.write_u16(0x0310, 0xABCD);
        assert_eq!(bus.writes, [(0x0310, 0xCD), (0x0311, 0xAB)]);
    }

    #[test]
    fn a_word_at_the_last_port_wraps_to_the_first() {
        let mut bus = EchoBus::default();

        assert_eq!(bus.read_u16(0xFFFF), 0x00FF);
        bus.write_u16(0xFFFF, 0x1234);

        assert_eq!(bus.reads, [0xFFFF, 0x0000]);
        assert_eq!(bus.writes, [(0xFFFF, 0x34), (0x0000, 0x12)]);
    }
}
