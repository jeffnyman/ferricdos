//! The 8259A programmable interrupt controller.
//!
//! The processor has a single input for interrupt requests, and a PC has
//! many devices that want to make them. The 8259A sits in between. Each
//! device gets one of its eight request lines. The controller picks the
//! most urgent request that the program has not masked, signals the
//! processor, and when the processor acknowledges, tells it which
//! interrupt routine to run.
//!
//! This follows Intel's 8259A datasheet: the interrupt sequence, the
//! initialization command words (ICW1 to ICW4), and the operation command
//! words (OCW1 to OCW3).
//!
//! Eight lines ran out quickly, and the chip was built to be extended:
//! up to eight more controllers can each take the place of one device,
//! with their outputs wired to the first one's request lines. The PC AT
//! has one such second controller, on line 2. When the processor
//! acknowledges a request that came through it, the first controller
//! names the line on three wires the two chips share, and the second
//! one answers with the interrupt number. The datasheet calls this
//! cascading. Each chip is told how it is wired in by ICW3: the first
//! gets a bit for every line with a controller behind it, and the
//! second gets the number of the line it is on. The wiring itself is
//! not in the chip, so what is here are the pieces, and the
//! [ports](crate::io) put them together.
//!
//! Some of the chip is left out for now: special mask mode, the poll
//! command, level-triggered mode, and special fully nested mode. A
//! program can write the bits that ask for them, and nothing happens.

/// How far the program has got in setting the controller up.
///
/// Setup is a fixed sequence of two to four bytes. The first goes to the
/// command port and the rest to the data port, and the first one says
/// which of the others to expect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitState {
    /// Nothing has been written since power-on. The datasheet does not
    /// say what the chip does in this state. Here it delivers nothing.
    Uninitialized,
    /// ICW1 has arrived. ICW2 is next.
    AwaitingIcw2,
    /// ICW3 is next.
    AwaitingIcw3,
    /// ICW4 is next.
    AwaitingIcw4,
    /// Setup is complete and the controller is at work.
    Ready,
}

/// One 8259A interrupt controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pic {
    /// The interrupt request register: one bit per line with a request
    /// waiting to be acknowledged.
    irr: u8,
    /// The in-service register: one bit per line whose routine has been
    /// started and has not yet said it is finished.
    isr: u8,
    /// The interrupt mask register: one bit per line the program has
    /// told the controller to ignore.
    imr: u8,
    /// The level each request line is at, which is what lets a rising
    /// edge be told apart from a line that was already high.
    lines: u8,
    /// The top five bits of the interrupt numbers this controller hands
    /// out. The line number supplies the bottom three.
    vector_base: u8,
    init: InitState,
    /// Whether ICW1 said there is no second controller, and so no ICW3.
    single: bool,
    /// What ICW3 said. To a controller the processor listens to, it
    /// is a bit for every line that has another controller behind it.
    /// To one behind such a line, the low three bits are the line's
    /// number.
    cascade: u8,
    /// Whether ICW1 said an ICW4 will follow.
    needs_icw4: bool,
    /// Whether a request counts as finished the moment it is
    /// acknowledged, with no end-of-interrupt command needed.
    auto_eoi: bool,
    /// Whether, in that mode, acknowledging a request also moves it to
    /// the bottom of the priority order.
    rotate_on_auto_eoi: bool,
    /// The line with the lowest priority. The one after it has the
    /// highest, and the rest follow in order, wrapping from 7 to 0.
    lowest_priority: u8,
    /// Whether reading the command port gives the in-service register.
    /// Otherwise it gives the request register.
    read_isr: bool,
}

/// The number of request lines.
const LINES: u8 = 8;

/// The line whose interrupt number the controller gives when it is asked
/// to acknowledge and finds no request to hand over.
const SPURIOUS_LINE: u8 = 7;

impl Default for Pic {
    fn default() -> Self {
        Self::new()
    }
}

