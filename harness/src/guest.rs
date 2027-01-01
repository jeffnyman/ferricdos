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
use ferricdos::{Config, Emulator, MouseButton};

use crate::keys::{self, KeyEvent};
use crate::screen;

/// How many frames a program gets before the test gives up on it:
/// about ten seconds of the machine's time.
const FRAME_LIMIT: u32 = 700;

/// The scan code of F1, for tests that want a key with no character.
pub use crate::keys::F1;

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
        Guest::with_config(Config::default(), now, files)
    }

    /// Builds the same machine with settings of the test's choosing,
    /// such as a DOS without the ANSI driver.
    ///
    /// # Panics
    ///
    /// Panics if a path is not one DOS could hold.
    pub fn with_config(config: Config, now: DateTime, files: &[(&str, &[u8])]) -> Guest {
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
            emu: Emulator::with_host(config, host),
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
    /// The text can hold anything [`keys::keystroke`] knows the key
    /// for: the characters on a US keyboard, and a few control
    /// characters such as `\r` for Enter and `\x03` for Ctrl-C.
    ///
    /// # Panics
    ///
    /// Panics on a character it does not know the key for.
    pub fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            let keys = keys::keystroke(character)
                .unwrap_or_else(|| panic!("no key is known for {character:?}"));
            self.typing.push_back(keys);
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
    /// The PC's own characters, such as the pieces boxes are drawn
    /// with, come back as the Unicode characters that look like them.
    pub fn row(&self, row: u32) -> String {
        screen::row(self.emu.mem(), row)
    }

    /// The whole screen as text, down to the last row with anything on
    /// it.
    pub fn screen(&self) -> Vec<String> {
        screen::rows(self.emu.mem())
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

    /// Moves the mouse: `dx` mickeys to the right and `dy` down.
    pub fn move_mouse(&mut self, dx: i16, dy: i16) {
        self.emu.mouse_motion(dx, dy);
    }

    /// Puts a button of the mouse down or lets it up.
    pub fn mouse_button(&mut self, button: MouseButton, pressed: bool) {
        self.emu.mouse_button(button, pressed);
    }

    /// All the sound the machine has made since this was last asked
    /// for, as samples: left, right, left, right.
    pub fn audio(&mut self) -> Vec<i16> {
        let mut samples = vec![0; self.emu.audio_available() * 2];
        self.emu.drain_audio(&mut samples);
        samples
    }

    /// The machine itself, for a test that wants to look closer.
    pub fn emulator(&self) -> &Emulator {
        &self.emu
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
    #[should_panic(expected = "no key is known")]
    fn a_character_with_no_known_key_cannot_be_typed() {
        Guest::new(&[]).type_text("é");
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
