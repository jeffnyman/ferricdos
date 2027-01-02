//! FerricDOS: a headless, frontend-agnostic MS-DOS / x86 emulation core.
//!
//! The core only emulates. It opens no window, plays no audio, and runs no
//! main loop of its own. A frontend drives it one step at a time and reads
//! back the video and audio it produces.

pub mod a20;
pub mod cpu;
pub mod host;
pub mod io;
pub mod keyboard;
pub mod memory;
pub mod pic;
pub mod pit;
pub mod ppi;
pub mod rtc;
pub mod speaker;
pub mod vga;

mod bios;
mod dos;
mod emulator;
mod mouse;

pub use emulator::{Config, Emulator, Firmware};
pub use mouse::MouseButton;
