//! The 8254 programmable interval timer.
//!
//! The 8254 is three 16-bit counters in one chip. Each counts down pulses
//! from a clock input and drives an output pin, and a program chooses
//! what the output does as the count runs out: change once, pulse
//! regularly, or make a square wave. On a PC all three share a clock of
//! about 1.19 MHz. Counter 0 makes the regular interrupt that keeps the
//! time of day, counter 1 paces memory refresh, and counter 2 makes the
//! tone for the speaker.
//!
//! This follows Intel's 8254 datasheet: the control word, the read and
//! write procedures, the counter latch and read-back commands, and the
//! definitions of modes 0 to 5.
//!
//! One part of the chip is left out for now: counting in binary-coded
//! decimal. A program can ask for it, and the counter counts in binary
//! all the same.

/// What a counter's output does as it counts, chosen by the control word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Mode 0. The output is low while counting and goes high when the
    /// count runs out, where it stays.
    InterruptOnTerminalCount,
    /// Mode 1. A rising edge on the gate starts the count. The output is
    /// low from then until the count runs out.
    OneShot,
    /// Mode 2. The output goes low for one clock pulse every time the
    /// count runs out, and the count starts over.
    RateGenerator,
    /// Mode 3. The output is high for half the count and low for the
    /// other half, over and over.
    SquareWave,
    /// Mode 4. The output goes low for one clock pulse when the count
    /// runs out, once.
    SoftwareStrobe,
    /// Mode 5. The same, but a rising edge on the gate starts the count.
    HardwareStrobe,
}

impl Mode {
    /// The mode three bits of a control word name. Modes 2 and 3 ignore
    /// the top bit, so 6 and 7 are 2 and 3 again.
    fn from_bits(bits: u8) -> Self {
        match bits & 7 {
            0 => Self::InterruptOnTerminalCount,
            1 => Self::OneShot,
            2 | 6 => Self::RateGenerator,
            3 | 7 => Self::SquareWave,
            4 => Self::SoftwareStrobe,
            _ => Self::HardwareStrobe,
        }
    }

    /// Whether the count starts over by itself when it runs out.
    fn is_periodic(self) -> bool {
        matches!(self, Self::RateGenerator | Self::SquareWave)
    }

    /// Whether a rising edge on the gate is what starts the count.
    fn is_gate_triggered(self) -> bool {
        matches!(self, Self::OneShot | Self::HardwareStrobe)
    }
}

/// How a 16-bit count passes through the counter's 8-bit port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Only the low byte. The high byte is zero.
    LowByte,
    /// Only the high byte. The low byte is zero.
    HighByte,
    /// Two bytes, the low one first.
    LowThenHigh,
}

/// One of the three counters.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Counter {
    /// Whether a control word has been written. Until one has, the
    /// datasheet calls the counter's state undefined. Here it sits idle
    /// with its output low.
    programmed: bool,
    /// The low six bits of the control word, kept to be read back.
    control: u8,
    mode: Mode,
    access: Access,
    /// The count the program wrote, which the counter is loaded from.
    reload: u16,
    /// The counter itself. Zero stands for 65,536.
    value: u16,
    output: bool,
    gate: bool,
    /// Whether a count has been written since the control word.
    count_written: bool,
    /// Whether the count the program wrote has yet to reach the counter.
    null_count: bool,
    /// Whether the next clock pulse loads the counter instead of
    /// counting.
    load_pending: bool,
    /// Whether the counter has been loaded and is counting.
    counting: bool,
    /// Whether the count has run out since it was last loaded. The
    /// counter carries on down through zero afterward, and this keeps a
    /// second pass from changing the output again.
    expired: bool,
    /// Whether the output is in the middle of a one-pulse strobe.
    strobing: bool,
    /// In mode 3, whether the next pulse is the first since the counter
    /// was loaded, which is the one that absorbs an odd count.
    first_pulse: bool,
    /// Whether the next byte written is the high half of a two-byte
    /// count, and the low half that came before it.
    write_high_next: bool,
    low_byte: u8,
    /// Whether the next byte read is the high half of a two-byte count.
    read_high_next: bool,
    /// A count held still for reading, if the program asked for one.
    latched_count: Option<u16>,
    /// A status byte held for reading, if the program asked for one.
    latched_status: Option<u8>,
}

