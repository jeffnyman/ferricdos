//! Guest memory.
//!
//! An 8086-family processor in real mode forms a 20-bit physical address by
//! shifting a segment left four bits and adding an offset, as described in
//! the memory segmentation chapter of Intel's iAPX 86/88, 186/188 User's
//! Manual. With only 20 address lines, anything carried past bit 19 is lost
//! and the address wraps around to the bottom of memory.
//!
//! The 80286 has 24 address lines and reaches sixteen megabytes. In
//! real mode it forms an address the same way, but nothing is lost:
//! a segment of `FFFF` and a large offset reach almost 64 KB past the
//! first megabyte. Programs written for the older processors had come
//! to count on the wrap, so the PC AT put a gate on address line 20
//! (counting from zero), the first one the 8088 did not have. With
//! the gate closed, line 20 is held low and addresses wrap at one
//! megabyte as they always had. The gate is described in IBM's
//! Technical Reference for the Personal Computer AT.
//!
//! Not all of that megabyte is memory a program can change. On a PC the
//! top of it holds ROM, the chips with the machine's built-in software.
//! The processor reads ROM like any other memory, and writing to it does
//! nothing at all. The memory map in IBM's Technical Reference for the
//! Personal Computer XT puts the system's ROM in the last 64 KB, from
//! `F0000` up.

//!
//! One more part is not ordinary memory. The video adapter's memory
//! appears from `A0000` to `BFFFF`, and in some of its modes a read or
//! a write there goes through the adapter's own logic; see
//! [`planes`](crate::vga::planes).

use crate::vga::planes::{Access, VideoMemory};

/// The size of the real-mode address space: one megabyte.
pub const ADDRESS_SPACE: usize = 1 << 20;

const ADDRESS_MASK: u32 = (1 << 20) - 1;

/// Address line 20, the one the PC AT's gate holds low.
const LINE_20: u32 = 1 << 20;

/// Turns a segment and an offset into a physical address in the first
/// megabyte, wrapping at the top of it as an 8088 does.
pub fn physical_address(segment: u16, offset: u16) -> u32 {
    linear_address(segment, offset) & ADDRESS_MASK
}

/// Turns a segment and an offset into an address without wrapping at
/// one megabyte. This is what the processor puts on its address
/// lines. Whether there are enough lines to carry it, and whether
/// line 20 is let through, is up to [`Memory`].
pub fn linear_address(segment: u16, offset: u16) -> u32 {
    (u32::from(segment) << 4) + u32::from(offset)
}

/// The machine's memory.
#[derive(Clone, PartialEq, Eq)]
pub struct Memory {
    ram: Vec<u8>,
    /// Which bits of an address count. Every bit above the last
    /// address line is clear, and bit 20 is clear while the gate on
    /// that line is closed.
    address_mask: u32,
    /// Where ROM starts. From here to the top of the first megabyte,
    /// writes are ignored. With no ROM this is one megabyte, past
    /// every address that could be ROM.
    rom_start: usize,
    /// The video adapter's own memory, which takes the place of part
    /// of the address space while the adapter is in one of the EGA's
    /// or VGA's graphics modes.
    video: VideoMemory,
}

impl Memory {
    /// Creates a megabyte of memory, filled with zeros, on twenty
    /// address lines: the memory of an 8088.
    pub fn new() -> Self {
        Self::with_megabytes(1)
    }

    /// Creates memory of a size in megabytes, filled with zeros, on
    /// as many address lines as it takes to reach all of it. The size
    /// is rounded up to a power of two, and is at least one megabyte
    /// and at most sixteen.
    ///
    /// With more than one megabyte there is a gate on address line
    /// 20, and it starts out closed: addresses wrap at one megabyte
    /// until [`set_line_20`](Self::set_line_20) opens it.
    pub fn with_megabytes(megabytes: usize) -> Self {
        let size = megabytes.clamp(1, 16).next_power_of_two() * ADDRESS_SPACE;
        Self {
            ram: vec![0; size],
            address_mask: (size as u32 - 1) & !LINE_20 | ADDRESS_MASK,
            rom_start: ADDRESS_SPACE,
            video: VideoMemory::new(),
        }
    }

    /// Opens or closes the gate on address line 20. Closed, every
    /// address has that bit taken as zero. A machine with one
    /// megabyte has no such line and nothing changes.
    pub fn set_line_20(&mut self, open: bool) {
        if self.ram.len() <= ADDRESS_SPACE {
            return;
        }
        if open {
            self.address_mask |= LINE_20;
        } else {
            self.address_mask &= !LINE_20;
        }
    }

