//! The PC speaker, and the sound it makes as samples.
//!
//! The speaker is the simplest sound device there is: a cone that is
//! either pushed out or let back, with one wire to say which. The
//! system board section of IBM's Technical Reference for the Personal
//! Computer XT shows where that wire comes from. The output of the
//! timer's third counter and bit 1 of the peripheral interface's port
//! B go into an AND gate, and the gate's output drives the speaker.
//!
//! That gives a program two ways to make sound. The usual one is to
//! set the counter making a square wave and raise bit 1 to let it
//! through, which plays a tone. The other is to stop the counter,
//! whose output then rests high, and move the cone by hand by
//! flipping bit 1. Both come out of the same AND gate, so both work
//! here without being told apart.
//!
//! A frontend wants samples, not a wire, so this turns one into the
//! other. The timer's clock pulses about 1.19 million times a second
//! and a sound device takes perhaps 48,000 samples in that time, so
//! each sample covers some 25 pulses. A sample is the average of
//! where the cone was over its pulses. All of it is whole-number
//! arithmetic, so the same program makes the same samples every time.
//!
//! Three things here come from no specification, because none
//! describes what a paper cone does with a square wave:
//!
//! - The cone is slow. A program can flip the wire far faster than
//!   anyone can hear, and programs do: a common way to make a game
//!   quiet without touching the speaker bit is to give the counter a
//!   tone of 30,000 hertz or so. A real cone hardly moves at that.
//!   Samples taken straight from the wire would turn such a tone
//!   into a whine that is not there, because a tone above half the
//!   sample rate comes out as a lower one. So the wire goes through
//!   two stages of smoothing first, each letting through what is
//!   below about 6,000 hertz, and that number is my choice.
//! - The samples have their resting level taken out. The wire can
//!   rest high for as long as a program likes, and a speaker cannot
//!   hold a steady push as sound. The level is followed with a time
//!   constant of a twentieth of a second, and that number is my
//!   choice.
//! - A full swing is a quarter of what a sample can hold, which
//!   leaves room for louder devices to be mixed in later.
//!
//! The speaker has one channel. The samples are stereo all the same,
//! both sides alike, so that a frontend opens its sound device one
//! way whatever is playing.

use std::collections::VecDeque;

/// How many pulses the timer's clock makes in a second.
const PULSES_PER_SECOND: u32 = 1_193_182;

/// The sample value of the wire held high for a whole sample, before
/// the resting level is taken out.
const SWING: i64 = 8192;

/// How fast the resting level follows the wire: in one second it
/// would close the gap this many times over.
const LEVEL_RATE: i64 = 20;

/// The resting level is kept in units of this fraction of a sample
/// step, so that it can move by less than one step at a time.
const LEVEL_SHIFT: u32 = 16;

/// How slow the cone is: each stage of smoothing closes this share,
/// one over two to this power, of its gap with every pulse. A
/// thirty-second per pulse lets through what is below about 5,900
/// hertz.
const CONE_SHIFT: u32 = 5;

/// How many samples one moment of sound takes: left and right.
const CHANNELS: usize = 2;

/// The speaker, and the samples it has made that nobody has taken yet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Speaker {
    /// Samples to make for each second of the machine's time. Zero
    /// makes none.
    sample_rate: u32,
    /// How far through the current sample time has run, counted so
    /// that a sample is finished when this reaches
    /// [`PULSES_PER_SECOND`].
    phase: u32,
    /// The two stages of smoothing between the wire and the cone, in
    /// units of 1/65536 of a sample step. The second is where the
    /// cone is.
    cone: [i64; 2],
    /// Where the cone was at each pulse of the current sample, added
    /// up.
    sum: i64,
    /// The pulses of the current sample so far.
    pulses: u32,
    /// The resting level, in units of 1/65536 of a sample step.
    level: i64,
    /// The finished samples, left then right, oldest first.
    samples: VecDeque<i16>,
}