impl Pic {
    /// Creates a controller as it is at power-on, before any setup.
    pub fn new() -> Self {
        Self {
            irr: 0,
            isr: 0,
            imr: 0,
            lines: 0,
            vector_base: 0,
            init: InitState::Uninitialized,
            single: true,
            cascade: 0,
            needs_icw4: false,
            auto_eoi: false,
            rotate_on_auto_eoi: false,
            lowest_priority: LINES - 1,
            read_isr: false,
        }
    }

    /// Sets the level of a request line, as the device wired to it would.
    ///
    /// A request is made by the line going from low to high. The device
    /// is expected to hold it high until the request is acknowledged, and
    /// if the line drops before then, the request is withdrawn.
    ///
    /// Only the low three bits of `line` are used.
    pub fn set_line(&mut self, line: u8, high: bool) {
        let bit = 1 << (line % LINES);
        let was_high = self.lines & bit != 0;

        if high {
            self.lines |= bit;
            if !was_high {
                self.irr |= bit;
            }
        } else {
            self.lines &= !bit;
            self.irr &= !bit;
        }
    }

    /// Whether the controller is signaling the processor: the state of
    /// its INT output.
    pub fn interrupt_pending(&self) -> bool {
        self.deliverable().is_some()
    }

    /// Answers the processor's acknowledge with an interrupt number.
    ///
    /// The request being delivered moves from waiting to in service. In
    /// automatic end-of-interrupt mode it is finished there and then.
    ///
    /// If there is no request to deliver, which happens when a device
    /// drops its line after the processor has been signaled, the
    /// controller answers with the number for line 7 and marks nothing as
    /// in service.
    pub fn acknowledge(&mut self) -> u8 {
        match self.acknowledge_line() {
            Some(line) => self.vector(line),
            None => self.vector(SPURIOUS_LINE),
        }
    }

    /// Takes the processor's acknowledge as
    /// [`acknowledge`](Self::acknowledge) does, and returns the line
    /// whose request was delivered, or `None` if there was none to
    /// deliver.
    ///
    /// This is for a machine with a second controller, which has to
    /// look at the line before it knows which chip gives the
    /// interrupt number.
    pub fn acknowledge_line(&mut self) -> Option<u8> {
        let line = self.deliverable()?;

        let bit = 1 << line;
        self.irr &= !bit;
        if self.auto_eoi {
            if self.rotate_on_auto_eoi {
                self.lowest_priority = line;
            }
        } else {
            self.isr |= bit;
        }

        Some(line)
    }

    /// The interrupt number this controller gives for a line.
    pub fn vector(&self, line: u8) -> u8 {
        self.vector_base | (line % LINES)
    }

    /// Whether this controller was told that one of its lines has a
    /// second controller behind it. When a request on such a line is
    /// acknowledged, the interrupt number comes from the other chip.
    pub fn has_controller_on(&self, line: u8) -> bool {
        !self.single && self.cascade & (1 << (line % LINES)) != 0
    }

    /// Whether this controller was told that it sits behind a line of
    /// another one, and that this is the line. It answers an
    /// acknowledge only when the first controller names its line.
    pub fn answers_on(&self, line: u8) -> bool {
        !self.single && self.cascade & 0x07 == line
    }

    /// Reads one of the controller's two ports.
    ///
    /// Offset 0 is the command port, which gives the request register or
    /// the in-service register, whichever the program last asked for.
    /// Offset 1 is the data port, which gives the mask register.
    pub fn read(&mut self, offset: u8) -> u8 {
        if offset & 1 == 0 {
            if self.read_isr { self.isr } else { self.irr }
        } else {
            self.imr
        }
    }

