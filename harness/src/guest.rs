//! Running a DOS program from start to finish.
//!
//! The unit tests in the core check one piece at a time. A [`Guest`]
//! checks that the pieces add up: it builds a whole machine with a
//! drive C, hands DOS a program, runs the machine until the program
//! ends, and lets a test look at what the program left behind: its
//! return code and what it put on the screen. A test can also type at
//! the program, and the keys go in through the keyboard as they would
//! from a person, one each frame.
//!
//! Nothing here touches the host. The drive lives in memory and the
//! clock is stopped, so a test sees the same thing every time.

use std::collections::VecDeque;

use ferricdos::host::{Access, DateTime, DosError, DosPath, FixedClock, Host, MemoryDrive};
use ferricdos::{Config, Emulator};

/// How many frames a program gets before the test gives up on it:
/// about ten seconds of the machine's time.
const FRAME_LIMIT: u32 = 700;

/// Where the text on the screen is kept: two bytes for each of 80
/// columns by 25 rows, a character and then its color.
const TEXT_MEMORY: u32 = 0xB8000;
const COLUMNS: u32 = 80;
const ROWS: u32 = 25;

/// Scan codes of the keys that are held while another is struck.
const CTRL: u8 = 0x1D;
const LEFT_SHIFT: u8 = 0x2A;

/// The scan code of F1, for tests that want a key with no character.
pub const F1: u8 = 0x3B;

/// One key going down or coming up: its scan code, and which.
type KeyEvent = (u8, bool);

/// A machine with DOS and a drive C, for running programs on.
pub struct Guest {
    emu: Emulator,
    /// What is still to be typed: for each keystroke, the keys that go
    /// down and come up to make it.
    typing: VecDeque<Vec<KeyEvent>>,
}

impl Guest {
    /// Builds a machine whose drive C holds the given files, each a
    /// DOS path and its contents, and runs it for a frame, by which
    /// time DOS is up and waiting for a program.
    ///
    /// # Panics
    ///
    /// Panics if a path is not one DOS could hold.
    pub fn new(files: &[(&str, &[u8])]) -> Guest {
        Guest::at(DateTime::EARLIEST, files)
    }

    /// Builds the same machine, switched on at a date and time of the
    /// test's choosing. Without one, it is the first moment of 1980.
    ///
    /// # Panics
    ///
    /// Panics if a path is not one DOS could hold.
    pub fn at(now: DateTime, files: &[(&str, &[u8])]) -> Guest {
        let mut drive = MemoryDrive::new();
        for (path, contents) in files {
            drive
                .insert(path, contents)
                .unwrap_or_else(|error| panic!("cannot put {path} on the drive: {error}"));
        }
        let mut host = Host::new(Box::new(FixedClock(now)));
        host.mount('C', Box::new(drive))
            .expect("C is a drive letter");
        let mut guest = Guest {
            emu: Emulator::with_host(Config::default(), host),
            typing: VecDeque::new(),
        };
        // Switch the machine on and let it come up. A key struck
        // before the BIOS has set the keyboard up is lost, as it is on
        // a real PC, and a test should not have to think about that.
        guest.step_frame();
        guest
    }

