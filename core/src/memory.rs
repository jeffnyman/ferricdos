//! Guest memory.
//!
//! An 8086-family processor in real mode forms a 20-bit physical address by
//! shifting a segment left four bits and adding an offset, as described in
//! the memory segmentation chapter of Intel's iAPX 86/88, 186/188 User's
//! Manual. With only 20 address lines, anything carried past bit 19 is lost
//! and the address wraps around to the bottom of memory.
//!
//! Not all of that megabyte is memory a program can change. On a PC the
//! top of it holds ROM, the chips with the machine's built-in software.
//! The processor reads ROM like any other memory, and writing to it does
//! nothing at all. The memory map in IBM's Technical Reference for the
//! Personal Computer XT puts the system's ROM in the last 64 KB, from
//! `F0000` up.

/// The size of the real-mode address space: one megabyte.
pub const ADDRESS_SPACE: usize = 1 << 20;

const ADDRESS_MASK: u32 = (1 << 20) - 1;

/// Turns a segment and an offset into a physical address.
pub fn physical_address(segment: u16, offset: u16) -> u32 {
    ((u32::from(segment) << 4) + u32::from(offset)) & ADDRESS_MASK
}

/// The first megabyte of memory.
#[derive(Clone, PartialEq, Eq)]
pub struct Memory {
    ram: Vec<u8>,
    /// Where ROM starts. From here to the top, writes are ignored. With
    /// no ROM this is the size of the address space, past every address.
    rom_start: usize,
}

impl Memory {
    /// Creates a megabyte of memory, filled with zeros.
    pub fn new() -> Self {
        Self {
            ram: vec![0; ADDRESS_SPACE],
            rom_start: ADDRESS_SPACE,
        }
    }

    /// Makes everything from a physical address to the top of memory
    /// read-only, as ROM is.
    ///
    /// From then on [`write_u8`](Self::write_u8) and
    /// [`write_u16`](Self::write_u16) leave those bytes alone. Only
    /// [`load`](Self::load) still changes them.
    pub fn set_rom_start(&mut self, address: u32) {
        self.rom_start = Self::index(address);
    }

    /// Reads the byte at a physical address. Addresses wrap at one megabyte.
    pub fn read_u8(&self, address: u32) -> u8 {
        self.ram[Self::index(address)]
    }

    /// Writes the byte at a physical address. Addresses wrap at one megabyte.
    ///
    /// A write to ROM is ignored, which is what the hardware does with
    /// one.
    pub fn write_u8(&mut self, address: u32, value: u8) {
        let index = Self::index(address);
        if index < self.rom_start {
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
            self.ram[Self::index(address)] = byte;
            address = address.wrapping_add(1);
        }
    }

    fn index(address: u32) -> usize {
        (address & ADDRESS_MASK) as usize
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
}