impl Counter {
    fn new(gate: bool) -> Self {
        Self {
            programmed: false,
            control: 0,
            mode: Mode::InterruptOnTerminalCount,
            access: Access::LowByte,
            reload: 0,
            value: 0,
            output: false,
            gate,
            count_written: false,
            null_count: false,
            load_pending: false,
            counting: false,
            expired: false,
            strobing: false,
            first_pulse: false,
            write_high_next: false,
            low_byte: 0,
            read_high_next: false,
            latched_count: None,
            latched_status: None,
        }
    }

    /// Takes a control word that sets the mode.
    ///
    /// The output goes to where the mode starts it, low for mode 0 and
    /// high for the rest, and the counter waits for a count.
    fn set_mode(&mut self, control: u8) {
        self.programmed = true;
        self.control = control & 0x3F;
        self.mode = Mode::from_bits(control >> 1);
        self.access = match (control >> 4) & 3 {
            1 => Access::LowByte,
            2 => Access::HighByte,
            _ => Access::LowThenHigh,
        };

        self.output = self.mode != Mode::InterruptOnTerminalCount;
        self.count_written = false;
        self.null_count = true;
        self.load_pending = false;
        self.counting = false;
        self.expired = false;
        self.strobing = false;
        self.write_high_next = false;
        self.read_high_next = false;
    }

    /// Takes a byte written to the counter's port.
    fn write(&mut self, value: u8) {
        if !self.programmed {
            return;
        }

        match self.access {
            Access::LowByte => self.set_count(u16::from(value)),
            Access::HighByte => self.set_count(u16::from(value) << 8),
            Access::LowThenHigh if !self.write_high_next => {
                self.low_byte = value;
                self.write_high_next = true;
                // In mode 0 the first byte stops the count, so that it
                // cannot run out while the program is halfway through
                // changing it.
                if self.mode == Mode::InterruptOnTerminalCount {
                    self.counting = false;
                    self.load_pending = false;
                    self.output = false;
                    self.expired = false;
                }
            }
            Access::LowThenHigh => {
                self.write_high_next = false;
                self.set_count(u16::from_le_bytes([self.low_byte, value]));
            }
        }
    }

    /// Takes a complete new count.
    ///
    /// When it reaches the counter depends on the mode. Modes 0 and 4
    /// start over with it on the next clock pulse. Modes 2 and 3 do that
    /// for their first count, but a later one waits for the current
    /// period to end. Modes 1 and 5 wait for the gate.
    fn set_count(&mut self, count: u16) {
        self.reload = count;
        self.null_count = true;

        match self.mode {
            Mode::InterruptOnTerminalCount => {
                self.output = false;
                self.expired = false;
                self.load_pending = true;
            }
            Mode::SoftwareStrobe => {
                self.expired = false;
                self.load_pending = true;
            }
            Mode::RateGenerator | Mode::SquareWave => {
                if !self.count_written {
                    self.load_pending = true;
                }
            }
            Mode::OneShot | Mode::HardwareStrobe => {}
        }
        self.count_written = true;
    }

    /// Returns the next byte read from the counter's port.
    ///
    /// A latched status byte comes out first, then the count: the
    /// latched one if there is one, and the moving counter if not.
    fn read(&mut self) -> u8 {
        if let Some(status) = self.latched_status.take() {
            return status;
        }

        let [low, high] = self.latched_count.unwrap_or(self.value).to_le_bytes();
        match self.access {
            Access::LowByte => {
                self.latched_count = None;
                low
            }
            Access::HighByte => {
                self.latched_count = None;
                high
            }
            Access::LowThenHigh if !self.read_high_next => {
                self.read_high_next = true;
                low
            }
            Access::LowThenHigh => {
                self.read_high_next = false;
                self.latched_count = None;
                high
            }
        }
    }