    /// Types text at the program that runs next, one character each
    /// frame from when it starts.
    ///
    /// The text can hold letters, digits, spaces, and four control
    /// characters: `\r` is Enter, `\x08` is Backspace, `\x1B` is Esc
    /// and `\x03` is Ctrl-C.
    ///
    /// # Panics
    ///
    /// Panics on a character it does not know the key for.
    pub fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            self.typing.push_back(keystroke(character));
        }
    }

    /// Presses and releases one key by its scan code, after whatever
    /// is already waiting to be typed.
    pub fn press(&mut self, scan_code: u8) {
        self.typing
            .push_back(vec![(scan_code, true), (scan_code, false)]);
    }

    /// Runs a program until it ends and returns its return code, or
    /// `None` if it is still running after about ten seconds of the
    /// machine's time.
    ///
    /// Fails if DOS cannot load the program at all.
    ///
    /// # Panics
    ///
    /// Panics if the program reaches an instruction the processor
    /// cannot execute.
    pub fn run(&mut self, path: &str, arguments: &str) -> Result<Option<u8>, DosError> {
        self.run_for(path, arguments, FRAME_LIMIT)
    }

    /// Runs a program as [`run`](Self::run) does, giving up after
    /// `frames` frames. There are about 70 frames in a second.
    pub fn run_for(
        &mut self,
        path: &str,
        arguments: &str,
        frames: u32,
    ) -> Result<Option<u8>, DosError> {
        self.emu.run_program(path, arguments)?;
        for _ in 0..frames {
            if self.emu.exit_code().is_some() {
                break;
            }
            self.step_frame();
        }
        Ok(self.emu.exit_code())
    }

    /// Types the next key that is waiting to be typed, and runs the
    /// machine for one frame.
    ///
    /// # Panics
    ///
    /// Panics if the program reaches an instruction the processor
    /// cannot execute.
    pub fn step_frame(&mut self) {
        for (scan_code, pressed) in self.typing.pop_front().unwrap_or_default() {
            self.emu.key_event(scan_code, pressed);
        }
        self.emu
            .step_frame()
            .unwrap_or_else(|error| panic!("the program cannot go on: {error:?}"));
    }

    /// One row of the screen as text, counted from 0 at the top,
    /// without the blanks at its end.
    ///
    /// Each character is the one with that number in Unicode, which is
    /// the right character for the plain ASCII a test prints and not
    /// for the line-drawing characters above 7Fh.
    pub fn row(&self, row: u32) -> String {
        let text: String = (0..COLUMNS)
            .map(|column| {
                let cell = TEXT_MEMORY + (row * COLUMNS + column) * 2;
                char::from(self.emu.mem().read_u8(cell))
            })
            .collect();
        text.trim_end().to_string()
    }

    /// The whole screen as text, down to the last row with anything on
    /// it.
    pub fn screen(&self) -> Vec<String> {
        let mut rows: Vec<String> = (0..ROWS).map(|row| self.row(row)).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }

    /// What a file on drive C holds, or `None` if there is no such
    /// file. This looks at the drive from outside the machine, so it
    /// is for after a program has ended.
    pub fn file(&mut self, path: &str) -> Option<Vec<u8>> {
        let path = DosPath::parse(path).ok()?;
        let drive = self.emu.host_mut().drive('C')?;
        let size = drive.entry(&path).ok()?.size as usize;
        let file = drive.open(&path, Access::Read).ok()?;
        let mut contents = vec![0; size];
        let read = drive.read(file, &mut contents);
        drive.close(file);
        contents.truncate(read.ok()?);
        Some(contents)
    }

    /// The date and time on a file or directory on drive C, or `None`
    /// if it is not there.
    pub fn modified(&mut self, path: &str) -> Option<DateTime> {
        let path = DosPath::parse(path).ok()?;
        let drive = self.emu.host_mut().drive('C')?;
        Some(drive.entry(&path).ok()?.modified)
    }

    /// The machine itself, for a test that wants to look closer.
    pub fn emulator(&self) -> &Emulator {
        &self.emu
    }
}

