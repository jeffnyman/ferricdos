//! Running a program someone else wrote, and saying what happened.
//!
//! The tests in this crate run programs written for the purpose, and
//! know what each should do. A program from the 1980s is another
//! matter: I do not know what it will ask of the machine, and when it
//! goes wrong I want to see as much as I can of how.
//!
//! [`run`] takes a machine with its drives in place, starts a
//! program on it, types a script of keys at it, and comes back with a
//! [`Report`]: how the program ended or where it was when time ran
//! out, what was on the screen, and every software interrupt it
//! called (see [`trace`](crate::trace)). Printing the report gives all
//! of that as text.

use std::collections::VecDeque;
use std::fmt;

use ferricdos::Emulator;
use ferricdos::cpu::{Flags, Reg16, SegReg, StepError};
use ferricdos::host::DosError;
use ferricdos::memory::physical_address;

use crate::keys::Step;
use crate::screen;
use crate::trace::{self, Tracer};

/// Where the table of interrupt vectors ends: 256 of them, four bytes
/// each, from the bottom of memory.
const VECTORS_END: u32 = 0x400;

/// How a run is to go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// How many frames the program gets before the run gives up on
    /// it. There are about 70 in a second.
    pub frames: u32,
    /// How many frames go by from one keystroke to the next.
    pub pace: u32,
    /// What to type, and when to wait or look at the screen.
    pub script: Vec<Step>,
    /// How many of the program's latest interrupt calls to keep for
    /// the report.
    pub calls: usize,
}

impl Default for Options {
    /// Ten seconds of the machine's time, and a key every four frames,
    /// which is about seventeen a second.
    fn default() -> Options {
        Options {
            frames: 700,
            pace: 4,
            script: Vec::new(),
            calls: trace::RECENT,
        }
    }
}

/// How a run came to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The program ended, with this return code.
    Ended(u8),
    /// The program was still running when its frames ran out.
    StillRunning,
    /// The processor reached an instruction it cannot execute.
    Stopped(StepError),
    /// The processor halted with interrupts off, which nothing wakes
    /// it from.
    Halted,
    /// The processor went to execute the table of interrupt vectors
    /// at the bottom of memory, which is not code. Something sent it
    /// through a pointer that was zero.
    Lost,
}

/// The processor's registers at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Registers {
    pub ax: u16,
    pub bx: u16,
    pub cx: u16,
    pub dx: u16,
    pub si: u16,
    pub di: u16,
    pub bp: u16,
    pub sp: u16,
    pub cs: u16,
    pub ds: u16,
    pub es: u16,
    pub ss: u16,
    pub ip: u16,
    pub flags: u16,
    /// The sixteen bytes at `CS:IP`.
    pub code: [u8; 16],
}

impl Registers {
    fn of(emu: &Emulator) -> Registers {
        let cpu = emu.cpu();
        let cs = cpu.regs.seg(SegReg::CS);
        let mut code = [0; 16];
        for (place, byte) in code.iter_mut().enumerate() {
            let offset = cpu.ip.wrapping_add(place as u16);
            *byte = emu.mem().read_u8(physical_address(cs, offset));
        }
        Registers {
            ax: cpu.regs.get16(Reg16::AX),
            bx: cpu.regs.get16(Reg16::BX),
            cx: cpu.regs.get16(Reg16::CX),
            dx: cpu.regs.get16(Reg16::DX),
            si: cpu.regs.get16(Reg16::SI),
            di: cpu.regs.get16(Reg16::DI),
            bp: cpu.regs.get16(Reg16::BP),
            sp: cpu.regs.get16(Reg16::SP),
            cs,
            ds: cpu.regs.seg(SegReg::DS),
            es: cpu.regs.seg(SegReg::ES),
            ss: cpu.regs.seg(SegReg::SS),
            ip: cpu.ip,
            flags: cpu.flags.bits(),
            code,
        }
    }
}

