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

Most of the processor is built. It can move data, do arithmetic and logic,
multiply and divide, shift and rotate, use the stack, jump, call, return,
and handle interrupts. Every instruction is checked by a runner that
compares the processor against tests recorded from a real 8088, and the
large majority of those tests pass. The rest are for instructions that
are not written yet, chiefly the string instructions and port I/O. The
work from here is implementing those until all of the tests pass.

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

After that, `cargo test --workspace` includes them. To see the tally of
passed and not-yet-implemented tests:

```
cargo test -p ferricdos-harness --test cpu_8088 -- --nocapture
```

Without the download, that test reports that it was skipped and passes.

## License

MIT. See [LICENSE](LICENSE).
