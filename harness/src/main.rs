//! Runs a DOS program from a directory on this computer and reports
//! what it did.
//!
//! ```text
//! cargo run --release -p ferricdos-harness -- [options] <directory> <program> [arguments...]
//! ```
//!
//! The directory becomes drive C, and the program is a path on it.
//! Whatever comes after the program is its command line. The report
//! says how the program ended, shows the screen, and lists the
//! software interrupts the program called; see
//! [`session`](ferricdos_harness::session).
//!
//! The machine's clock is set to noon on the first day of 1990 and
//! moves only as the machine runs, so the same command gives the same
//! report every time.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::process::ExitCode;

use ferricdos::cpu::CpuModel;
use ferricdos::host::{DateTime, FixedClock, Host, HostDirectory};
use ferricdos::{Config, Emulator};
use ferricdos_harness::keys;
use ferricdos_harness::session::{self, Options, Outcome};
use ferricdos_harness::wav;

const USAGE: &str = "\
Runs a DOS program and reports what it did.

Usage: ferricdos-harness [options] <directory> <program> [arguments...]

  <directory>   a directory on this computer, which becomes drive C
  <program>     the program to run, as a path on drive C
  [arguments]   the program's command line

Options, which come before the directory:

  --keys <script>    keys to type at the program, such as
                     'dir{enter}{wait 70}{f1}{ctrl-c}{alt-x}{screen}'
                     {hold right} puts a key down and {release right}
                     lets it up; {mouse 10 -5} moves the mouse and
                     {click left} clicks a button
                     {wait N} lets N frames go by; {screen} shows the
                     screen as it is at that point
  --frames <count>   give up after this many frames (default 700,
                     which is about ten seconds)
  --pace <frames>    frames from one keystroke to the next (default 4)
  --calls <count>    list this many of the program's last interrupt
                     calls (default 16)
  --cpu <model>      8088 (the default), 80186 or 80286
  --extended <kb>    how much memory an 80286 has above the first
                     megabyte, in kilobytes (default 15360, the most)
  --no-ansi          run without the ANSI console driver, as on a PC
                     that has not loaded ANSI.SYS
  --no-mouse         run without a mouse or its driver
  --read-only        do not let the program change the directory
  --picture <file>   save the last frame drawn as a PPM picture
  --sound <file>     save the sound the program made as a WAV file
  --help             show this
";

/// When the machine is switched on.
const NOW: DateTime = DateTime {
    year: 1990,
    month: 1,
    day: 1,
    hour: 12,
    minute: 0,
    second: 0,
    hundredths: 0,
};

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    directory: String,
    program: String,
    arguments: String,
    options: Options,
    cpu_model: CpuModel,
    extended_memory_kb: u32,
    read_only: bool,
    ansi: bool,
    mouse: bool,
    picture: Option<String>,
    sound: Option<String>,
}

/// Reads the command line. `Ok(None)` means it asked for the usage.
fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Option<Request>, String> {
    let mut arguments = arguments.into_iter();
    let mut options = Options::default();
    let mut cpu_model = CpuModel::default();
    let mut extended_memory_kb = Config::default().extended_memory_kb;
    let mut read_only = false;
    let mut ansi = true;
    let mut mouse = true;
    let mut picture = None;
    let mut sound = None;

    let directory = loop {
        let Some(argument) = arguments.next() else {
            return Err("no directory was named".to_string());
        };
        let mut value = |what: &str| {
            arguments
                .next()
                .ok_or_else(|| format!("{argument} needs {what} after it"))
        };
        match argument.as_str() {
            "--help" | "-h" => return Ok(None),
            "--keys" => options.script = keys::script(&value("a script")?)?,
            "--frames" => options.frames = number(&argument, &value("a count")?)?,
            "--pace" => options.pace = number(&argument, &value("a count")?)?,
            "--calls" => options.calls = number(&argument, &value("a count")?)? as usize,
            "--cpu" => {
                cpu_model = match value("a model")?.as_str() {
                    "8088" => CpuModel::Intel8088,
                    "80186" | "186" => CpuModel::Intel80186,
                    "80286" | "286" => CpuModel::Intel80286,
                    other => return Err(format!("{other} is not a processor I have")),
                }
            }
            "--extended" => extended_memory_kb = number(&argument, &value("a size")?)?,
            "--read-only" => read_only = true,
            "--no-ansi" => ansi = false,
            "--no-mouse" => mouse = false,
            "--picture" => picture = Some(value("a file name")?),
            "--sound" => sound = Some(value("a file name")?),
            option if option.starts_with("--") => {
                return Err(format!("{option} is not an option I know"));
            }
            _ => break argument,
        }
    };
    let program = arguments
        .next()
        .ok_or_else(|| "no program was named".to_string())?;
    let arguments: Vec<String> = arguments.collect();

    Ok(Some(Request {
        directory,
        program,
        arguments: arguments.join(" "),
        options,
        cpu_model,
        extended_memory_kb,
        read_only,
        ansi,
        mouse,
        picture,
        sound,
    }))
}

/// The number given to an option.
fn number(option: &str, text: &str) -> Result<u32, String> {
    text.parse()
        .map_err(|_| format!("{option} needs a number, and {text} is not one"))
}

/// Writes the picture the machine last drew as a binary PPM: a short
/// text header, then a red, a green and a blue byte for every dot.
fn save_picture(emu: &Emulator, path: &str) -> io::Result<()> {
    let (width, height) = emu.frame_size();
    let mut file = BufWriter::new(File::create(path)?);
    write!(file, "P6\n{width} {height}\n255\n")?;
    for dot in emu.framebuffer() {
        let [blue, green, red, _alpha] = dot.to_le_bytes();
        file.write_all(&[red, green, blue])?;
    }
    file.flush()
}