/// The screen as it was at some frame of the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// How many frames into the run it was.
    pub frame: u32,
    /// The video mode the BIOS had set.
    pub mode: u8,
    /// The rows of text, down to the last with anything on it.
    pub rows: Vec<String>,
}

impl Snapshot {
    fn of(emu: &Emulator, frame: u32) -> Snapshot {
        Snapshot {
            frame,
            mode: screen::mode(emu.mem()),
            rows: screen::rows(emu.mem()),
        }
    }
}

/// Everything a run found out.
#[derive(Debug)]
pub struct Report {
    /// The program, as it was named.
    pub program: String,
    pub outcome: Outcome,
    /// How many frames the run took.
    pub frames: u32,
    /// The registers when the run ended.
    pub registers: Registers,
    /// The screen wherever the script asked for it.
    pub snapshots: Vec<Snapshot>,
    /// The screen when the run ended.
    pub screen: Snapshot,
    /// How many moments of sound the machine makes a second.
    pub sample_rate: u32,
    /// The sound the machine made from when the program started:
    /// samples for the left and the right, turn about.
    pub sound: Vec<i16>,
    /// The interrupts the program called.
    pub tracer: Tracer,
}

/// Starts a program on a machine and runs it to its end, or until its
/// frames run out.
///
/// The machine should be one that has just been built: this runs it
/// for one frame first, to let the BIOS and DOS come up.
///
/// Fails if DOS cannot load the program at all, with the errors of
/// [`Emulator::run_program`].
pub fn run(
    emu: &mut Emulator,
    program: &str,
    arguments: &str,
    options: &Options,
) -> Result<Report, DosError> {
    let mut tracer = Tracer::keeping(options.calls);
    let mut snapshots = Vec::new();
    let mut script: VecDeque<Step> = options.script.iter().cloned().collect();
    // How many frames are still to go by before the script carries on.
    let mut waiting = 0;
    let mut frames = 0;

    // A key struck before the BIOS has set the keyboard up is lost,
    // so the machine comes up before anything is typed.
    let mut outcome = match emu.step_frame() {
        Ok(_) => None,
        Err(error) => Some(Outcome::Stopped(error)),
    };
    emu.run_program(program, arguments)?;

    // Whatever the machine made while it came up is not the
    // program's, and it goes. After that the sound is taken every
    // frame, since the machine keeps only about a second of it.
    let mut sound = Vec::new();
    take_sound(emu, &mut sound);
    sound.clear();

    while outcome.is_none() && frames < options.frames {
        if waiting > 0 {
            waiting -= 1;
        } else {
            while let Some(step) = script.pop_front() {
                match step {
                    Step::Screen => snapshots.push(Snapshot::of(emu, frames)),
                    Step::Wait(count) => {
                        waiting = count.saturating_sub(1);
                        break;
                    }
                    Step::Keys(events) => {
                        for (scan_code, pressed) in events {
                            emu.key_event(scan_code, pressed);
                        }
                        waiting = options.pace.saturating_sub(1);
                        break;
                    }
                    Step::Mouse(dx, dy) => {
                        emu.mouse_motion(dx, dy);
                        waiting = options.pace.saturating_sub(1);
                        break;
                    }
                    Step::Button(button, pressed) => {
                        emu.mouse_button(button, pressed);
                        waiting = options.pace.saturating_sub(1);
                        break;
                    }
                }
            }
        }
        outcome = frame(emu, &mut tracer);
        take_sound(emu, &mut sound);
        frames += 1;
    }

    Ok(Report {
        program: program.to_string(),
        outcome: outcome.unwrap_or(Outcome::StillRunning),
        frames,
        registers: Registers::of(emu),
        snapshots,
        screen: Snapshot::of(emu, frames),
        sample_rate: emu.sample_rate(),
        sound,
        tracer,
    })
}

/// Moves all the sound the machine has waiting to the end of `sound`.
fn take_sound(emu: &mut Emulator, sound: &mut Vec<i16>) {
    let start = sound.len();
    sound.resize(start + emu.audio_available() * 2, 0);
    emu.drain_audio(&mut sound[start..]);
}

