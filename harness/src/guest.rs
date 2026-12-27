//! Running a DOS program from start to finish.
//!
//! The unit tests in the core check one piece at a time. A [`Guest`]
//! checks that the pieces add up: it builds a whole machine with a
//! drive C, hands DOS a program, runs the machine until the program
//! ends, and lets a test look at what the program left behind: its
//! return code and what it put on the screen.
//!
//! Nothing here touches the host. The drive lives in memory and the
//! clock is stopped, so a test sees the same thing every time.

use ferricdos::host::{DosError, Host, MemoryDrive};
use ferricdos::{Config, Emulator};

/// How many frames a program gets before the test gives up on it:
/// about ten seconds of the machine's time.
const FRAME_LIMIT: u32 = 700;

/// Where the text on the screen is kept: two bytes for each of 80
/// columns by 25 rows, a character and then its color.
const TEXT_MEMORY: u32 = 0xB8000;
const COLUMNS: u32 = 80;
const ROWS: u32 = 25;

/// A machine with DOS and a drive C, for running programs on.
pub struct Guest {
    emu: Emulator,
}

impl Guest {
    /// Builds a machine whose drive C holds the given files, each a
    /// DOS path and its contents.
    ///
    /// # Panics
    ///
    /// Panics if a path is not one DOS could hold.
    pub fn new(files: &[(&str, &[u8])]) -> Guest {
        let mut drive = MemoryDrive::new();
        for (path, contents) in files {
            drive
                .insert(path, contents)
                .unwrap_or_else(|error| panic!("cannot put {path} on the drive: {error}"));
        }
        let mut host = Host::default();
        host.mount('C', Box::new(drive))
            .expect("C is a drive letter");
        Guest {
            emu: Emulator::with_host(Config::default(), host),
        }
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
            self.emu
                .step_frame()
                .unwrap_or_else(|error| panic!("{path} cannot go on: {error:?}"));
        }
        Ok(self.emu.exit_code())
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
        assert_eq!(guest.run_for("SPINS.COM", "", 5), Ok(None));
        assert_eq!(guest.emulator().frames(), 5);
    }

    #[test]
    fn a_program_dos_cannot_load_is_an_error() {
        let mut guest = Guest::new(&[]);
        assert_eq!(guest.run("MISSING.COM", ""), Err(DosError::FileNotFound));
    }

    #[test]
    fn the_screen_starts_out_empty() {
        let mut guest = Guest::new(&[("SEVEN.COM", &ENDS_WITH_7)]);
        guest.run("SEVEN.COM", "").unwrap();
        assert_eq!(guest.row(0), "");
        assert!(guest.screen().is_empty());
    }
}
