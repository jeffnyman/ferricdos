# FerricDOS

FerricDOS is a headless MS-DOS / x86 emulation core written in Rust.

"Headless" is the important word. The core emulates a PC and nothing else: it
opens no window, plays no sound, and never runs a loop of its own. A frontend
asks it to advance by a frame or by a number of CPU cycles, then reads back
the picture and the audio that resulted. That keeps the emulation
deterministic and easy to test, and it means any frontend, in any language,
can sit on top of it.

## Layout

- `core/` is the emulation core, published as the `ferricdos` crate.
- `ffi/` wraps the core in a C ABI so that non-Rust frontends can use it.
- `harness/` is a headless test harness for running guest programs.

## Status

The 8088 processor is complete. Every instruction is checked by a runner
that compares the processor against tests recorded from a real chip, and
it passes all of them. That includes the behavior Intel never documented:
the unofficial opcodes, and the flags the manual calls undefined.

The instructions the 80186 added are there too, for when the processor is
set to be one. No hardware-recorded tests back those yet, so they rest on
Intel's manual and on unit tests.

Around the processor there is a megabyte of memory, an interrupt
controller, a timer, a keyboard, a video adapter that draws 80 columns of
text, and a BIOS that sets them up, keeps the time of day, turns key
presses into typing, and puts text on the screen.

On top of that there is a DOS. It can load a `.COM` or an `.EXE` program
from a drive, hand it a command line and memory, and take the machine back
when the program ends. A program can start another and wait for it. The
program can print, read keys, and read a line
of typing through DOS, and Ctrl-C stops it. It can open, create, read,
write, rename, and delete files on its drives, make and list
directories, and ask the date and time. A drive is either a directory on
the host or a set of files held in memory. The clock is set once from a
time the frontend supplies and then keeps the machine's own time.

DOS also has an ANSI console driver, the part `ANSI.SYS` plays on a PC, so
a program can move the cursor and set colors by printing escape sequences.
A frontend can leave it out.

That is enough DOS for a program that keeps to text. Most of the testing
is still done with small programs written for the purpose. A few programs
from the period have run, an assembler and a text adventure among them,
and that is a small sample, so expect the next one to find something
missing. Known gaps are the old file control block functions, programs
that stay in memory after they end, and a command interpreter: the
frontend names the program to run.

What comes next is graphics, the modes games draw in, and the PC speaker.

## A clean-room implementation

FerricDOS is written from processor manuals, hardware datasheets, and
published DOS and BIOS references. It is not a port of any existing emulator
and contains no code from one.

## Building

```
cargo build --workspace
cargo test --workspace
```

## Testing against real hardware

The processor is checked against the
[SingleStepTests 8088 suite](https://github.com/SingleStepTests/8088), a set
of tests captured from a physical chip. Each one records the state of the
machine before an instruction and the state afterward.

The tests are not stored in this repository. Download them once with:

```
./scripts/fetch-testdata.sh
```

After that, `cargo test --workspace` includes them. To see the tally:

```
cargo test -p ferricdos-harness --test cpu_8088 -- --nocapture
```

Without the download, that test reports that it was skipped and passes.

## Running a DOS program

There is no frontend yet, but the test harness can run a program from a
directory on your computer and report what it did:

```
cargo run --release -p ferricdos-harness -- testdata/programs HELLO.COM
```

The directory becomes drive C. Anything after the program's name is its
command line. The report says how the program ended, shows the text on the
screen, and lists every software interrupt the program called, with the DOS
functions that failed marked. That list is how I find out what a program
needs that FerricDOS does not have yet.

Keys can be typed at the program, and the screen looked at along the way:

```
cargo run --release -p ferricdos-harness -- \
    --keys 'y{enter}{wait 70}{screen}{f1}{alt-x}' testdata/programs GAME.EXE
```

Run it with `--help` for the rest of the options. The `testdata` directory
is ignored by git, which makes it a good place to keep programs that are
not mine to share.

## License

MIT. See [LICENSE](LICENSE).
