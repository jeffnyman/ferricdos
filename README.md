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

On top of that there is the start of a DOS. It can load a `.COM` program
from a drive, hand it a command line and memory, and take the machine back
when the program ends. The program can print, read keys, and read a line
of typing through DOS, and Ctrl-C stops it. It can open, create, read,
write, rename, and delete files on its drives, make and list
directories, and ask the date and time. A drive is either a directory on
the host or a set of files held in memory. The clock is set once from a
time the frontend supplies and then keeps the machine's own time.

What it cannot do yet is run a program you would recognize, because only
`.COM` programs load, and nearly everything worth running is an `.EXE`.
Those come next, along with a program starting another.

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

## License

MIT. See [LICENSE](LICENSE).