    /// Holds the count still for reading. A count already being held
    /// stays as it is until it has been read.
    fn latch_count(&mut self) {
        if self.latched_count.is_none() {
            self.latched_count = Some(self.value);
        }
    }

    /// Holds the status byte for reading: the output in bit 7, whether a
    /// written count is still waiting in bit 6, and the control word's
    /// low six bits below.
    fn latch_status(&mut self) {
        if self.latched_status.is_none() {
            let output = u8::from(self.output) << 7;
            let null_count = u8::from(self.null_count) << 6;
            self.latched_status = Some(output | null_count | self.control);
        }
    }

    /// Changes the level of the gate input.
    ///
    /// What the gate means depends on the mode. In modes 0 and 4 the
    /// counter only counts while it is high. In modes 1 and 5 a rising
    /// edge starts the count. In modes 2 and 3 it does both, and going
    /// low also sends the output high at once.
    fn set_gate(&mut self, high: bool) {
        let rising = high && !self.gate;
        let falling = !high && self.gate;
        self.gate = high;

        if !self.programmed {
            return;
        }
        if rising
            && self.count_written
            && (self.mode.is_gate_triggered() || self.mode.is_periodic())
        {
            self.load_pending = true;
        }
        if falling && self.mode.is_periodic() {
            self.output = true;
        }
    }

    /// Copies the written count into the counter.
    fn load(&mut self) {
        self.value = self.reload;
        self.null_count = false;
        self.load_pending = false;
        self.counting = true;
        self.first_pulse = true;
    }

    /// Counts down by one, and reports whether the count just ran out
    /// for the first time since it was loaded.
    fn count_down(&mut self) -> bool {
        self.value = self.value.wrapping_sub(1);
        let ran_out = self.value == 0 && !self.expired;
        if ran_out {
            self.expired = true;
        }
        ran_out
    }

    /// Advances the counter by one pulse of its clock input.
    fn pulse(&mut self) {
        if !self.programmed {
            return;
        }

        // A strobe lasts exactly one pulse.
        if self.strobing {
            self.strobing = false;
            self.output = true;
        }

        // A pulse that loads the counter does not also count.
        if self.load_pending {
            self.load();
            self.expired = false;
            if self.mode == Mode::OneShot {
                self.output = false;
            }
            return;
        }
        if !self.counting {
            return;
        }

        match self.mode {
            Mode::InterruptOnTerminalCount => {
                if self.gate && self.count_down() {
                    self.output = true;
                }
            }
            Mode::OneShot => {
                if self.count_down() {
                    self.output = true;
                }
            }
            // The output is low while the counter reads 1, and the pulse
            // after that starts the next period.
            Mode::RateGenerator => {
                if !self.gate {
                    return;
                }
                if self.value == 1 {
                    self.load();
                    self.output = true;
                } else {
                    self.value = self.value.wrapping_sub(1);
                    if self.value == 1 {
                        self.output = false;
                    }
                }
            }
            // The counter goes down by two each pulse, so that it runs
            // out in half the count, and each time it does the output
            // flips. An odd count cannot be halved, so the first pulse
            // of each half takes off one while the output is high and
            // three while it is low. That makes the high half one pulse
            // longer than the low one.
            Mode::SquareWave => {
                if !self.gate {
                    return;
                }
                let odd = self.value & 1 == 1;
                let step = match (self.first_pulse && odd, self.output) {
                    (true, true) => 1,
                    (true, false) => 3,
                    (false, _) => 2,
                };
                self.first_pulse = false;

                let remaining = if self.value == 0 {
                    0x1_0000
                } else {
                    u32::from(self.value)
                };
                if remaining <= step {
                    self.output = !self.output;
                    self.load();
                } else {
                    self.value = (remaining - step) as u16;
                }
            }
            Mode::SoftwareStrobe => {
                if self.gate && self.count_down() {
                    self.output = false;
                    self.strobing = true;
                }
            }
            Mode::HardwareStrobe => {
                if self.count_down() {
                    self.output = false;
                    self.strobing = true;
                }
            }
        }
    }
}

