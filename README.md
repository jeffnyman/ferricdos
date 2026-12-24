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

This is the very beginning. Nothing is emulated yet. The first goal is a
real-mode 8086 interpreter that passes tests recorded from real hardware.

## A clean-room implementation

FerricDOS is written from processor manuals, hardware datasheets, and
published DOS and BIOS references. It is not a port of any existing emulator
and contains no code from one.

## Building

```
cargo build --workspace
cargo test --workspace
```

## License

MIT. See [LICENSE](LICENSE).