/// Writes the sound of a run as a WAV file.
fn save_sound(report: &session::Report, path: &str) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(path)?);
    wav::write(&mut file, report.sample_rate, &report.sound)?;
    file.flush()
}

fn run(request: &Request) -> Result<Outcome, String> {
    let mut drive = HostDirectory::new(&request.directory)
        .map_err(|error| format!("{} cannot be a drive: {error}", request.directory))?;
    if request.read_only {
        drive = drive.read_only();
    }
    let mut host = Host::new(Box::new(FixedClock(NOW)));
    host.mount('C', Box::new(drive))
        .expect("C is a drive letter");

    let config = Config {
        cpu_model: request.cpu_model,
        extended_memory_kb: request.extended_memory_kb,
        ansi: request.ansi,
        mouse: request.mouse,
        ..Config::default()
    };
    let mut emu = Emulator::with_host(config, host);
    let report = session::run(
        &mut emu,
        &request.program,
        &request.arguments,
        &request.options,
    )
    .map_err(|error| format!("DOS cannot run {}: {error}", request.program))?;
    print!("{report}");

    if let Some(path) = &request.picture {
        save_picture(&emu, path).map_err(|error| format!("{path} cannot be saved: {error}"))?;
        println!("\nThe picture is in {path}.");
    }
    if let Some(path) = &request.sound {
        save_sound(&report, path).map_err(|error| format!("{path} cannot be saved: {error}"))?;
        println!("\nThe sound is in {path}.");
    }
    Ok(report.outcome)
}

fn main() -> ExitCode {
    let request = match parse(std::env::args().skip(1)) {
        Ok(Some(request)) => request,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(problem) => {
            eprintln!("{problem}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&request) {
        Ok(Outcome::Ended(_)) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &[&str]) -> Result<Option<Request>, String> {
        parse(line.iter().map(|word| word.to_string()))
    }

    #[test]
    fn a_directory_and_a_program_are_enough() {
        let request = parsed(&["games", "ROGUE.EXE"]).unwrap().unwrap();
        assert_eq!(request.directory, "games");
        assert_eq!(request.program, "ROGUE.EXE");
        assert_eq!(request.arguments, "");
        assert_eq!(request.options, Options::default());
        assert_eq!(request.cpu_model, CpuModel::Intel8088);
        assert!(!request.read_only);
        assert!(request.ansi);
        assert!(request.mouse);
        assert_eq!(request.picture, None);
        assert_eq!(request.sound, None);
    }

    #[test]
    fn what_follows_the_program_is_its_command_line() {
        let request = parsed(&["tools", "FIND.EXE", "/N", "--frames", "A.TXT"])
            .unwrap()
            .unwrap();
        assert_eq!(request.arguments, "/N --frames A.TXT");
        assert_eq!(request.options.frames, Options::default().frames);
    }

    #[test]
    fn options_come_before_the_directory() {
        let request = parsed(&[
            "--frames",
            "70",
            "--pace",
            "2",
            "--calls",
            "200",
            "--keys",
            "y{enter}",
            "--cpu",
            "80186",
            "--read-only",
            "--no-ansi",
            "--no-mouse",
            "--picture",
            "out.ppm",
            "--sound",
            "out.wav",
            "games",
            "KROZ.EXE",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(request.options.frames, 70);
        assert_eq!(request.options.pace, 2);
        assert_eq!(request.options.calls, 200);
        assert_eq!(request.options.script.len(), 2);
        assert_eq!(request.cpu_model, CpuModel::Intel80186);
        assert!(request.read_only);
        assert!(!request.ansi);
        assert!(!request.mouse);
        assert_eq!(request.picture.as_deref(), Some("out.ppm"));
        assert_eq!(request.sound.as_deref(), Some("out.wav"));
    }

    #[test]
    fn asking_for_help_is_not_a_mistake() {
        assert_eq!(parsed(&["--help"]), Ok(None));
    }

    #[test]
    fn a_command_line_that_cannot_be_read_says_why() {
        assert!(parsed(&[]).unwrap_err().contains("no directory"));
        assert!(parsed(&["games"]).unwrap_err().contains("no program"));
        assert!(parsed(&["--frames"]).unwrap_err().contains("needs a count"));
        assert!(
            parsed(&["--frames", "lots", "games", "A.COM"])
                .unwrap_err()
                .contains("lots is not one")
        );
        assert!(
            parsed(&["--bogus", "games", "A.COM"])
                .unwrap_err()
                .contains("not an option")
        );
        for name in ["80286", "286"] {
            let request = parsed(&["--cpu", name, "games", "A.COM"]).unwrap().unwrap();
            assert_eq!(request.cpu_model, CpuModel::Intel80286);
        }
        let request = parsed(&["--extended", "384", "games", "A.COM"]);
        assert_eq!(request.unwrap().unwrap().extended_memory_kb, 384);
        let request = parsed(&["games", "A.COM"]).unwrap().unwrap();
        assert_eq!(request.extended_memory_kb, 15_360);
        assert!(
            parsed(&["--cpu", "386", "games", "A.COM"])
                .unwrap_err()
                .contains("not a processor")
        );
        assert!(
            parsed(&["--keys", "{bogus}", "games", "A.COM"])
                .unwrap_err()
                .contains("not a key")
        );
    }
}