    /// Whether the gate on address line 20 is open.
    pub fn line_20(&self) -> bool {
        self.address_mask & LINE_20 != 0
    }

    /// Tells video memory how the adapter's registers are set. The
    /// registers are behind the ports, where memory cannot see them,
    /// so the machine passes the settings on whenever they may have
    /// changed.
    pub fn set_video_access(&mut self, access: Access) {
        self.video.set_access(access);
    }

    /// Empties the video adapter's own memory, as setting a graphics
    /// mode does.
    pub fn clear_video(&mut self) {
        self.video.clear();
    }

    /// The video adapter's memory, for drawing the picture from.
    pub fn video(&self) -> &VideoMemory {
        &self.video
    }

    /// The video adapter's memory, for the BIOS to draw in.
    pub fn video_mut(&mut self) -> &mut VideoMemory {
        &mut self.video
    }

    /// Makes everything from a physical address to the top of memory
    /// read-only, as ROM is.
    ///
    /// From then on [`write_u8`](Self::write_u8) and
    /// [`write_u16`](Self::write_u16) leave those bytes alone. Only
    /// [`load`](Self::load) still changes them.
    pub fn set_rom_start(&mut self, address: u32) {
        self.rom_start = (address & ADDRESS_MASK) as usize;
    }

    /// Reads the byte at a physical address. Addresses wrap at the
    /// top of what the address lines reach.
    ///
    /// While the video adapter is in a graphics mode that uses its
    /// planes, an address in its window reads from those, by the
    /// adapter's rules.
    pub fn read_u8(&self, address: u32) -> u8 {
        let address = address & self.address_mask;
        if self.video.claims(address) {
            return self.video.read(address);
        }
        self.ram[address as usize]
    }

    /// Writes the byte at a physical address. Addresses wrap as for
    /// a read.
    ///
    /// A write to ROM is ignored, which is what the hardware does with
    /// one.
    pub fn write_u8(&mut self, address: u32, value: u8) {
        let address = address & self.address_mask;
        if self.video.claims(address) {
            return self.video.write(address, value);
        }
        let index = address as usize;
        if !(self.rom_start..ADDRESS_SPACE).contains(&index) {
            self.ram[index] = value;
        }
    }

    /// Reads a little-endian word. The second byte wraps like any other.
    pub fn read_u16(&self, address: u32) -> u16 {
        u16::from_le_bytes([self.read_u8(address), self.read_u8(address.wrapping_add(1))])
    }

    /// Writes a little-endian word. The second byte wraps like any other.
    pub fn write_u16(&mut self, address: u32, value: u16) {
        let [low, high] = value.to_le_bytes();
        self.write_u8(address, low);
        self.write_u8(address.wrapping_add(1), high);
    }

