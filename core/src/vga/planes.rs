//! The video adapter's memory in the graphics modes of the EGA and VGA.
//!
//! In text mode, and in the graphics modes that came from the older
//! CGA, video memory is what it looks like from the processor: bytes
//! at addresses. The EGA's sixteen-color modes are different. A dot
//! there has four bits, and the four are kept apart, in four *planes*
//! of memory that all sit at the same addresses. One byte of the
//! address space is eight dots, and behind it are four bytes, one in
//! each plane: the first holds the lowest bit of each of the eight
//! dots, the next the second bit, and so on.
//!
//! The processor has one byte to give and four to change, so the card
//! does the work in between. Reading an address copies all four bytes
//! into four *latches* on the card and hands back something made from
//! them. Writing combines the processor's byte with the latches, in a
//! way the graphics controller's registers choose, and stores the
//! result in whichever planes the sequencer's map mask allows. A
//! program draws by setting those registers up and then writing
//! almost anything.
//!
//! This follows the description of the graphics controller and the
//! sequencer in the IBM VGA technical reference (the "Graphics
//! Controller Registers" and "Sequencer Registers" sections), which
//! the FreeVGA project's "Hardware Level VGA and SVGA Video
//! Programming Information Page" restates register by register.
//!
//! **Writing.** There are four write modes:
//!
//! - Mode 0. The byte is rotated right by the rotate count. For each
//!   plane, the value is the rotated byte, unless the plane's bit in
//!   Enable Set/Reset is on, in which case it is all ones or all zeros
//!   as the plane's bit in Set/Reset says. The value is then combined
//!   with the plane's latch by the logical function (replace, AND, OR
//!   or XOR), and finally each bit comes from that result where the
//!   Bit Mask has a one and from the latch where it has a zero.
//! - Mode 1. Each plane gets its latch. This copies eight dots from
//!   wherever was last read.
//! - Mode 2. The low four bits of the byte are a color: each plane's
//!   value is all ones or all zeros as its bit of the byte says. The
//!   function and the Bit Mask then apply as in mode 0.
//! - Mode 3. Each plane's value is all ones or all zeros as its bit
//!   in Set/Reset says. The byte, rotated and ANDed with the Bit Mask,
//!   takes the Bit Mask's place.
//!
//! **Reading.** In read mode 0 the processor gets the latch of the
//! plane that Read Map Select names. In read mode 1 it gets a byte
//! with a one for each of the eight dots whose color matches Color
//! Compare, looking only at the planes whose bit in Color Don't Care
//! is on.
//!
//! **Mode 13h.** The VGA's 256-color mode looks like plain memory, a
//! byte for each dot, and is the same four planes underneath. With
//! *chain 4* on in the sequencer, the low two bits of the address
//! choose the plane and the rest choose the byte in it, so each plane
//! uses one byte in four. A program that turns chain 4 off finds the
//! planes as they are, which is how the unofficial "Mode X" gets at
//! all of video memory.
//!
//! **When this applies.** The planes are in use when the graphics
//! controller is in a graphics mode and has video memory mapped at
//! `A0000h`. Otherwise the adapter is in a text mode or a CGA graphics
//! mode, and the window is left to ordinary memory. A real VGA runs
//! those modes through the planes as well, two at a time, and a
//! program cannot tell the difference except by loading a font of its
//! own into plane 2, which is not here yet.
//!
//! Left out: odd/even addressing in the planar modes, which only
//! matters to an EGA with 64 KB of memory.

use std::cell::Cell;

/// How much memory each plane has.
const PLANE_SIZE: usize = 0x10000;
const PLANES: usize = 4;

/// Where the window that video memory can appear in starts and ends.
pub const WINDOW_START: u32 = 0xA0000;
pub const WINDOW_END: u32 = 0xC0000;

/// How a write's value is combined with what is in the latches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Function {
    /// The value is used as it is.
    #[default]
    Replace,
    And,
    Or,
    Xor,
}