/// A sample this far from zero or farther counts as sound. What is
/// left of a note as the speaker settles is nearer than this.
const AUDIBLE: u16 = 256;

impl Report {
    /// How long the machine ran for, going by the sound it made, in
    /// hundredths of a second.
    pub fn sound_length(&self) -> u64 {
        hundredths(self.sound.len() / 2, self.sample_rate)
    }

    /// How much of the sound was sound and not silence, in hundredths
    /// of a second.
    pub fn heard(&self) -> u64 {
        let loud = self
            .sound
            .chunks(2)
            .filter(|moment| moment[0].unsigned_abs() >= AUDIBLE)
            .count();
        hundredths(loud, self.sample_rate)
    }
}

/// How long `moments` moments of sound last, in hundredths of a
/// second.
fn hundredths(moments: usize, sample_rate: u32) -> u64 {
    match sample_rate {
        0 => 0,
        rate => moments as u64 * 100 / u64::from(rate),
    }
}

/// Runs the machine for one frame, and says how the run ended if it
/// ended in that frame.
fn frame(emu: &mut Emulator, tracer: &mut Tracer) -> Option<Outcome> {
    let before = emu.frames();
    while emu.frames() == before {
        if let Some(code) = emu.exit_code() {
            return Some(Outcome::Ended(code));
        }
        if emu.cpu().is_halted() && !emu.cpu().flags.contains(Flags::IF) {
            return Some(Outcome::Halted);
        }
        let at = physical_address(emu.cpu().regs.seg(SegReg::CS), emu.cpu().ip);
        if at < VECTORS_END {
            return Some(Outcome::Lost);
        }
        if let Err(error) = tracer.step(emu) {
            return Some(Outcome::Stopped(error));
        }
    }
    None
}

impl fmt::Display for Snapshot {
    /// The screen in a box, so that blank rows and the edges show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = self
            .rows
            .iter()
            .map(|row| row.chars().count())
            .max()
            .unwrap_or(0)
            .max(40);
        let edge = "-".repeat(width);
        writeln!(f, "+{edge}+")?;
        for row in &self.rows {
            writeln!(f, "|{row:width$}|")?;
        }
        writeln!(f, "+{edge}+")?;
        if !matches!(self.mode, 0..=3 | 7) {
            writeln!(
                f,
                "The video mode is {:02X}h, which is not a text mode, so that is not what the screen shows.",
                self.mode
            )?;
        }
        Ok(())
    }
}