    /// Copies bytes into memory starting at a physical address.
    ///
    /// This is not something the processor does. It is how memory gets
    /// its contents from outside the machine, so it writes to ROM as
    /// readily as anywhere else. That is how a ROM gets its contents in
    /// the first place.
    pub fn load(&mut self, address: u32, bytes: &[u8]) {
        let mut address = address;
        for &byte in bytes {
            self.ram[(address & self.address_mask) as usize] = byte;
            address = address.wrapping_add(1);
        }
    }
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Memory {
    // A megabyte of bytes is not a useful thing to print.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Memory")
            .field("size", &self.ram.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_is_shifted_four_bits_and_added_to_the_offset() {
        assert_eq!(physical_address(0x1234, 0x0005), 0x12345);
        assert_eq!(physical_address(0xFFFF, 0x0000), 0xFFFF0);
    }

    #[test]
    fn addresses_past_one_megabyte_wrap_to_the_bottom() {
        // FFFF:0010 is one byte past the top of the address space.
        assert_eq!(physical_address(0xFFFF, 0x0010), 0x00000);
        assert_eq!(physical_address(0xFFFF, 0xFFFF), 0x0FFEF);
    }

    #[test]
    fn memory_starts_out_zeroed() {
        let mem = Memory::new();
        assert_eq!(mem.read_u8(0), 0);
        assert_eq!(mem.read_u8(0xFFFFF), 0);
    }

    #[test]
    fn bytes_read_back_as_written() {
        let mut mem = Memory::new();
        mem.write_u8(0x12345, 0xAB);
        assert_eq!(mem.read_u8(0x12345), 0xAB);
    }

    #[test]
    fn words_are_stored_low_byte_first() {
        let mut mem = Memory::new();
        mem.write_u16(0x00400, 0xBEEF);
        assert_eq!(mem.read_u8(0x00400), 0xEF);
        assert_eq!(mem.read_u8(0x00401), 0xBE);
        assert_eq!(mem.read_u16(0x00400), 0xBEEF);
    }

    #[test]
    fn writes_to_rom_are_ignored() {
        let mut mem = Memory::new();
        mem.set_rom_start(0xF0000);

        mem.write_u8(0xF0000, 0xAB);
        mem.write_u16(0xFFFF0, 0x1234);

        assert_eq!(mem.read_u8(0xF0000), 0);
        assert_eq!(mem.read_u16(0xFFFF0), 0);
    }

    #[test]
    fn memory_below_rom_is_still_writable() {
        let mut mem = Memory::new();
        mem.set_rom_start(0xF0000);

        mem.write_u8(0xEFFFF, 0xAB);

        assert_eq!(mem.read_u8(0xEFFFF), 0xAB);
    }

    #[test]
    fn a_word_written_across_the_start_of_rom_keeps_only_its_low_half() {
        let mut mem = Memory::new();
        mem.set_rom_start(0xF0000);

        mem.write_u16(0xEFFFF, 0x1234);

        assert_eq!(mem.read_u8(0xEFFFF), 0x34);
        assert_eq!(mem.read_u8(0xF0000), 0x00);
    }

    #[test]
    fn loading_fills_rom_even_after_it_is_read_only() {
        let mut mem = Memory::new();
        mem.set_rom_start(0xF0000);

        mem.load(0xFFFF0, &[0xEA, 0x5B]);

        assert_eq!(mem.read_u8(0xFFFF0), 0xEA);
        assert_eq!(mem.read_u8(0xFFFF1), 0x5B);
    }

    #[test]
    fn byte_addresses_above_twenty_bits_wrap() {
        let mut mem = Memory::new();
        mem.write_u8(0x10_0005, 0x77);
        assert_eq!(mem.read_u8(0x00005), 0x77);
    }

    #[test]
    fn a_word_at_the_last_byte_wraps_its_high_half_to_address_zero() {
        let mut mem = Memory::new();
        mem.write_u16(0xFFFFF, 0x1234);
        assert_eq!(mem.read_u8(0xFFFFF), 0x34);
        assert_eq!(mem.read_u8(0x00000), 0x12);
        assert_eq!(mem.read_u16(0xFFFFF), 0x1234);
    }

    #[test]
    fn load_copies_a_block_and_wraps_at_the_top() {
        let mut mem = Memory::new();
        mem.load(0xFFFFE, &[1, 2, 3, 4]);
        assert_eq!(mem.read_u8(0xFFFFE), 1);
        assert_eq!(mem.read_u8(0xFFFFF), 2);
        assert_eq!(mem.read_u8(0x00000), 3);
        assert_eq!(mem.read_u8(0x00001), 4);
    }

    // --- Video memory ------------------------------------------------------

    /// The settings of a sixteen-color graphics mode.
    fn planar() -> Access {
        Access {
            planar: true,
            plane_mask: 0b1111,
            bit_mask: 0xFF,
            ..Access::default()
        }
    }

    #[test]
    fn the_video_window_is_ordinary_memory_until_the_planes_are_in_use() {
        let mut mem = Memory::new();
        mem.write_u8(0xA0000, 0x12);
        mem.write_u8(0xB8000, 0x34);
        assert_eq!(mem.read_u8(0xA0000), 0x12);
        assert_eq!(mem.read_u8(0xB8000), 0x34);
        assert!(mem.video().plane(0).is_empty());
    }

    #[test]
    fn in_a_planar_mode_the_window_goes_through_the_adapter() {
        let mut mem = Memory::new();
        mem.set_video_access(Access {
            plane_mask: 0b0100,
            read_plane: 2,
            ..planar()
        });
        mem.write_u8(0xA0010, 0x5A);
        assert_eq!(mem.video().plane(2)[0x10], 0x5A);
        assert_eq!(mem.video().plane(0)[0x10], 0x00);
        assert_eq!(mem.read_u8(0xA0010), 0x5A);

        // Memory on either side of the window is as it ever was.
        mem.write_u8(0x9FFFF, 0x11);
        mem.write_u8(0xB0000, 0x22);
        assert_eq!(mem.read_u8(0x9FFFF), 0x11);
        assert_eq!(mem.read_u8(0xB0000), 0x22);
    }

    #[test]
    fn what_was_in_the_window_before_is_there_again_afterward() {
        let mut mem = Memory::new();
        mem.write_u8(0xA0000, 0x77);
        mem.set_video_access(planar());
        mem.write_u8(0xA0000, 0x01);
        mem.set_video_access(Access::default());
        // Not what a real card does, where it is all one memory, and
        // nothing a program can rely on either way.
        assert_eq!(mem.read_u8(0xA0000), 0x77);
    }

    #[test]
    fn a_word_in_the_window_is_two_bytes_through_the_adapter() {
        let mut mem = Memory::new();
        mem.set_video_access(Access {
            chain_4: true,
            ..planar()
        });
        mem.write_u16(0xA0002, 0xBEEF);
        assert_eq!(mem.read_u16(0xA0002), 0xBEEF);
        assert_eq!(mem.video().plane(2)[0], 0xEF);
        assert_eq!(mem.video().plane(3)[0], 0xBE);
    }

    #[test]
    fn a_linear_address_is_not_wrapped() {
        assert_eq!(linear_address(0x1234, 0x0005), 0x12345);
        assert_eq!(linear_address(0xFFFF, 0x0010), 0x100000);
        assert_eq!(linear_address(0xFFFF, 0xFFFF), 0x10FFEF);
    }

    #[test]
    fn one_megabyte_has_no_line_20_to_open() {
        let mut mem = Memory::new();
        mem.set_line_20(true);
        assert!(!mem.line_20());

        mem.write_u8(0x100000, 0x42);
        assert_eq!(mem.read_u8(0x000000), 0x42);
    }

    #[test]
    fn more_memory_starts_with_line_20_closed() {
        let mut mem = Memory::with_megabytes(16);
        assert!(!mem.line_20());

        // The megabyte above the first is the first one over again.
        mem.write_u8(0x100000, 0x42);
        assert_eq!(mem.read_u8(0x000000), 0x42);
        // Only that one line is held. The megabyte after is its own.
        mem.write_u8(0x200000, 0x43);
        assert_eq!(mem.read_u8(0x000000), 0x42);
        assert_eq!(mem.read_u8(0x300000), 0x43);
    }

    #[test]
    fn opening_line_20_reaches_the_memory_above_a_megabyte() {
        let mut mem = Memory::with_megabytes(16);
        mem.set_line_20(true);
        assert!(mem.line_20());

        mem.write_u8(0x100000, 0x42);
        assert_eq!(mem.read_u8(0x100000), 0x42);
        assert_eq!(mem.read_u8(0x000000), 0x00);
        mem.write_u16(0xFFFFFF, 0xBEEF);
        assert_eq!(mem.read_u8(0xFFFFFF), 0xEF);
        assert_eq!(mem.read_u8(0x000000), 0xBE);

        // Closing it again hides that memory without losing it.
        mem.set_line_20(false);
        assert_eq!(mem.read_u8(0x100000), 0xBE);
        mem.set_line_20(true);
        assert_eq!(mem.read_u8(0x100000), 0x42);
    }

    #[test]
    fn a_size_is_rounded_up_to_what_address_lines_can_reach() {
        // Three megabytes take the lines of four.
        let mut mem = Memory::with_megabytes(3);
        mem.set_line_20(true);
        mem.write_u8(0x3FFFFF, 0x42);
        assert_eq!(mem.read_u8(0x3FFFFF), 0x42);
        mem.write_u8(0x400000, 0x43);
        assert_eq!(mem.read_u8(0x000000), 0x43);
    }

    #[test]
    fn rom_is_only_in_the_first_megabyte() {
        let mut mem = Memory::with_megabytes(2);
        mem.set_line_20(true);
        mem.set_rom_start(0xF0000);

        mem.write_u8(0x0F0000, 0x42);
        assert_eq!(mem.read_u8(0x0F0000), 0x00);
        mem.write_u8(0x1F0000, 0x42);
        assert_eq!(mem.read_u8(0x1F0000), 0x42);
    }

    #[test]
    fn the_video_window_is_only_in_the_first_megabyte() {
        let mut mem = Memory::with_megabytes(2);
        mem.set_line_20(true);
        mem.set_video_access(planar());
        mem.write_u8(0x1A_0000, 0x42);
        assert_eq!(mem.read_u8(0x1A_0000), 0x42);
        assert!(mem.video().plane(0).iter().all(|&byte| byte == 0));
    }

    #[test]
    fn an_address_past_a_megabyte_wraps_into_the_window() {
        let mut mem = Memory::new();
        mem.set_video_access(planar());
        mem.write_u8(0x1A_0000, 0x42);
        assert_eq!(mem.video().plane(0)[0], 0x42);
    }
}