/// The settings of the adapter that say how the processor's reads and
/// writes reach video memory. They are fields of the sequencer's and
/// the graphics controller's registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Access {
    /// Whether the planes are in use at all: the graphics controller
    /// is in a graphics mode with memory mapped at `A0000h`.
    pub planar: bool,
    /// Whether the window is the whole 128 KB from `A0000h`. Otherwise
    /// it is the 64 KB from there.
    pub wide: bool,
    /// Whether the low two bits of an address choose the plane.
    pub chain_4: bool,
    /// The planes a write changes, a bit for each (the map mask).
    pub plane_mask: u8,
    /// 0 to 3.
    pub write_mode: u8,
    /// Whether reads compare colors (read mode 1) instead of
    /// returning a plane.
    pub read_compares: bool,
    /// The plane read mode 0 returns, 0 to 3.
    pub read_plane: u8,
    pub set_reset: u8,
    pub enable_set_reset: u8,
    pub color_compare: u8,
    pub color_dont_care: u8,
    /// How far a written byte is rotated right, 0 to 7.
    pub rotate: u8,
    pub function: Function,
    pub bit_mask: u8,
}

/// The four planes and the latches.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VideoMemory {
    /// The planes one after another, or nothing at all until the
    /// first write to them. Most machines never leave text mode.
    planes: Vec<u8>,
    /// The four bytes the last read brought in. Reading changes them,
    /// and reading memory should not need the right to change it, so
    /// they are in a cell.
    latches: Cell<[u8; PLANES]>,
    access: Access,
}

impl VideoMemory {
    /// Video memory with nothing in it, and not in use.
    pub fn new() -> VideoMemory {
        VideoMemory::default()
    }

    /// Takes the adapter's settings, as they are after a program has
    /// changed its registers.
    pub fn set_access(&mut self, access: Access) {
        self.access = access;
    }

    /// The settings in use.
    pub fn access(&self) -> Access {
        self.access
    }

    /// Whether a physical address reaches the planes as things stand.
    /// If not, it is ordinary memory.
    pub fn claims(&self, address: u32) -> bool {
        let end = if self.access.wide {
            WINDOW_END
        } else {
            WINDOW_START + PLANE_SIZE as u32
        };
        self.access.planar && (WINDOW_START..end).contains(&address)
    }

    /// Where an address is in the planes: the planes it can reach, as
    /// a mask, and the byte within a plane.
    fn place(&self, address: u32) -> (u8, usize) {
        let offset = (address - WINDOW_START) as usize % PLANE_SIZE;
        if self.access.chain_4 {
            (1 << (offset & 3), offset & !3)
        } else {
            (0b1111, offset)
        }
    }

    /// Reads the byte at an address [`claims`](Self::claims) has
    /// said is the planes'. The four bytes there go into the latches.
    pub fn read(&self, address: u32) -> u8 {
        let (reach, offset) = self.place(address);
        let mut latches = [0; PLANES];
        for (plane, latch) in latches.iter_mut().enumerate() {
            *latch = self.byte(plane, offset);
        }
        self.latches.set(latches);

        if self.access.chain_4 {
            return latches[reach.trailing_zeros() as usize];
        }
        if !self.access.read_compares {
            return latches[usize::from(self.access.read_plane & 3)];
        }
        // A dot matches if its bit agrees with the color's in every
        // plane that counts.
        let mut matches = 0xFF;
        for (plane, latch) in latches.iter().enumerate() {
            if self.access.color_dont_care >> plane & 1 != 0 {
                let wanted = expand(self.access.color_compare >> plane);
                matches &= !(latch ^ wanted);
            }
        }
        matches
    }

    /// Writes a byte to an address [`claims`](Self::claims) has said
    /// is the planes'.
    pub fn write(&mut self, address: u32, value: u8) {
        let (reach, offset) = self.place(address);
        let access = self.access;
        let latches = self.latches.get();
        let rotated = value.rotate_right(u32::from(access.rotate & 7));

        for (plane, &latch) in latches.iter().enumerate() {
            if (access.plane_mask & reach) >> plane & 1 == 0 {
                continue;
            }
            let set_reset = expand(access.set_reset >> plane);
            // What goes in, and which of its bits are let through.
            let (data, mask) = match access.write_mode & 3 {
                0 => {
                    let data = if access.enable_set_reset >> plane & 1 != 0 {
                        set_reset
                    } else {
                        rotated
                    };
                    (data, access.bit_mask)
                }
                1 => (latch, 0xFF),
                2 => (expand(value >> plane), access.bit_mask),
                _ => (set_reset, rotated & access.bit_mask),
            };
            let combined = if access.write_mode & 3 == 1 {
                data
            } else {
                match access.function {
                    Function::Replace => data,
                    Function::And => data & latch,
                    Function::Or => data | latch,
                    Function::Xor => data ^ latch,
                }
            };
            self.store(plane, offset, combined & mask | latch & !mask);
        }
    }

