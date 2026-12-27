//! The BIOS data area.
//!
//! The BIOS keeps what it knows in 256 bytes of ordinary memory at
//! segment `0040h`, right above the interrupt vectors. The layout is as
//! much a part of the interface as the interrupts are: plenty of
//! programs skip the BIOS call and read the answer straight out of
//! here, and a few write to it.
//!
//! The offsets follow the BIOS data area listing in IBM's Technical
//! Reference for the Personal Computer XT and the memory map in Ralf
//! Brown's Interrupt List.

use crate::memory::physical_address;

/// The segment the data area is addressed through.
pub(super) const SEGMENT: u16 = 0x0040;

/// How many bytes the data area takes up.
pub(super) const SIZE: u16 = 0x0100;

/// The equipment word: what hardware the machine has, one field per
/// kind.
pub(super) const EQUIPMENT: u16 = 0x0010;

/// How much memory the machine has, in kilobytes.
pub(super) const MEMORY_SIZE: u16 = 0x0013;

/// The keyboard flags: which of Shift, Ctrl, and Alt are down, and
/// which of the locks are on.
pub(super) const KEYBOARD_FLAGS: u16 = 0x0017;

/// More keyboard flags: which of the lock keys are down right now.
pub(super) const KEYBOARD_FLAGS_2: u16 = 0x0018;

/// Where in the keyboard buffer the next key to be read is, as an
/// offset into this segment.
pub(super) const KEYBOARD_HEAD: u16 = 0x001A;

/// Where in the keyboard buffer the next key to arrive will go. When
/// this equals the head, the buffer is empty.
pub(super) const KEYBOARD_TAIL: u16 = 0x001C;

/// The keyboard buffer itself: room for sixteen keys of two bytes each.
pub(super) const KEYBOARD_BUFFER: u16 = 0x001E;

/// One past the end of the keyboard buffer.
pub(super) const KEYBOARD_BUFFER_END: u16 = 0x003E;

/// The time of day, as the number of timer ticks since midnight. This
/// is a 32-bit count, low word first.
pub(super) const TICK_COUNT: u16 = 0x006C;

/// Set to one when the tick count passes midnight and starts over, so
/// that whoever keeps the date knows to move it on.
pub(super) const MIDNIGHT_FLAG: u16 = 0x0070;

/// Bit 7 is set when Ctrl-Break is pressed, and stays set until
/// something clears it.
pub(super) const BREAK_FLAG: u16 = 0x0071;

/// Where the keyboard buffer starts, for programs that would rather
/// look it up than assume.
pub(super) const KEYBOARD_BUFFER_START_POINTER: u16 = 0x0080;

/// Where the keyboard buffer ends, likewise.
pub(super) const KEYBOARD_BUFFER_END_POINTER: u16 = 0x0082;

/// The physical address of an offset into the data area.
pub(super) fn address(offset: u16) -> u32 {
    physical_address(SEGMENT, offset)
}