/// The keys that go down and come up to type a character.
fn keystroke(character: char) -> Vec<KeyEvent> {
    /// The keys of each row of the keyboard, left to right, and the
    /// scan code of the first.
    const ROWS: [(&str, u8); 4] = [
        ("1234567890", 0x02),
        ("qwertyuiop", 0x10),
        ("asdfghjkl", 0x1E),
        ("zxcvbnm", 0x2C),
    ];
    let lookup = |wanted: char| {
        ROWS.iter().find_map(|(keys, first)| {
            let place = keys.chars().position(|key| key == wanted)?;
            Some(first + place as u8)
        })
    };
    let strike = |scan_code: u8| vec![(scan_code, true), (scan_code, false)];
    let held = |holding: u8, scan_code: u8| {
        vec![
            (holding, true),
            (scan_code, true),
            (scan_code, false),
            (holding, false),
        ]
    };

    match character {
        '\x1B' => strike(0x01),
        '\x08' => strike(0x0E),
        '\r' => strike(0x1C),
        ' ' => strike(0x39),
        '\x03' => held(CTRL, 0x2E),
        _ => {
            let lower = character.to_ascii_lowercase();
            let scan_code =
                lookup(lower).unwrap_or_else(|| panic!("no key is known for {character:?}"));
            if character.is_ascii_uppercase() {
                held(LEFT_SHIFT, scan_code)
            } else {
                strike(scan_code)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MOV AX, 4C07h / INT 21h.
    const ENDS_WITH_7: [u8; 5] = [0xB8, 0x07, 0x4C, 0xCD, 0x21];

    #[test]
    fn a_guest_runs_a_program_to_its_end() {
        let mut guest = Guest::new(&[("SEVEN.COM", &ENDS_WITH_7)]);
        assert_eq!(guest.run("SEVEN.COM", ""), Ok(Some(7)));
    }

    #[test]
    fn a_program_that_never_ends_is_given_up_on() {
        // JMP to itself.
        let mut guest = Guest::new(&[("SPINS.COM", &[0xEB, 0xFE])]);
        let before = guest.emulator().frames();
        assert_eq!(guest.run_for("SPINS.COM", "", 5), Ok(None));
        assert_eq!(guest.emulator().frames(), before + 5);
    }

    #[test]
    fn a_program_dos_cannot_load_is_an_error() {
        let mut guest = Guest::new(&[]);
        assert_eq!(guest.run("MISSING.COM", ""), Err(DosError::FileNotFound));
    }

    #[test]
    fn a_character_is_typed_by_striking_its_key() {
        assert_eq!(keystroke('a'), [(0x1E, true), (0x1E, false)]);
        assert_eq!(keystroke('m'), [(0x32, true), (0x32, false)]);
        assert_eq!(keystroke('1'), [(0x02, true), (0x02, false)]);
        assert_eq!(keystroke('0'), [(0x0B, true), (0x0B, false)]);
        assert_eq!(keystroke('\r'), [(0x1C, true), (0x1C, false)]);
        assert_eq!(keystroke(' '), [(0x39, true), (0x39, false)]);
    }

    #[test]
    fn a_capital_or_ctrl_c_is_typed_with_another_key_held() {
        assert_eq!(
            keystroke('A'),
            [(0x2A, true), (0x1E, true), (0x1E, false), (0x2A, false)]
        );
        assert_eq!(
            keystroke('\x03'),
            [(0x1D, true), (0x2E, true), (0x2E, false), (0x1D, false)]
        );
    }

    #[test]
    #[should_panic(expected = "no key is known")]
    fn a_character_with_no_known_key_cannot_be_typed() {
        keystroke('~');
    }

    #[test]
    fn typed_keys_reach_the_program() {
        // MOV AH, 07h / INT 21h / MOV AH, 4Ch / INT 21h: ends with
        // the key it read.
        let reads_a_key = [0xB4, 0x07, 0xCD, 0x21, 0xB4, 0x4C, 0xCD, 0x21];
        let mut guest = Guest::new(&[("KEY.COM", &reads_a_key)]);
        guest.type_text("k");
        assert_eq!(guest.run("KEY.COM", ""), Ok(Some(b'k')));
    }

    #[test]
    fn a_file_on_the_drive_can_be_read_from_outside() {
        let mut guest = Guest::new(&[("DIR\\NOTES.TXT", b"some notes")]);
        assert_eq!(guest.file("DIR\\NOTES.TXT").unwrap(), b"some notes");
        assert_eq!(guest.file("MISSING.TXT"), None);
        assert_eq!(guest.file("DIR"), None);
    }

    #[test]
    fn the_screen_starts_out_empty() {
        let mut guest = Guest::new(&[("SEVEN.COM", &ENDS_WITH_7)]);
        guest.run("SEVEN.COM", "").unwrap();
        assert_eq!(guest.row(0), "");
        assert!(guest.screen().is_empty());
    }
}