    /// Fills every plane with zeros.
    pub fn clear(&mut self) {
        self.planes.fill(0);
    }

    /// A whole plane, for drawing the picture from: 64 KB of it, or
    /// nothing if no program has written to the planes yet.
    pub fn plane(&self, number: usize) -> &[u8] {
        let start = (number % PLANES) * PLANE_SIZE;
        self.planes.get(start..start + PLANE_SIZE).unwrap_or(&[])
    }

    /// One byte of one plane, as it is, whatever the registers say
    /// about how the processor reads. This is for the BIOS, which
    /// draws in the graphics modes without disturbing a program's
    /// settings.
    pub fn peek(&self, plane: usize, offset: usize) -> u8 {
        self.byte(plane % PLANES, offset % PLANE_SIZE)
    }

    /// Sets one byte of one plane, likewise.
    pub fn poke(&mut self, plane: usize, offset: usize, value: u8) {
        self.store(plane % PLANES, offset % PLANE_SIZE, value);
    }

    fn byte(&self, plane: usize, offset: usize) -> u8 {
        self.planes
            .get(plane * PLANE_SIZE + offset)
            .copied()
            .unwrap_or(0)
    }

    fn store(&mut self, plane: usize, offset: usize, value: u8) {
        if self.planes.is_empty() {
            self.planes = vec![0; PLANES * PLANE_SIZE];
        }
        self.planes[plane * PLANE_SIZE + offset] = value;
    }
}

