//! I/O ports.
//!
//! Besides memory, the processor has a second, smaller address space of
//! 65,536 ports, reached only by the `IN` and `OUT` instructions. On a PC
//! this is where the hardware lives: the interrupt controller, the timer,
//! the keyboard, the video card's registers. This follows the description
//! of the I/O space in Intel's iAPX 86/88, 186/188 User's Manual.
//!
//! Where each device sits among the ports follows the I/O address map in
//! IBM's Technical Reference for the Personal Computer.

use crate::pic::Pic;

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

/// The ports of one machine, and the devices behind them.
///
/// So far there is one device, the interrupt controller. Every other
/// port is unconnected: reads give [`UNCONNECTED`] and writes go nowhere.
/// Devices will be added here as they are built.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ports {
    pic: Pic,
}

impl Ports {
    /// Creates the ports of a machine as it is at power-on.
    pub fn new() -> Self {
        Self::default()
    }

    /// The interrupt controller, for a test to raise a request line on.
    /// Devices will do that once there are some.
    #[cfg(test)]
    pub(crate) fn pic_mut(&mut self) -> &mut Pic {
        &mut self.pic
    }
}

impl IoBus for Ports {
    fn read_u8(&mut self, port: u16) -> u8 {
        match port {
            PIC_BASE..=0x0021 => self.pic.read((port - PIC_BASE) as u8),
            _ => UNCONNECTED,
        }
    }

    fn write_u8(&mut self, port: u16, value: u8) {
        if let PIC_BASE..=0x0021 = port {
            self.pic.write((port - PIC_BASE) as u8, value);
        }
    }
}

/// The interrupt controller's output is the processor's input.
impl InterruptLine for Ports {
    fn interrupt_pending(&self) -> bool {
        self.pic.interrupt_pending()
    }

    fn acknowledge(&mut self) -> u8 {
        self.pic.acknowledge()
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
    fn an_unconnected_port_reads_as_all_ones() {
        let mut ports = Ports::new();
        assert_eq!(ports.read_u8(0x0000), 0xFF);
        assert_eq!(ports.read_u8(0x03F8), 0xFF);
        assert_eq!(ports.read_u16(0xFFFF), 0xFFFF);
    }

    #[test]
    fn writing_to_an_unconnected_port_changes_nothing() {
        let mut ports = Ports::new();
        ports.write_u8(0x0060, 0x12);
        ports.write_u16(0x0060, 0x3456);

        assert_eq!(ports, Ports::new());
        assert_eq!(ports.read_u8(0x0060), 0xFF);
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