impl Speaker {
    /// Creates a speaker that makes `sample_rate` samples for each
    /// channel in a second of the machine's time.
    ///
    /// A rate of zero makes a speaker that makes no samples at all. A
    /// rate above that of the timer's clock is taken as the clock's,
    /// since the wire cannot change more often than that.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.min(PULSES_PER_SECOND),
            ..Self::default()
        }
    }

    /// How many samples the speaker makes for each channel in a
    /// second of the machine's time.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Lets one pulse of the timer's clock go by.
    ///
    /// `timer_output` is the output of the timer's third counter and
    /// `data` is bit 1 of port B. The speaker's wire is high when both
    /// are.
    pub fn tick(&mut self, timer_output: bool, data: bool) {
        if self.sample_rate == 0 {
            return;
        }

        let wire = if timer_output && data {
            SWING << LEVEL_SHIFT
        } else {
            0
        };
        self.cone[0] += (wire - self.cone[0]) >> CONE_SHIFT;
        self.cone[1] += (self.cone[0] - self.cone[1]) >> CONE_SHIFT;
        self.sum += self.cone[1];
        self.pulses += 1;
        self.phase += self.sample_rate;
        if self.phase >= PULSES_PER_SECOND {
            self.phase -= PULSES_PER_SECOND;
            self.finish_sample();
        }
    }

    /// How many moments of sound are waiting to be taken. Each is two
    /// samples, left and right.
    pub fn available(&self) -> usize {
        self.samples.len() / CHANNELS
    }

    /// Moves waiting sound into `out`, oldest first, and says how many
    /// moments of it were moved.
    ///
    /// The samples go in as left, right, left, right. As many moments
    /// are moved as are waiting and fit, and the rest of `out` is left
    /// alone. An odd last place in `out` is never used.
    pub fn drain(&mut self, out: &mut [i16]) -> usize {
        let moments = self.available().min(out.len() / CHANNELS);
        for (place, sample) in out.iter_mut().zip(self.samples.drain(..moments * CHANNELS)) {
            *place = sample;
        }
        moments
    }

    /// Turns the pulses counted so far into one moment of sound.
    fn finish_sample(&mut self) {
        // Where the cone was on average, still in the small units.
        let raw = self.sum / i64::from(self.pulses);
        self.sum = 0;
        self.pulses = 0;

        // The resting level moves a small part of the way toward the
        // wire with every sample, and what is heard is how far the
        // wire is from it.
        let rate = i64::from(self.sample_rate).max(LEVEL_RATE);
        self.level += (raw - self.level) * LEVEL_RATE / rate;
        let sample = ((raw - self.level) >> LEVEL_SHIFT) as i16;

        // About a second is kept. Past that the oldest sound goes, so
        // that a frontend which fell behind hears a skip and then the
        // present, not everything late from then on.
        if self.available() >= self.sample_rate as usize {
            self.samples.drain(..CHANNELS);
        }
        self.samples.extend([sample; CHANNELS]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the speaker for `pulses` pulses with a square wave that
    /// spends `half` pulses high and `half` low, let through to the
    /// speaker.
    fn play(speaker: &mut Speaker, half: u32, pulses: u32) {
        for pulse in 0..pulses {
            speaker.tick((pulse / half).is_multiple_of(2), true);
        }
    }

    /// Everything waiting, left channel only.
    fn taken(speaker: &mut Speaker) -> Vec<i16> {
        let mut out = vec![0; speaker.available() * CHANNELS];
        speaker.drain(&mut out);
        out.chunks(CHANNELS).map(|moment| moment[0]).collect()
    }

    /// How many times the samples go from below zero to zero or
    /// above.
    fn rises(samples: &[i16]) -> usize {
        samples
            .windows(2)
            .filter(|pair| pair[0] < 0 && pair[1] >= 0)
            .count()
    }

    #[test]
    fn a_second_of_pulses_makes_a_second_of_samples() {
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 600, PULSES_PER_SECOND);
        assert_eq!(speaker.available(), 48_000);
    }

    #[test]
    fn a_speaker_with_no_sample_rate_makes_nothing() {
        let mut speaker = Speaker::new(0);
        play(&mut speaker, 600, PULSES_PER_SECOND);
        assert_eq!(speaker.available(), 0);
    }

    #[test]
    fn a_wire_that_stays_low_is_silence() {
        let mut speaker = Speaker::new(48_000);
        for _ in 0..100_000 {
            speaker.tick(true, false);
        }
        let samples = taken(&mut speaker);
        assert!(!samples.is_empty());
        assert!(samples.iter().all(|&sample| sample == 0));
    }

    #[test]
    fn both_inputs_have_to_be_high_to_push_the_cone() {
        for (timer_output, data, moves) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (true, true, true),
        ] {
            let mut speaker = Speaker::new(48_000);
            for _ in 0..1000 {
                speaker.tick(timer_output, data);
            }
            let samples = taken(&mut speaker);
            assert_eq!(
                samples.iter().any(|&sample| sample != 0),
                moves,
                "timer {timer_output}, data {data}"
            );
        }
    }

    #[test]
    fn a_square_wave_comes_out_at_its_own_frequency() {
        // 1,193 pulses to a wave is the count a program gives the
        // timer for a tone of 1,000 hertz, near enough.
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 1193 / 2, PULSES_PER_SECOND);
        let samples = taken(&mut speaker);
        let rises = rises(&samples);
        assert!((999..=1002).contains(&rises), "{rises} waves in a second");
    }

    #[test]
    fn a_tone_swings_evenly_about_zero_once_it_has_settled() {
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 600, PULSES_PER_SECOND);
        let samples = taken(&mut speaker);
        let settled = &samples[24_000..];
        let highest = i64::from(*settled.iter().max().unwrap());
        let lowest = i64::from(*settled.iter().min().unwrap());
        assert!((SWING / 2 - 200..=SWING / 2 + 200).contains(&highest));
        assert!((-SWING / 2 - 200..=-SWING / 2 + 200).contains(&lowest));
    }

    #[test]
    fn a_wire_that_rests_high_fades_to_silence() {
        let mut speaker = Speaker::new(48_000);
        for _ in 0..PULSES_PER_SECOND {
            speaker.tick(true, true);
        }
        let samples = taken(&mut speaker);
        // The push is heard as it happens, and half a second later
        // nothing of it is left.
        assert!(samples[..48].iter().any(|&sample| sample > 8000));
        assert!(samples[24_000..].iter().all(|sample| sample.abs() <= 1));
    }

    #[test]
    fn flipping_the_data_bit_alone_makes_sound() {
        // The counter is stopped with its output high, and the
        // program moves the cone by hand.
        let mut speaker = Speaker::new(48_000);
        for pulse in 0..PULSES_PER_SECOND {
            speaker.tick(true, (pulse / 1000).is_multiple_of(2));
        }
        let rises = rises(&taken(&mut speaker));
        assert!((595..=598).contains(&rises), "{rises} waves in a second");
    }

    #[test]
    fn a_pulse_shorter_than_a_sample_is_still_heard() {
        // One sample covers about 25 pulses. The wire is high for 5
        // of them and then low for good. The cone is slow, so the
        // push is spread over a few samples, and all of it arrives:
        // a fifth of a sample at full swing.
        let mut speaker = Speaker::new(48_000);
        for pulse in 0..1000 {
            speaker.tick(true, pulse < 5);
        }
        let samples = taken(&mut speaker);
        assert!(samples[0] > 0);
        let whole: i64 = samples.iter().map(|&sample| i64::from(sample)).sum();
        assert!((1450..=1650).contains(&whole), "{whole}");
    }

    #[test]
    fn a_tone_too_high_to_hear_is_close_to_silence() {
        // A count of 36 is 33,000 hertz, which is how some games keep
        // the speaker quiet between notes. Straight from the wire it
        // would come out as a loud tone near 15,000 hertz.
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 18, PULSES_PER_SECOND);
        let samples = taken(&mut speaker);
        let loudest = samples[24_000..].iter().map(|s| s.abs()).max().unwrap();
        assert!(loudest < 100, "{loudest}");
    }

    #[test]
    fn a_tone_in_the_middle_of_hearing_keeps_most_of_its_swing() {
        // 3,000 hertz or so: 199 pulses up and 199 down.
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 199, PULSES_PER_SECOND);
        let samples = taken(&mut speaker);
        let loudest = samples[24_000..].iter().map(|s| s.abs()).max().unwrap();
        assert!(i64::from(loudest) > SWING * 2 / 5, "{loudest}");
    }

    #[test]
    fn both_channels_carry_the_same_sound() {
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 600, 100_000);
        let mut out = vec![0; speaker.available() * CHANNELS];
        speaker.drain(&mut out);
        assert!(out.chunks(CHANNELS).all(|moment| moment[0] == moment[1]));
    }

    #[test]
    fn draining_takes_the_oldest_sound_and_leaves_the_rest() {
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 600, 100_000);
        let mut all = speaker.clone();
        let everything = taken(&mut all);

        let waiting = speaker.available();
        let mut out = [0; 20];
        assert_eq!(speaker.drain(&mut out), 10);
        assert_eq!(speaker.available(), waiting - 10);
        let left: Vec<i16> = out.chunks(CHANNELS).map(|moment| moment[0]).collect();
        assert_eq!(left, everything[..10]);
        assert_eq!(taken(&mut speaker), everything[10..]);
    }

    #[test]
    fn draining_into_more_room_than_there_is_sound_leaves_the_rest_alone() {
        let mut speaker = Speaker::new(48_000);
        play(&mut speaker, 600, 100);
        let waiting = speaker.available();
        assert_eq!(waiting, 4);

        let mut out = [0x1234; 21];
        assert_eq!(speaker.drain(&mut out), waiting);
        assert!(
            out[waiting * CHANNELS..]
                .iter()
                .all(|&place| place == 0x1234)
        );
        assert_eq!(speaker.available(), 0);
    }

    #[test]
    fn only_about_a_second_of_sound_is_kept() {
        let mut speaker = Speaker::new(8000);
        play(&mut speaker, 600, PULSES_PER_SECOND);
        let first_second = taken(&mut speaker.clone());

        play(&mut speaker, 600, PULSES_PER_SECOND / 2);
        assert_eq!(speaker.available(), 8000);
        // What is left starts half a second in: the oldest went.
        let kept = taken(&mut speaker);
        assert_eq!(kept[..4000], first_second[4000..]);
    }

    #[test]
    fn a_rate_above_the_timers_is_taken_as_the_timers() {
        assert_eq!(Speaker::new(44_100).sample_rate(), 44_100);
        let mut speaker = Speaker::new(u32::MAX);
        assert_eq!(speaker.sample_rate(), PULSES_PER_SECOND);
        play(&mut speaker, 600, 1000);
        assert_eq!(speaker.available(), 1000);
    }

    #[test]
    fn a_very_low_rate_does_not_overshoot() {
        let mut speaker = Speaker::new(5);
        for _ in 0..PULSES_PER_SECOND {
            speaker.tick(true, true);
        }
        let samples = taken(&mut speaker);
        assert_eq!(samples.len(), 5);
        assert!(samples.iter().all(|&sample| sample == 0));
    }

    #[test]
    fn the_same_pulses_make_the_same_samples() {
        let mut first = Speaker::new(44_100);
        let mut second = Speaker::new(44_100);
        play(&mut first, 1355, 500_000);
        play(&mut second, 1355, 500_000);
        assert_eq!(first, second);
        assert_eq!(taken(&mut first), taken(&mut second));
    }
}