/// All ones if the lowest bit is one, and all zeros if not.
fn expand(bit: u8) -> u8 {
    if bit & 1 != 0 { 0xFF } else { 0x00 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u32 = WINDOW_START;

    #[test]
    fn a_byte_of_a_plane_can_be_reached_whatever_the_registers_say() {
        // Nothing set up: not a graphics mode, no plane writable.
        let mut video = VideoMemory::new();
        assert_eq!(video.peek(2, 100), 0x00);

        video.poke(2, 100, 0x5A);

        assert_eq!(video.peek(2, 100), 0x5A);
        assert_eq!(video.plane(2)[100], 0x5A);
        assert_eq!(video.peek(1, 100), 0x00);
        // Neither changed the latches a program's own reads fill.
        assert_eq!(video.latches.get(), [0; PLANES]);
    }

    /// Video memory in a sixteen-color mode, as the BIOS leaves it:
    /// every plane written, write mode 0, the whole byte let through.
    fn planar() -> VideoMemory {
        let mut video = VideoMemory::new();
        video.set_access(Access {
            planar: true,
            plane_mask: 0b1111,
            bit_mask: 0xFF,
            color_dont_care: 0b1111,
            ..Access::default()
        });
        video
    }

    fn change(video: &mut VideoMemory, with: impl FnOnce(&mut Access)) {
        let mut access = video.access();
        with(&mut access);
        video.set_access(access);
    }

    /// The four bytes behind an address, plane 0 first.
    fn planes_at(video: &VideoMemory, address: u32) -> [u8; 4] {
        let offset = (address - A) as usize;
        [0, 1, 2, 3].map(|plane| video.plane(plane).get(offset).copied().unwrap_or(0))
    }

    #[test]
    fn nothing_is_claimed_until_a_graphics_mode_is_on() {
        let video = VideoMemory::new();
        assert!(!video.claims(0xA0000));
        assert!(!video.claims(0xB8000));
    }

    #[test]
    fn the_window_is_64_kb_or_128() {
        let mut video = planar();
        assert!(video.claims(0xA0000));
        assert!(video.claims(0xAFFFF));
        assert!(!video.claims(0xB0000));
        assert!(!video.claims(0x9FFFF));

        change(&mut video, |access| access.wide = true);
        assert!(video.claims(0xB0000));
        assert!(video.claims(0xBFFFF));
        assert!(!video.claims(0xC0000));
    }

    #[test]
    fn planes_that_were_never_written_read_as_zero() {
        let video = planar();
        assert_eq!(video.read(A + 5), 0);
        assert!(video.plane(0).is_empty());
    }

    #[test]
    fn a_plain_write_goes_to_every_plane_the_mask_allows() {
        let mut video = planar();
        video.write(A + 5, 0xA5);
        assert_eq!(planes_at(&video, A + 5), [0xA5; 4]);
        assert_eq!(video.plane(0).len(), 0x10000);

        change(&mut video, |access| access.plane_mask = 0b0101);
        video.write(A + 6, 0x3C);
        assert_eq!(planes_at(&video, A + 6), [0x3C, 0x00, 0x3C, 0x00]);
    }

    #[test]
    fn a_read_returns_the_plane_asked_for() {
        let mut video = planar();
        for plane in 0..4 {
            change(&mut video, |access| access.plane_mask = 1 << plane);
            video.write(A, 0x10 + plane);
        }
        for plane in 0..4 {
            change(&mut video, |access| access.read_plane = plane);
            assert_eq!(video.read(A), 0x10 + plane);
        }
    }

    #[test]
    fn the_128_kb_window_shows_the_same_64_kb_twice() {
        let mut video = planar();
        change(&mut video, |access| access.wide = true);
        video.write(0xB0010, 0x77);
        assert_eq!(video.read(0xA0010), 0x77);
    }

    #[test]
    fn set_reset_takes_the_place_of_the_byte_in_the_planes_it_is_enabled_for() {
        let mut video = planar();
        change(&mut video, |access| {
            access.enable_set_reset = 0b0011;
            access.set_reset = 0b0101;
        });
        video.write(A, 0x3C);
        // Planes 0 and 1 take their bits of Set/Reset, one and zero.
        // Planes 2 and 3 take the byte.
        assert_eq!(planes_at(&video, A), [0xFF, 0x00, 0x3C, 0x3C]);
    }

    #[test]
    fn the_bit_mask_keeps_the_latches_where_it_is_zero() {
        let mut video = planar();
        video.write(A, 0xF0);
        // Bring what is there into the latches, then change two bits.
        video.read(A);
        change(&mut video, |access| access.bit_mask = 0b0001_1000);
        video.write(A, 0x0F);
        assert_eq!(planes_at(&video, A), [0xE8; 4]);
    }

    #[test]
    fn the_bit_mask_uses_the_latches_and_not_what_is_at_the_address() {
        let mut video = planar();
        video.write(A, 0xFF);
        video.write(A + 1, 0x00);
        // The latches hold the byte at the first address.
        video.read(A);
        change(&mut video, |access| access.bit_mask = 0x0F);
        video.write(A + 1, 0x00);
        assert_eq!(planes_at(&video, A + 1), [0xF0; 4]);
    }

    #[test]
    fn the_byte_is_rotated_before_it_is_used() {
        let mut video = planar();
        change(&mut video, |access| access.rotate = 1);
        video.write(A, 0b0000_0011);
        assert_eq!(planes_at(&video, A), [0b1000_0001; 4]);
    }

    #[test]
    fn the_function_combines_the_byte_with_the_latches() {
        let cases = [
            (Function::Replace, 0b0000_1111),
            (Function::And, 0b0000_0101),
            (Function::Or, 0b0101_1111),
            (Function::Xor, 0b0101_1010),
        ];
        for (function, expected) in cases {
            let mut video = planar();
            video.write(A, 0b0101_0101);
            video.read(A);
            change(&mut video, |access| access.function = function);
            video.write(A, 0b0000_1111);
            assert_eq!(planes_at(&video, A), [expected; 4], "{function:?}");
        }
    }

    #[test]
    fn write_mode_1_copies_the_latches() {
        let mut video = planar();
        for plane in 0..4 {
            change(&mut video, |access| access.plane_mask = 1 << plane);
            video.write(A, 0x10 + plane);
        }
        video.read(A);
        change(&mut video, |access| {
            access.plane_mask = 0b1111;
            access.write_mode = 1;
            // None of these has any say in mode 1.
            access.bit_mask = 0x00;
            access.function = Function::Xor;
        });
        video.write(A + 100, 0xEE);
        assert_eq!(planes_at(&video, A + 100), [0x10, 0x11, 0x12, 0x13]);
    }

    #[test]
    fn write_mode_2_takes_the_byte_as_a_color() {
        let mut video = planar();
        change(&mut video, |access| access.write_mode = 2);
        video.write(A, 0b0110);
        assert_eq!(planes_at(&video, A), [0x00, 0xFF, 0xFF, 0x00]);

        // One dot of it, through the bit mask.
        video.read(A);
        change(&mut video, |access| access.bit_mask = 0b1000_0000);
        video.write(A, 0b1001);
        assert_eq!(planes_at(&video, A), [0x80, 0x7F, 0x7F, 0x80]);
    }

    #[test]
    fn write_mode_3_draws_set_reset_through_the_byte() {
        let mut video = planar();
        change(&mut video, |access| {
            access.write_mode = 3;
            access.set_reset = 0b1010;
            // Enable Set/Reset is not consulted in this mode.
            access.enable_set_reset = 0b0000;
            access.bit_mask = 0b1111_0000;
        });
        // The byte and the bit mask together let four dots through...
        video.write(A, 0b0011_1100);
        // ...which take the color in Set/Reset, and the rest keep the
        // latches, which are zero.
        assert_eq!(planes_at(&video, A), [0x00, 0x30, 0x00, 0x30]);
    }

    #[test]
    fn read_mode_1_says_which_dots_are_a_color() {
        let mut video = planar();
        change(&mut video, |access| access.write_mode = 2);
        // Eight dots: the left four in color 5, the right four in 2.
        video.read(A);
        change(&mut video, |access| access.bit_mask = 0xF0);
        video.write(A, 5);
        video.read(A);
        change(&mut video, |access| access.bit_mask = 0x0F);
        video.write(A, 2);

        change(&mut video, |access| {
            access.read_compares = true;
            access.color_compare = 5;
        });
        assert_eq!(video.read(A), 0xF0);
        change(&mut video, |access| access.color_compare = 2);
        assert_eq!(video.read(A), 0x0F);
        change(&mut video, |access| access.color_compare = 7);
        assert_eq!(video.read(A), 0x00);

        // Leaving plane 0 out of it, 5 looks like 4, and nothing here
        // is 4 or 5 on the right.
        change(&mut video, |access| {
            access.color_compare = 4;
            access.color_dont_care = 0b1110;
        });
        assert_eq!(video.read(A), 0xF0);
        // With no plane counted, every dot matches.
        change(&mut video, |access| access.color_dont_care = 0);
        assert_eq!(video.read(A), 0xFF);
    }

    #[test]
    fn with_chain_4_the_address_chooses_the_plane() {
        let mut video = planar();
        change(&mut video, |access| access.chain_4 = true);
        for dot in 0..8 {
            video.write(A + dot, 0x20 + dot as u8);
        }
        for dot in 0..8 {
            assert_eq!(video.read(A + dot), 0x20 + dot as u8);
        }
        // Each plane has used one byte in four.
        assert_eq!(planes_at(&video, A), [0x20, 0x21, 0x22, 0x23]);
        assert_eq!(planes_at(&video, A + 4), [0x24, 0x25, 0x26, 0x27]);
        assert_eq!(planes_at(&video, A + 1), [0x00; 4]);

        // With chain 4 off again the planes are there as they were.
        change(&mut video, |access| {
            access.chain_4 = false;
            access.read_plane = 2;
        });
        assert_eq!(video.read(A + 4), 0x26);
    }

    #[test]
    fn with_chain_4_the_map_mask_still_has_its_say() {
        let mut video = planar();
        change(&mut video, |access| {
            access.chain_4 = true;
            access.plane_mask = 0b0001;
        });
        video.write(A, 0x11);
        video.write(A + 1, 0x22);
        assert_eq!(video.read(A), 0x11);
        assert_eq!(video.read(A + 1), 0x00);
    }
}