    /// Writes one of the controller's two ports.
    ///
    /// What a byte means depends on the port, on a couple of marker bits
    /// in the byte itself, and on whether setup is under way.
    pub fn write(&mut self, offset: u8, value: u8) {
        if offset & 1 == 0 {
            if value & 0x10 != 0 {
                self.write_icw1(value);
            } else if value & 0x08 == 0 {
                self.write_ocw2(value);
            } else {
                self.write_ocw3(value);
            }
            return;
        }

        match self.init {
            // ICW2 gives the top five bits of the interrupt numbers.
            InitState::AwaitingIcw2 => {
                self.vector_base = value & 0xF8;
                self.init = if !self.single {
                    InitState::AwaitingIcw3
                } else if self.needs_icw4 {
                    InitState::AwaitingIcw4
                } else {
                    InitState::Ready
                };
            }
            // ICW3 describes how a second controller is wired in.
            InitState::AwaitingIcw3 => {
                self.cascade = value;
                self.init = if self.needs_icw4 {
                    InitState::AwaitingIcw4
                } else {
                    InitState::Ready
                };
            }
            // ICW4. Bit 1 chooses automatic end-of-interrupt.
            InitState::AwaitingIcw4 => {
                self.auto_eoi = value & 0x02 != 0;
                self.init = InitState::Ready;
            }
            // Outside of setup, the data port is OCW1: the mask.
            InitState::Uninitialized | InitState::Ready => self.imr = value,
        }
    }

    /// ICW1 starts setup over, whatever the controller was doing.
    ///
    /// The datasheet lists what this resets: the edge detection, so that
    /// a request needs a fresh rising edge; the mask; the priority order;
    /// and which register a read gives. Everything ICW4 chooses is
    /// cleared too, in case no ICW4 follows. The in-service register is
    /// not on the list, and is left alone here.
    fn write_icw1(&mut self, value: u8) {
        self.needs_icw4 = value & 0x01 != 0;
        self.single = value & 0x02 != 0;
        self.cascade = 0;

        self.irr = 0;
        self.imr = 0;
        self.lowest_priority = LINES - 1;
        self.read_isr = false;
        self.auto_eoi = false;
        self.rotate_on_auto_eoi = false;

        self.init = InitState::AwaitingIcw2;
    }

    /// OCW2 ends interrupts and changes the priority order.
    ///
    /// The top three bits pick the command and the bottom three name a
    /// line, for the commands that need one.
    fn write_ocw2(&mut self, value: u8) {
        let line = value & 0x07;

        match value >> 5 {
            // Nonspecific end of interrupt: the routine that is finished
            // is taken to be the most urgent one in service.
            0b001 => {
                self.end_highest_in_service();
            }
            // Specific end of interrupt: the program names the line.
            0b011 => self.isr &= !(1 << line),
            // The same two, after which the line that just finished
            // drops to the bottom of the priority order. Taking turns
            // like this suits devices that are all equally urgent.
            0b101 => {
                if let Some(ended) = self.end_highest_in_service() {
                    self.lowest_priority = ended;
                }
            }
            0b111 => {
                self.isr &= !(1 << line);
                self.lowest_priority = line;
            }
            // Turn rotation in automatic end-of-interrupt mode on or off.
            0b100 => self.rotate_on_auto_eoi = true,
            0b000 => self.rotate_on_auto_eoi = false,
            // Put a named line at the bottom of the priority order.
            0b110 => self.lowest_priority = line,
            // The remaining pattern is defined to do nothing.
            _ => {}
        }
    }

    /// OCW3 chooses which register a read of the command port gives.
    ///
    /// Bit 1 says whether the choice is being made at all, and bit 0 is
    /// the choice. The other bits ask for the poll command and special
    /// mask mode, which are not implemented.
    fn write_ocw3(&mut self, value: u8) {
        if value & 0x02 != 0 {
            self.read_isr = value & 0x01 != 0;
        }
    }

    /// Clears the most urgent bit in the in-service register and returns
    /// its line, if any bit is set.
    fn end_highest_in_service(&mut self) -> Option<u8> {
        let line = self.most_urgent(self.isr)?;
        self.isr &= !(1 << line);
        Some(line)
    }