/// One 8254 timer chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pit {
    counters: [Counter; 3],
}

impl Default for Pit {
    fn default() -> Self {
        Self::new()
    }
}

impl Pit {
    /// Creates a timer as it is at power-on in a PC.
    ///
    /// No counter does anything until a program sets it up. The gates of
    /// counters 0 and 1 are wired high. The gate of counter 2 is under
    /// the program's control and starts low.
    pub fn new() -> Self {
        Self {
            counters: [Counter::new(true), Counter::new(true), Counter::new(false)],
        }
    }

    /// Reads one of the timer's four ports.
    ///
    /// Offsets 0 to 2 are the counters. Offset 3 is the control port,
    /// which cannot be read, so it gives what an unconnected port gives.
    pub fn read(&mut self, offset: u8) -> u8 {
        match self.counters.get_mut(usize::from(offset & 3)) {
            Some(counter) => counter.read(),
            None => 0xFF,
        }
    }

    /// Writes one of the timer's four ports.
    ///
    /// Offsets 0 to 2 take a count for that counter. Offset 3 takes a
    /// control word, whose top two bits say which counter it is for.
    pub fn write(&mut self, offset: u8, value: u8) {
        if let Some(counter) = self.counters.get_mut(usize::from(offset & 3)) {
            counter.write(value);
            return;
        }

        let select = usize::from(value >> 6);
        match self.counters.get_mut(select) {
            // With both access bits clear, the word is not a new mode
            // but a request to latch the count.
            Some(counter) if value & 0x30 == 0 => counter.latch_count(),
            Some(counter) => counter.set_mode(value),
            None => self.read_back(value),
        }
    }

    /// The read-back command, which latches for several counters at once.
    ///
    /// Bits 1 to 3 pick the counters. Bit 5 clear asks for their counts
    /// and bit 4 clear asks for their status bytes.
    fn read_back(&mut self, value: u8) {
        for (index, counter) in self.counters.iter_mut().enumerate() {
            if value & (2 << index) == 0 {
                continue;
            }
            if value & 0x20 == 0 {
                counter.latch_count();
            }
            if value & 0x10 == 0 {
                counter.latch_status();
            }
        }
    }

    /// Advances every counter by a number of pulses of the clock.
    pub fn tick(&mut self, pulses: u32) {
        for _ in 0..pulses {
            for counter in &mut self.counters {
                counter.pulse();
            }
        }
    }

    /// The level of a counter's output pin. Only the counters 0 to 2
    /// exist, and any other number gives low.
    pub fn output(&self, counter: usize) -> bool {
        self.counters.get(counter).is_some_and(|c| c.output)
    }