impl fmt::Display for Registers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "  AX={:04X} BX={:04X} CX={:04X} DX={:04X} SI={:04X} DI={:04X} BP={:04X} SP={:04X}",
            self.ax, self.bx, self.cx, self.dx, self.si, self.di, self.bp, self.sp
        )?;
        writeln!(
            f,
            "  CS={:04X} DS={:04X} ES={:04X} SS={:04X} IP={:04X} flags={:04X}",
            self.cs, self.ds, self.es, self.ss, self.ip, self.flags
        )?;
        let code: Vec<String> = self.code.iter().map(|byte| format!("{byte:02X}")).collect();
        writeln!(f, "  at CS:IP: {}", code.join(" "))
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Report {
            program, frames, ..
        } = self;
        let place = format!("{:04X}:{:04X}", self.registers.cs, self.registers.ip);
        match self.outcome {
            Outcome::Ended(code) => writeln!(
                f,
                "{program} ended with return code {code} after {frames} frames."
            )?,
            Outcome::StillRunning => writeln!(
                f,
                "{program} was still running after {frames} frames, at {place}."
            )?,
            Outcome::Stopped(error) => writeln!(
                f,
                "{program} stopped at {place} after {frames} frames: {error}."
            )?,
            Outcome::Halted => writeln!(
                f,
                "{program} halted the processor with interrupts off at {place} after {frames} frames."
            )?,
            Outcome::Lost => writeln!(
                f,
                "{program} sent the processor into the interrupt vectors at {place} after {frames} frames."
            )?,
        }
        if !matches!(self.outcome, Outcome::Ended(_)) {
            write!(f, "{}", self.registers)?;
        }
        if matches!(
            self.outcome,
            Outcome::Stopped(_) | Outcome::Halted | Outcome::Lost
        ) {
            writeln!(f, "\nThe last instructions before that:")?;
            for instruction in self.tracer.trail() {
                writeln!(f, "  {instruction}")?;
            }
        }

        for snapshot in &self.snapshots {
            writeln!(f, "\nThe screen at frame {}:", snapshot.frame)?;
            write!(f, "{snapshot}")?;
        }
        writeln!(f, "\nThe screen at the end:")?;
        write!(f, "{}", self.screen)?;

        let (heard, length) = (self.heard(), self.sound_length());
        if heard > 0 {
            writeln!(
                f,
                "\nThe speaker made sound for {}.{:02} of {}.{:02} seconds.",
                heard / 100,
                heard % 100,
                length / 100,
                length % 100
            )?;
        }

        if self.tracer.count() == 0 {
            return writeln!(f, "\nThe program called no interrupts.");
        }
        writeln!(f, "\nInterrupts the program called:")?;
        for (interrupt, function, tally) in self.tracer.tally() {
            write!(
                f,
                "  INT {interrupt:02X}h AH={function:02X}h  {:>7} {}",
                tally.times,
                if tally.times == 1 { "time " } else { "times" }
            )?;
            // What AL held says which subfunction was wanted for some
            // functions and is only data for others. A few values are
            // worth showing, and a lot of them are data.
            if tally.subfunctions.len() <= 6 {
                let values: Vec<String> = tally
                    .subfunctions
                    .iter()
                    .map(|al| format!("{al:02X}h"))
                    .collect();
                write!(f, "  AL={}", values.join(","))?;
            }
            if tally.failed > 0 {
                let codes: Vec<String> = tally
                    .errors
                    .iter()
                    .map(|code| format!("{code:02X}h"))
                    .collect();
                write!(f, "  failed {}, error {}", tally.failed, codes.join(","))?;
            }
            if tally.unanswered {
                write!(f, "  nothing answers this interrupt")?;
            }
            writeln!(f)?;
        }
        writeln!(f, "\nThe last calls it made:")?;
        for call in self.tracer.recent() {
            writeln!(f, "  {call}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys;
    use ferricdos::Config;
    use ferricdos::host::{DateTime, FixedClock, Host, MemoryDrive};

    /// A machine whose drive C holds one program.
    fn machine(program: &[u8]) -> Emulator {
        let mut drive = MemoryDrive::new();
        drive.insert("TEST.COM", program).unwrap();
        let mut host = Host::new(Box::new(FixedClock(DateTime::EARLIEST)));
        host.mount('C', Box::new(drive)).unwrap();
        Emulator::with_host(Config::default(), host)
    }

    fn run_with(program: &[u8], script: &str, frames: u32) -> Report {
        let options = Options {
            frames,
            script: keys::script(script).unwrap(),
            ..Options::default()
        };
        run(&mut machine(program), "TEST.COM", "", &options).unwrap()
    }

    /// MOV AH, 02h / MOV DL, 'A' / INT 21h / MOV AX, 4C07h / INT 21h.
    const PRINTS_A: [u8; 11] = [
        0xB4, 0x02, 0xB2, 0x41, 0xCD, 0x21, 0xB8, 0x07, 0x4C, 0xCD, 0x21,
    ];

    /// MOV AH, 07h / INT 21h / MOV DL, AL / MOV AH, 02h / INT 21h,
    /// twice over, then MOV AX, 4C00h / INT 21h: shows two keys.
    const SHOWS_TWO_KEYS: [u8; 25] = [
        0xB4, 0x07, 0xCD, 0x21, 0x88, 0xC2, 0xB4, 0x02, 0xCD, 0x21, 0xB4, 0x07, 0xCD, 0x21, 0x88,
        0xC2, 0xB4, 0x02, 0xCD, 0x21, 0xB8, 0x00, 0x4C, 0xCD, 0x21,
    ];

    #[test]
    fn a_program_that_ends_is_reported_with_its_code_and_screen() {
        let report = run_with(&PRINTS_A, "", 700);
        assert_eq!(report.outcome, Outcome::Ended(7));
        assert_eq!(report.screen.rows, ["A"]);
        assert_eq!(report.screen.mode, 3);
        assert_eq!(report.tracer.count(), 2);

        let text = report.to_string();
        assert!(text.starts_with("TEST.COM ended with return code 7 after "));
        assert!(text.contains("|A   "));
        assert!(text.contains("INT 21h AH=02h        1 time   AL="));
        assert!(text.contains("INT 21h AX=4C07h"));
        assert!(
            !text.contains("at CS:IP"),
            "registers are for a run that failed"
        );
    }

    #[test]
    fn a_program_that_never_ends_is_given_up_on() {
        // JMP to itself.
        let report = run_with(&[0xEB, 0xFE], "", 5);
        assert_eq!(report.outcome, Outcome::StillRunning);
        assert_eq!(report.frames, 5);
        assert_eq!(report.registers.ip, 0x0100);
        assert_eq!(report.registers.code[..2], [0xEB, 0xFE]);

        let text = report.to_string();
        assert!(text.contains("was still running after 5 frames, at "));
        assert!(text.contains("at CS:IP: EB FE"));
        assert!(text.contains("The program called no interrupts."));
    }

    #[test]
    fn an_instruction_the_processor_lacks_stops_the_run() {
        // LEA AX, AX: there is no address of a register to load.
        let report = run_with(&[0x8D, 0xC0], "", 700);
        assert_eq!(
            report.outcome,
            Outcome::Stopped(StepError::UnimplementedOpcode(0x8D))
        );
        assert!(report.to_string().contains("opcode 8D is not implemented."));
    }

    #[test]
    fn a_processor_halted_for_good_stops_the_run() {
        // CLI / HLT.
        let report = run_with(&[0xFA, 0xF4], "", 700);
        assert_eq!(report.outcome, Outcome::Halted);
        assert!(report.frames < 700);
    }

    #[test]
    fn a_processor_sent_into_the_interrupt_vectors_stops_the_run() {
        // JMP 0000:0000, as a call through an empty pointer would.
        let report = run_with(&[0xEA, 0x00, 0x00, 0x00, 0x00], "", 700);
        assert_eq!(report.outcome, Outcome::Lost);
        assert_eq!((report.registers.cs, report.registers.ip), (0, 0));
        let text = report.to_string();
        assert!(text.contains("into the interrupt vectors at 0000:0000"));
        assert!(text.contains("The last instructions before that:"));
        assert!(text.contains(":0100  EA 00 00 00 00"));
    }

    #[test]
    fn a_program_dos_cannot_load_is_an_error() {
        let result = run(
            &mut machine(&PRINTS_A),
            "MISSING.COM",
            "",
            &Options::default(),
        );
        assert_eq!(result.unwrap_err(), DosError::FileNotFound);
    }

    #[test]
    fn the_script_is_typed_at_the_program() {
        let report = run_with(&SHOWS_TWO_KEYS, "hi", 700);
        assert_eq!(report.outcome, Outcome::Ended(0));
        assert_eq!(report.screen.rows, ["hi"]);
    }

    #[test]
    fn keys_are_typed_at_the_pace_asked_for() {
        let run_at = |pace| {
            let options = Options {
                pace,
                script: keys::script("hi").unwrap(),
                ..Options::default()
            };
            run(&mut machine(&SHOWS_TWO_KEYS), "TEST.COM", "", &options)
                .unwrap()
                .frames
        };
        assert_eq!(run_at(30) - run_at(1), 29);
    }

    #[test]
    fn the_script_can_wait_and_look_at_the_screen() {
        let report = run_with(&SHOWS_TWO_KEYS, "{screen}h{wait 20}{screen}i", 700);
        assert_eq!(report.outcome, Outcome::Ended(0));
        assert_eq!(report.snapshots.len(), 2);
        assert_eq!(report.snapshots[0].frame, 0);
        assert!(report.snapshots[0].rows.is_empty());
        assert_eq!(report.snapshots[1].rows, ["h"]);
        assert!(report.snapshots[1].frame >= 20);
        assert_eq!(report.screen.rows, ["hi"]);
        assert!(report.to_string().contains("The screen at frame 0:"));
    }

    #[test]
    fn a_screen_that_is_not_text_is_said_to_be() {
        let snapshot = Snapshot {
            frame: 0,
            mode: 0x13,
            rows: Vec::new(),
        };
        assert!(snapshot.to_string().contains("mode is 13h"));
        let text = Snapshot {
            mode: 3,
            ..snapshot
        };
        assert!(!text.to_string().contains("mode"));
    }

    /// Starts a note of about 1,000 hertz on the speaker, waits for a
    /// key, stops the note and ends.
    const BEEPS_UNTIL_A_KEY: [u8; 33] = [
        0xB0, 0xB6, 0xE6, 0x43, // MOV AL, B6h / OUT 43h, AL
        0xB0, 0xA9, 0xE6, 0x42, // MOV AL, A9h / OUT 42h, AL
        0xB0, 0x04, 0xE6, 0x42, // MOV AL, 04h / OUT 42h, AL
        0xE4, 0x61, 0x0C, 0x03, 0xE6, 0x61, // IN AL, 61h / OR AL, 03h / OUT 61h, AL
        0xB4, 0x07, 0xCD, 0x21, // MOV AH, 07h / INT 21h
        0xE4, 0x61, 0x24, 0xFC, 0xE6, 0x61, // IN AL, 61h / AND AL, FCh / OUT 61h, AL
        0xB8, 0x00, 0x4C, 0xCD, 0x21, // MOV AX, 4C00h / INT 21h
    ];

    #[test]
    fn the_sound_a_program_makes_is_kept_and_reported() {
        // The note plays for 70 frames, which is a second, and then
        // there are some frames of quiet until the frames run out.
        let report = run_with(&BEEPS_UNTIL_A_KEY, "{wait 70}x{wait 30}", 700);
        assert_eq!(report.outcome, Outcome::Ended(0));
        assert_eq!(report.sample_rate, 48_000);
        assert_eq!(report.sound.len() % 2, 0);

        let heard = report.heard();
        // Not quite all of the second: the cone passes through zero
        // twice in every wave, and those moments are not counted.
        assert!((85..=105).contains(&heard), "{heard} hundredths");
        assert!(report.sound_length() > heard);
        assert!(report.sound_length() < heard + 20);
        assert!(report.to_string().contains("\nThe speaker made sound for "));
    }

    #[test]
    fn a_quiet_program_gets_no_line_about_the_speaker() {
        let report = run_with(&SHOWS_TWO_KEYS, "hi", 700);
        assert_eq!(report.heard(), 0);
        assert!(report.sound_length() > 0);
        assert!(!report.to_string().contains("speaker"));
    }

    #[test]
    fn a_machine_with_no_sound_reports_none() {
        let mut drive = MemoryDrive::new();
        drive.insert("TEST.COM", &BEEPS_UNTIL_A_KEY).unwrap();
        let mut host = Host::new(Box::new(FixedClock(DateTime::EARLIEST)));
        host.mount('C', Box::new(drive)).unwrap();
        let config = Config {
            sample_rate: 0,
            ..Config::default()
        };
        let mut emu = Emulator::with_host(config, host);
        let options = Options {
            frames: 20,
            ..Options::default()
        };

        let report = run(&mut emu, "TEST.COM", "", &options).unwrap();
        assert!(report.sound.is_empty());
        assert_eq!(report.sound_length(), 0);
        assert_eq!(report.heard(), 0);
    }
}