    /// The line whose request the controller would deliver right now.
    ///
    /// That is the most urgent line with a request waiting that is not
    /// masked, provided nothing as urgent or more so is already in
    /// service. A routine can only be interrupted by something that
    /// outranks it.
    fn deliverable(&self) -> Option<u8> {
        if self.init != InitState::Ready {
            return None;
        }

        let line = self.most_urgent(self.irr & !self.imr)?;
        match self.most_urgent(self.isr) {
            Some(in_service) if self.rank(in_service) <= self.rank(line) => None,
            _ => Some(line),
        }
    }

    /// The most urgent line among those with their bit set, if any.
    fn most_urgent(&self, bits: u8) -> Option<u8> {
        (0..LINES)
            .filter(|line| bits & (1 << line) != 0)
            .min_by_key(|&line| self.rank(line))
    }

    /// Where a line stands in the priority order: 0 is the most urgent
    /// and 7 the least.
    fn rank(&self, line: u8) -> u8 {
        line.wrapping_sub(self.lowest_priority).wrapping_sub(1) % LINES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMAND: u8 = 0;
    const DATA: u8 = 1;

    /// A controller set up the way the PC's BIOS does it: one controller,
    /// edge triggered, interrupt numbers from 08h.
    fn ready() -> Pic {
        let mut pic = Pic::new();
        pic.write(COMMAND, 0x13);
        pic.write(DATA, 0x08);
        pic.write(DATA, 0x09);
        pic
    }

    /// Makes a request on a line: a rising edge that stays high.
    fn request(pic: &mut Pic, line: u8) {
        pic.set_line(line, false);
        pic.set_line(line, true);
    }

    #[test]
    fn nothing_is_delivered_before_setup() {
        let mut pic = Pic::new();
        request(&mut pic, 0);

        assert!(!pic.interrupt_pending());
    }

    #[test]
    fn nothing_is_delivered_partway_through_setup() {
        let mut pic = Pic::new();
        pic.write(COMMAND, 0x13);
        request(&mut pic, 0);
        assert!(!pic.interrupt_pending());

        pic.write(DATA, 0x08);
        assert!(!pic.interrupt_pending());

        pic.write(DATA, 0x09);
        assert!(pic.interrupt_pending());
    }

    #[test]
    fn setup_without_icw4_is_complete_after_two_bytes() {
        let mut pic = Pic::new();
        pic.write(COMMAND, 0x12);
        pic.write(DATA, 0x08);
        request(&mut pic, 1);

        assert!(pic.interrupt_pending());
        // The next byte to the data port is a mask, not more setup.
        pic.write(DATA, 0x02);
        assert!(!pic.interrupt_pending());
    }

    #[test]
    fn setup_for_a_cascade_takes_an_icw3() {
        let mut pic = Pic::new();
        // ICW1 with the single bit clear.
        pic.write(COMMAND, 0x11);
        pic.write(DATA, 0x08);
        pic.write(DATA, 0x04);
        request(&mut pic, 0);
        assert!(!pic.interrupt_pending());

        pic.write(DATA, 0x01);
        assert!(pic.interrupt_pending());
    }

    /// A controller set up as the first of an AT's two: interrupts
    /// from 08h, a second controller behind line 2.
    fn first_of_two() -> Pic {
        let mut pic = Pic::new();
        pic.write(0, 0x11);
        pic.write(1, 0x08);
        pic.write(1, 0x04);
        pic.write(1, 0x01);
        pic
    }

    #[test]
    fn icw3_tells_the_first_controller_which_lines_lead_to_another() {
        let pic = first_of_two();

        assert!(pic.has_controller_on(2));
        assert!(!pic.has_controller_on(1));
        assert!(!pic.has_controller_on(3));
    }

    #[test]
    fn icw3_tells_the_second_controller_which_line_it_is_on() {
        let mut pic = Pic::new();
        pic.write(0, 0x11);
        pic.write(1, 0x70);
        pic.write(1, 0x02);
        pic.write(1, 0x01);

        assert!(pic.answers_on(2));
        assert!(!pic.answers_on(4));
        assert_eq!(pic.vector(0), 0x70);
        assert_eq!(pic.vector(7), 0x77);
    }

    #[test]
    fn a_controller_set_up_on_its_own_has_no_other() {
        let pic = ready();

        assert!(!pic.has_controller_on(2));
        assert!(!pic.answers_on(0));
    }

    #[test]
    fn setting_up_again_on_its_own_forgets_the_other_controller() {
        let mut pic = first_of_two();

        pic.write(0, 0x13);
        pic.write(1, 0x08);
        pic.write(1, 0x09);

        assert!(!pic.has_controller_on(2));
    }

    #[test]
    fn an_acknowledge_can_give_the_line_and_leave_the_number_for_later() {
        let mut pic = first_of_two();
        request(&mut pic, 2);

        assert_eq!(pic.acknowledge_line(), Some(2));
        // The line is in service all the same.
        pic.write(0, 0x0B);
        assert_eq!(pic.read(0), 0x04);
        // And with nothing waiting there is no line to give.
        assert_eq!(pic.acknowledge_line(), None);
    }

    #[test]
    fn a_request_is_acknowledged_with_its_interrupt_number() {
        let mut pic = ready();
        request(&mut pic, 3);

        assert!(pic.interrupt_pending());
        assert_eq!(pic.acknowledge(), 0x0B);
        // It is now in service, and no longer waiting.
        assert!(!pic.interrupt_pending());
        assert_eq!(pic.read(COMMAND), 0x00);
    }

    #[test]
    fn the_low_three_bits_of_icw2_are_ignored() {
        let mut pic = Pic::new();
        pic.write(COMMAND, 0x13);
        pic.write(DATA, 0x77);
        pic.write(DATA, 0x09);
        request(&mut pic, 2);

        assert_eq!(pic.acknowledge(), 0x72);
    }

    #[test]
    fn the_lowest_numbered_line_goes_first() {
        let mut pic = ready();
        request(&mut pic, 5);
        request(&mut pic, 1);
        request(&mut pic, 4);

        assert_eq!(pic.acknowledge(), 0x09);
    }

    #[test]
    fn a_request_must_outrank_what_is_in_service() {
        let mut pic = ready();
        request(&mut pic, 3);
        pic.acknowledge();

        // Less urgent, and equally urgent, have to wait.
        request(&mut pic, 5);
        request(&mut pic, 3);
        assert!(!pic.interrupt_pending());

        // More urgent gets through.
        request(&mut pic, 1);
        assert!(pic.interrupt_pending());
        assert_eq!(pic.acknowledge(), 0x09);
    }

    #[test]
    fn a_nonspecific_end_of_interrupt_finishes_the_most_urgent_routine() {
        let mut pic = ready();
        request(&mut pic, 3);
        pic.acknowledge();
        request(&mut pic, 1);
        pic.acknowledge();
        request(&mut pic, 2);
        assert!(!pic.interrupt_pending());

        // Ends line 1, which lets line 2 in ahead of line 3.
        pic.write(COMMAND, 0x20);
        assert_eq!(pic.acknowledge(), 0x0A);

        pic.write(COMMAND, 0x20);
        pic.write(COMMAND, 0x20);
        pic.write(COMMAND, 0x0B);
        assert_eq!(pic.read(COMMAND), 0x00);
    }

    #[test]
    fn a_specific_end_of_interrupt_finishes_the_line_it_names() {
        let mut pic = ready();
        request(&mut pic, 3);
        pic.acknowledge();
        request(&mut pic, 1);
        pic.acknowledge();

        // End line 3 while line 1 is still in service.
        pic.write(COMMAND, 0x63);
        pic.write(COMMAND, 0x0B);
        assert_eq!(pic.read(COMMAND), 0x02);
    }

    #[test]
    fn a_masked_line_is_not_delivered_until_it_is_unmasked() {
        let mut pic = ready();
        pic.write(DATA, 0x08);
        request(&mut pic, 3);
        assert!(!pic.interrupt_pending());

        // The request was remembered all the same.
        assert_eq!(pic.read(COMMAND), 0x08);

        pic.write(DATA, 0x00);
        assert!(pic.interrupt_pending());
        assert_eq!(pic.acknowledge(), 0x0B);
    }

    #[test]
    fn a_masked_line_does_not_hide_the_ones_below_it() {
        let mut pic = ready();
        pic.write(DATA, 0x01);
        request(&mut pic, 0);
        request(&mut pic, 6);

        assert_eq!(pic.acknowledge(), 0x0E);
    }

    #[test]
    fn the_data_port_reads_back_the_mask() {
        let mut pic = ready();
        pic.write(DATA, 0xA5);

        assert_eq!(pic.read(DATA), 0xA5);
    }

    #[test]
    fn the_command_port_reads_whichever_register_was_asked_for() {
        let mut pic = ready();
        request(&mut pic, 2);
        pic.acknowledge();
        request(&mut pic, 6);

        // The request register is the default.
        assert_eq!(pic.read(COMMAND), 0x40);

        pic.write(COMMAND, 0x0B);
        assert_eq!(pic.read(COMMAND), 0x04);
        // The choice sticks until it is changed.
        assert_eq!(pic.read(COMMAND), 0x04);

        pic.write(COMMAND, 0x0A);
        assert_eq!(pic.read(COMMAND), 0x40);

        // An OCW3 that does not ask to choose leaves the choice alone.
        pic.write(COMMAND, 0x0B);
        pic.write(COMMAND, 0x08);
        assert_eq!(pic.read(COMMAND), 0x04);
    }

    #[test]
    fn a_line_held_high_makes_only_one_request() {
        let mut pic = ready();
        request(&mut pic, 4);
        pic.acknowledge();
        pic.write(COMMAND, 0x20);

        // Still high, but there has been no new edge.
        pic.set_line(4, true);
        assert!(!pic.interrupt_pending());

        pic.set_line(4, false);
        pic.set_line(4, true);
        assert!(pic.interrupt_pending());
    }

    #[test]
    fn a_line_that_drops_before_the_acknowledge_withdraws_its_request() {
        let mut pic = ready();
        request(&mut pic, 4);
        pic.set_line(4, false);

        assert!(!pic.interrupt_pending());
        assert_eq!(pic.read(COMMAND), 0x00);
    }

    #[test]
    fn an_acknowledge_with_nothing_to_deliver_answers_for_line_7() {
        let mut pic = ready();

        assert_eq!(pic.acknowledge(), 0x0F);
        // Nothing was put in service, so no end of interrupt is owed.
        pic.write(COMMAND, 0x0B);
        assert_eq!(pic.read(COMMAND), 0x00);
    }

    #[test]
    fn automatic_end_of_interrupt_leaves_nothing_in_service() {
        let mut pic = Pic::new();
        pic.write(COMMAND, 0x13);
        pic.write(DATA, 0x08);
        // ICW4 with the automatic end-of-interrupt bit.
        pic.write(DATA, 0x0B);
        request(&mut pic, 3);

        assert_eq!(pic.acknowledge(), 0x0B);
        pic.write(COMMAND, 0x0B);
        assert_eq!(pic.read(COMMAND), 0x00);

        // So a less urgent request does not have to wait for anything.
        request(&mut pic, 5);
        assert!(pic.interrupt_pending());
    }

    #[test]
    fn rotation_in_automatic_mode_sends_each_line_to_the_back() {
        let mut pic = Pic::new();
        pic.write(COMMAND, 0x13);
        pic.write(DATA, 0x08);
        pic.write(DATA, 0x0B);
        pic.write(COMMAND, 0x80);

        request(&mut pic, 2);
        assert_eq!(pic.acknowledge(), 0x0A);

        // Line 2 is now last, so line 3 is first, ahead of line 0.
        request(&mut pic, 0);
        request(&mut pic, 3);
        request(&mut pic, 2);
        assert_eq!(pic.acknowledge(), 0x0B);

        // Turned off again, the order stays where it is.
        pic.write(COMMAND, 0x00);
        assert_eq!(pic.acknowledge(), 0x08);
        request(&mut pic, 4);
        assert_eq!(pic.acknowledge(), 0x0C);
    }

    #[test]
    fn rotating_on_a_nonspecific_end_sends_the_finished_line_to_the_back() {
        let mut pic = ready();
        request(&mut pic, 0);
        pic.acknowledge();
        pic.write(COMMAND, 0xA0);

        // Line 0 is now last, so line 1 is first.
        request(&mut pic, 0);
        request(&mut pic, 7);
        assert_eq!(pic.acknowledge(), 0x0F);
    }

    #[test]
    fn rotating_on_a_specific_end_sends_the_named_line_to_the_back() {
        let mut pic = ready();
        request(&mut pic, 4);
        pic.acknowledge();
        pic.write(COMMAND, 0xE4);

        pic.write(COMMAND, 0x0B);
        assert_eq!(pic.read(COMMAND), 0x00);

        // Line 5 is now first.
        request(&mut pic, 0);
        request(&mut pic, 5);
        assert_eq!(pic.acknowledge(), 0x0D);
    }

    #[test]
    fn the_priority_order_can_be_set_outright() {
        let mut pic = ready();
        // Make line 2 the least urgent, so line 3 is the most.
        pic.write(COMMAND, 0xC2);
        request(&mut pic, 2);
        request(&mut pic, 3);
        request(&mut pic, 0);

        assert_eq!(pic.acknowledge(), 0x0B);
        pic.write(COMMAND, 0x20);
        assert_eq!(pic.acknowledge(), 0x08);
        pic.write(COMMAND, 0x20);
        assert_eq!(pic.acknowledge(), 0x0A);
    }

    #[test]
    fn the_undefined_ocw2_pattern_does_nothing() {
        let mut pic = ready();
        request(&mut pic, 3);
        pic.acknowledge();
        let before = pic.clone();

        pic.write(COMMAND, 0x43);

        assert_eq!(pic, before);
    }

    #[test]
    fn starting_setup_again_clears_the_mask_and_waiting_requests() {
        let mut pic = ready();
        pic.write(DATA, 0xFF);
        pic.write(COMMAND, 0xC2);
        pic.write(COMMAND, 0x0B);
        request(&mut pic, 5);

        pic.write(COMMAND, 0x13);
        pic.write(DATA, 0x08);
        pic.write(DATA, 0x09);

        assert_eq!(pic.read(DATA), 0x00);
        // Reads are back to the request register, which is empty.
        assert_eq!(pic.read(COMMAND), 0x00);
        assert!(!pic.interrupt_pending());

        // And the priority order is back to line 0 first.
        request(&mut pic, 2);
        request(&mut pic, 3);
        assert_eq!(pic.acknowledge(), 0x0A);
    }

    #[test]
    fn starting_setup_again_turns_off_automatic_end_of_interrupt() {
        let mut pic = Pic::new();
        pic.write(COMMAND, 0x13);
        pic.write(DATA, 0x08);
        pic.write(DATA, 0x0B);

        // This time with no ICW4 at all.
        pic.write(COMMAND, 0x12);
        pic.write(DATA, 0x08);
        request(&mut pic, 3);
        pic.acknowledge();

        pic.write(COMMAND, 0x0B);
        assert_eq!(pic.read(COMMAND), 0x08);
    }

    #[test]
    fn only_the_low_three_bits_of_a_line_number_count() {
        let mut pic = ready();
        pic.set_line(11, true);

        assert_eq!(pic.acknowledge(), 0x0B);
    }
}