    /// Sets the level of a counter's gate input.
    pub fn set_gate(&mut self, counter: usize, high: bool) {
        if let Some(counter) = self.counters.get_mut(counter) {
            counter.set_gate(high);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROL: u8 = 3;

    /// A timer with counter 0 set to a mode, taking two-byte counts.
    fn counter_0_in_mode(mode: u8) -> Pit {
        let mut pit = Pit::new();
        pit.write(CONTROL, 0x30 | mode << 1);
        pit
    }

    /// Writes a two-byte count to counter 0.
    fn write_count(pit: &mut Pit, count: u16) {
        let [low, high] = count.to_le_bytes();
        pit.write(0, low);
        pit.write(0, high);
    }

    /// Reads counter 0 as it is right now, both bytes.
    fn read_count(pit: &mut Pit) -> u16 {
        let low = pit.read(0);
        let high = pit.read(0);
        u16::from_le_bytes([low, high])
    }

    /// The output of counter 0 after each of the next `pulses` pulses,
    /// as a string of `H` and `L`.
    fn outputs(pit: &mut Pit, pulses: usize) -> String {
        (0..pulses)
            .map(|_| {
                pit.tick(1);
                if pit.output(0) { 'H' } else { 'L' }
            })
            .collect()
    }

    #[test]
    fn a_counter_does_nothing_until_it_is_set_up() {
        let mut pit = Pit::new();
        pit.write(0, 0x04);
        pit.tick(100);

        assert!(!pit.output(0));
        assert_eq!(pit.read(0), 0x00);
    }

    #[test]
    fn mode_0_goes_high_when_the_count_runs_out_and_stays() {
        let mut pit = counter_0_in_mode(0);
        assert!(!pit.output(0));
        write_count(&mut pit, 4);

        // One pulse to load the count, then four to count it down.
        assert_eq!(outputs(&mut pit, 8), "LLLLHHHH");
    }

    #[test]
    fn mode_0_counts_on_down_through_zero_without_changing_the_output() {
        let mut pit = counter_0_in_mode(0);
        write_count(&mut pit, 2);
        pit.tick(5);

        assert_eq!(read_count(&mut pit), 0xFFFE);
        // All the way around to zero again.
        pit.tick(0xFFFE);
        assert_eq!(read_count(&mut pit), 0x0000);
        assert!(pit.output(0));
    }

    #[test]
    fn mode_0_starts_over_when_a_new_count_is_written() {
        let mut pit = counter_0_in_mode(0);
        write_count(&mut pit, 2);
        pit.tick(3);
        assert!(pit.output(0));

        write_count(&mut pit, 3);
        assert!(!pit.output(0));
        assert_eq!(outputs(&mut pit, 5), "LLLHH");
    }

    #[test]
    fn mode_0_stops_counting_between_the_two_bytes_of_a_new_count() {
        let mut pit = counter_0_in_mode(0);
        write_count(&mut pit, 3);
        pit.tick(2);

        // Only the low byte so far.
        pit.write(0, 0x02);
        assert_eq!(outputs(&mut pit, 6), "LLLLLL");

        pit.write(0, 0x00);
        assert_eq!(outputs(&mut pit, 4), "LLHH");
    }

    #[test]
    fn mode_0_only_counts_while_the_gate_is_high() {
        let mut pit = counter_0_in_mode(0);
        pit.set_gate(0, false);
        write_count(&mut pit, 2);

        // The count is loaded all the same, and then waits.
        pit.tick(10);
        assert_eq!(read_count(&mut pit), 2);
        assert!(!pit.output(0));

        pit.set_gate(0, true);
        assert_eq!(outputs(&mut pit, 3), "LHH");
    }

    #[test]
    fn mode_1_makes_one_low_pulse_from_each_rising_edge_of_the_gate() {
        let mut pit = counter_0_in_mode(1);
        pit.set_gate(0, false);
        write_count(&mut pit, 3);

        // Nothing happens until the gate rises.
        assert_eq!(outputs(&mut pit, 4), "HHHH");

        pit.set_gate(0, true);
        assert_eq!(outputs(&mut pit, 6), "LLLHHH");

        // The gate staying high is not another edge.
        assert_eq!(outputs(&mut pit, 4), "HHHH");

        pit.set_gate(0, false);
        pit.set_gate(0, true);
        assert_eq!(outputs(&mut pit, 5), "LLLHH");
    }

    #[test]
    fn mode_1_starts_its_pulse_over_if_the_gate_rises_again() {
        let mut pit = counter_0_in_mode(1);
        pit.set_gate(0, false);
        write_count(&mut pit, 3);
        pit.set_gate(0, true);
        pit.tick(2);

        pit.set_gate(0, false);
        pit.set_gate(0, true);
        assert_eq!(outputs(&mut pit, 5), "LLLHH");
    }

    #[test]
    fn mode_2_goes_low_for_one_pulse_in_every_count() {
        let mut pit = counter_0_in_mode(2);
        assert!(pit.output(0));
        write_count(&mut pit, 3);

        // One pulse to load, then a period of three, over and over.
        assert_eq!(outputs(&mut pit, 10), "HHLHHLHHLH");
    }

    #[test]
    fn mode_2_takes_a_new_count_at_the_end_of_the_current_period() {
        let mut pit = counter_0_in_mode(2);
        write_count(&mut pit, 3);
        pit.tick(2);

        write_count(&mut pit, 2);
        // The period of three finishes, then periods of two follow.
        assert_eq!(outputs(&mut pit, 6), "LHLHLH");
    }

    #[test]
    fn mode_2_stops_with_its_output_high_while_the_gate_is_low() {
        let mut pit = counter_0_in_mode(2);
        write_count(&mut pit, 3);
        pit.tick(3);
        assert!(!pit.output(0));

        pit.set_gate(0, false);
        assert!(pit.output(0));
        assert_eq!(outputs(&mut pit, 5), "HHHHH");

        // The gate rising starts a fresh period.
        pit.set_gate(0, true);
        assert_eq!(outputs(&mut pit, 6), "HHLHHL");
    }

    #[test]
    fn mode_3_splits_an_even_count_into_equal_halves() {
        let mut pit = counter_0_in_mode(3);
        assert!(pit.output(0));
        write_count(&mut pit, 4);

        // The first pulse loads the count. From there the output is
        // high for two pulses and low for two.
        assert_eq!(outputs(&mut pit, 11), "HHLLHHLLHHL");
    }

    #[test]
    fn mode_3_gives_the_extra_pulse_of_an_odd_count_to_the_high_half() {
        let mut pit = counter_0_in_mode(3);
        write_count(&mut pit, 5);

        // The first pulse loads the count. From there the output is
        // high for three pulses and low for two.
        assert_eq!(outputs(&mut pit, 12), "HHHLLHHHLLHH");
    }

    #[test]
    fn mode_3_counts_down_by_two() {
        let mut pit = counter_0_in_mode(3);
        write_count(&mut pit, 6);
        pit.tick(1);

        let mut seen = Vec::new();
        for _ in 0..6 {
            seen.push(read_count(&mut pit));
            pit.tick(1);
        }
        assert_eq!(seen, [6, 4, 2, 6, 4, 2]);
    }

    #[test]
    fn a_count_of_zero_means_65536() {
        // The count a PC's BIOS gives counter 0, for 18.2 ticks a second.
        let mut pit = counter_0_in_mode(3);
        write_count(&mut pit, 0);
        pit.tick(1);

        pit.tick(0x8000 - 1);
        assert!(pit.output(0));
        pit.tick(1);
        assert!(!pit.output(0));
        pit.tick(0x8000 - 1);
        assert!(!pit.output(0));
        pit.tick(1);
        assert!(pit.output(0));
    }

    #[test]
    fn mode_3_takes_a_new_count_at_the_end_of_the_current_half() {
        let mut pit = counter_0_in_mode(3);
        write_count(&mut pit, 4);
        pit.tick(2);

        write_count(&mut pit, 2);
        // One more pulse of the old half, then halves of one pulse.
        assert_eq!(outputs(&mut pit, 6), "LHLHLH");
    }

    #[test]
    fn mode_3_stops_with_its_output_high_while_the_gate_is_low() {
        let mut pit = counter_0_in_mode(3);
        write_count(&mut pit, 4);
        pit.tick(4);
        assert!(!pit.output(0));

        pit.set_gate(0, false);
        assert_eq!(outputs(&mut pit, 4), "HHHH");

        pit.set_gate(0, true);
        assert_eq!(outputs(&mut pit, 6), "HHLLHH");
    }

    #[test]
    fn mode_4_strobes_low_once_when_the_count_runs_out() {
        let mut pit = counter_0_in_mode(4);
        assert!(pit.output(0));
        write_count(&mut pit, 3);

        // One pulse to load, three to count down, one pulse low.
        assert_eq!(outputs(&mut pit, 8), "HHHLHHHH");
        // Going around through zero again does not strobe again.
        pit.tick(0x1_0000);
        assert_eq!(outputs(&mut pit, 4), "HHHH");
    }

    #[test]
    fn mode_4_starts_over_when_a_new_count_is_written() {
        let mut pit = counter_0_in_mode(4);
        write_count(&mut pit, 3);
        pit.tick(2);

        write_count(&mut pit, 2);
        assert_eq!(outputs(&mut pit, 5), "HHLHH");
    }

    #[test]
    fn mode_5_strobes_after_a_rising_edge_of_the_gate() {
        let mut pit = counter_0_in_mode(5);
        pit.set_gate(0, false);
        write_count(&mut pit, 2);
        assert_eq!(outputs(&mut pit, 4), "HHHH");

        pit.set_gate(0, true);
        // One pulse to load, two to count down, one pulse low.
        assert_eq!(outputs(&mut pit, 5), "HHLHH");

        // The gate level does not hold the count up, only the edge
        // matters.
        pit.set_gate(0, false);
        pit.set_gate(0, true);
        pit.set_gate(0, false);
        assert_eq!(outputs(&mut pit, 5), "HHLHH");
    }

    #[test]
    fn mode_bits_6_and_7_are_modes_2_and_3() {
        let mut pit = counter_0_in_mode(6);
        write_count(&mut pit, 3);
        assert_eq!(outputs(&mut pit, 7), "HHLHHLH");

        let mut pit = counter_0_in_mode(7);
        write_count(&mut pit, 4);
        assert_eq!(outputs(&mut pit, 7), "HHLLHHL");
    }

    #[test]
    fn a_count_can_be_written_as_a_low_byte_alone() {
        let mut pit = Pit::new();
        // Counter 0, low byte only, mode 0.
        pit.write(CONTROL, 0x10);
        pit.write(0, 0x03);

        assert_eq!(outputs(&mut pit, 5), "LLLHH");
        // Reads are one byte as well.
        assert_eq!(pit.read(0), 0xFF);
        assert_eq!(pit.read(0), 0xFF);
    }

    #[test]
    fn a_count_can_be_written_as_a_high_byte_alone() {
        let mut pit = Pit::new();
        // Counter 0, high byte only, mode 0.
        pit.write(CONTROL, 0x20);
        pit.write(0, 0x01);
        pit.tick(1);

        // The count is 0100h, and reads give its high byte.
        assert_eq!(pit.read(0), 0x01);
        pit.tick(1);
        assert_eq!(pit.read(0), 0x00);
        pit.tick(0xFF);
        assert!(pit.output(0));
    }

    #[test]
    fn a_latched_count_holds_still_until_both_bytes_are_read() {
        let mut pit = counter_0_in_mode(0);
        write_count(&mut pit, 0x1234);
        pit.tick(1);

        // Latch command for counter 0.
        pit.write(CONTROL, 0x00);
        pit.tick(0x34);
        // A second latch before the first is read is ignored.
        pit.write(CONTROL, 0x00);

        assert_eq!(read_count(&mut pit), 0x1234);
        // After that, reads follow the counter again.
        assert_eq!(read_count(&mut pit), 0x1200);
    }

    #[test]
    fn latching_does_not_disturb_the_mode_or_the_count() {
        let mut pit = counter_0_in_mode(2);
        write_count(&mut pit, 3);
        pit.tick(1);

        pit.write(CONTROL, 0x00);

        assert_eq!(outputs(&mut pit, 6), "HLHHLH");
    }

    #[test]
    fn each_control_word_reaches_the_counter_it_names() {
        let mut pit = Pit::new();
        // Counters 0, 1, and 2 in mode 2 with counts 2, 3, and 4.
        for (counter, count) in [(0u8, 2u8), (1, 3), (2, 4)] {
            pit.write(CONTROL, counter << 6 | 0x14);
            pit.write(counter, count);
        }
        pit.set_gate(2, true);
        pit.tick(1);

        assert_eq!(pit.read(0), 2);
        assert_eq!(pit.read(1), 3);
        assert_eq!(pit.read(2), 4);
    }

    #[test]
    fn the_gate_of_counter_2_starts_low() {
        let mut pit = Pit::new();
        pit.write(CONTROL, 0x94);
        pit.write(2, 3);
        pit.tick(10);

        // Loaded, but not counting.
        assert_eq!(pit.read(2), 3);
        assert!(pit.output(2));

        pit.set_gate(2, true);
        pit.tick(3);
        assert!(!pit.output(2));
    }

    #[test]
    fn read_back_latches_the_status_of_the_counters_it_names() {
        let mut pit = Pit::new();
        // Counter 0: two bytes, mode 3. Counter 1: low byte, mode 2.
        pit.write(CONTROL, 0x36);
        pit.write(CONTROL, 0x54);
        write_count(&mut pit, 4);

        // Status only, for counters 0 and 1.
        pit.write(CONTROL, 0xE6);

        // Output high, count not yet loaded, and the control bits.
        assert_eq!(pit.read(0), 0x80 | 0x40 | 0x36);
        assert_eq!(pit.read(1), 0x80 | 0x40 | 0x14);
        // Counter 2 was not named, so it has nothing latched.
        assert_eq!(pit.read(2), 0x00);
    }

    #[test]
    fn the_status_byte_shows_when_a_count_has_been_loaded() {
        let mut pit = counter_0_in_mode(0);
        write_count(&mut pit, 2);

        pit.write(CONTROL, 0xE2);
        assert_eq!(pit.read(0), 0x40 | 0x30);

        pit.tick(1);
        pit.write(CONTROL, 0xE2);
        assert_eq!(pit.read(0), 0x30);

        // And the output bit follows the pin.
        pit.tick(2);
        pit.write(CONTROL, 0xE2);
        assert_eq!(pit.read(0), 0x80 | 0x30);
    }

    #[test]
    fn read_back_can_latch_status_and_count_together() {
        let mut pit = counter_0_in_mode(0);
        write_count(&mut pit, 0x0102);
        pit.tick(1);

        // Both, for counter 0.
        pit.write(CONTROL, 0xC2);
        pit.tick(1);

        // Status comes out first, then the count as it was latched.
        assert_eq!(pit.read(0), 0x30);
        assert_eq!(read_count(&mut pit), 0x0102);
        assert_eq!(read_count(&mut pit), 0x0101);
    }

    #[test]
    fn the_control_port_cannot_be_read() {
        let mut pit = counter_0_in_mode(3);

        assert_eq!(pit.read(CONTROL), 0xFF);
    }

    #[test]
    fn a_new_control_word_stops_the_counter_until_a_count_arrives() {
        let mut pit = counter_0_in_mode(2);
        write_count(&mut pit, 3);
        pit.tick(3);
        assert!(!pit.output(0));

        pit.write(CONTROL, 0x34);
        assert!(pit.output(0));
        assert_eq!(outputs(&mut pit, 6), "HHHHHH");
    }

    #[test]
    fn pins_that_do_not_exist_are_low_and_ignore_their_gate() {
        let mut pit = Pit::new();
        let before = pit.clone();

        pit.set_gate(3, true);

        assert!(!pit.output(3));
        assert_eq!(pit, before);
    }
}
