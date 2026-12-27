//! The memory DOS hands out to programs.
//!
//! DOS keeps track of memory with a chain of blocks that covers
//! everything from the end of DOS itself to the top of conventional
//! memory. Each block starts with a 16-byte header, the memory control
//! block, and the memory a program gets is what follows the header.
//! There is no table anywhere else. The header says how long its block
//! is, and the next header sits right after the block.
//!
//! The header, as Ralf Brown's Interrupt List gives it (under `INT 21h`
//! function `52h`, "memory control block"):
//!
//! ```text
//! 00h  byte     'M' if another block follows, 'Z' if this is the last
//! 01h  word     the segment of the owner's PSP, or 0 if the block is free
//! 03h  word     the block's size in 16-byte paragraphs, header not counted
//! 08h  8 bytes  the owner's program name (DOS 4 and later)
//! ```
//!
//! The chain lives in the machine's own memory, where a program can
//! walk it, and where a program that writes past the end of its block
//! destroys it. DOS notices that the next time it walks the chain and
//! reports [`DosError::ArenaTrashed`], and so does this.
//!
//! Blocks are handed out first fit: a request gets the lowest free
//! block that is big enough. DOS can be told to choose differently
//! (function `58h`), and this cannot yet.

use crate::host::DosError;
use crate::memory::{Memory, physical_address};

/// The segment of the first header, at 64 KB. Below it are the
/// interrupt vectors, the BIOS data area, and the room a real DOS
/// takes up itself.
///
/// This DOS needs none of that room, since it is not in the machine's
/// memory at all. The room is left anyway, for two reasons. A real
/// DOS 5 leaves a program about this much memory, so a program that
/// measures what it has sees a familiar number. And a great many
/// programs were packed with Microsoft's EXEPACK, whose unpacker
/// goes wrong when it is loaded in the first 64 KB: it reaches back
/// from where it sits by a full segment and wraps around the bottom
/// of memory. Those programs print "Packed file is corrupt" on a real
/// machine with too little loaded below them, which is what the
/// `LOADFIX` command was for. Starting here, nothing loads that low.
pub(super) const START: u16 = 0x1000;

/// The segment where conventional memory ends, at 640 KB.
pub(super) const END: u16 = 0xA000;

/// What a block's owner field holds when the block is free.
const FREE: u16 = 0x0000;

/// The owner of a block that belongs to DOS itself.
pub(super) const DOS: u16 = 0x0008;

const MORE_FOLLOW: u8 = b'M';
const LAST: u8 = b'Z';

const OWNER: u16 = 0x01;
const SIZE: u16 = 0x03;
const NAME: u16 = 0x08;

/// Why memory could not be had, and the most that could.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shortage {
    pub error: DosError,
    /// The size of the largest block that could have been had, in
    /// paragraphs.
    pub largest: u16,
}

impl From<DosError> for Shortage {
    fn from(error: DosError) -> Self {
        Shortage { error, largest: 0 }
    }
}

/// One block of the chain, as its header describes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Block {
    /// The segment of the header. The memory is one segment on.
    pub header: u16,
    pub last: bool,
    pub owner: u16,
    /// In paragraphs, not counting the header.
    pub size: u16,
}

impl Block {
    /// The segment of the block's memory.
    pub fn segment(&self) -> u16 {
        self.header + 1
    }

    fn is_free(&self) -> bool {
        self.owner == FREE
    }

    /// Where the next header would be, or `None` if that is past the
    /// end of the address space.
    fn next_header(&self) -> Option<u16> {
        self.segment().checked_add(self.size)
    }

    fn write(&self, mem: &mut Memory) {
        let kind = if self.last { LAST } else { MORE_FOLLOW };
        mem.write_u8(physical_address(self.header, 0), kind);
        mem.write_u16(physical_address(self.header, OWNER), self.owner);
        mem.write_u16(physical_address(self.header, SIZE), self.size);
    }
}

/// Makes all of memory from [`START`] to [`END`] one free block.
pub(super) fn init(mem: &mut Memory) {
    for offset in 0..16 {
        mem.write_u8(physical_address(START, offset), 0);
    }
    Block {
        header: START,
        last: true,
        owner: FREE,
        size: END - START - 1,
    }
    .write(mem);
}

/// Reads the header at a segment, if what is there is a header.
fn read(mem: &Memory, header: u16) -> Option<Block> {
    let last = match mem.read_u8(physical_address(header, 0)) {
        MORE_FOLLOW => false,
        LAST => true,
        _ => return None,
    };
    Some(Block {
        header,
        last,
        owner: mem.read_u16(physical_address(header, OWNER)),
        size: mem.read_u16(physical_address(header, SIZE)),
    })
}

/// Every block in the chain, lowest first.
///
/// Fails with [`DosError::ArenaTrashed`] if the chain leads to
/// something that is not a header.
pub(super) fn blocks(mem: &Memory) -> Result<Vec<Block>, DosError> {
    let mut found = Vec::new();
    let mut header = START;
    loop {
        let block = read(mem, header).ok_or(DosError::ArenaTrashed)?;
        found.push(block);
        if block.last {
            return Ok(found);
        }
        header = block.next_header().ok_or(DosError::ArenaTrashed)?;
    }
}

/// Joins each run of free blocks into one.
fn join_free(mem: &mut Memory) -> Result<(), DosError> {
    let mut joined: Option<Block> = None;
    for block in blocks(mem)? {
        joined = match joined {
            Some(mut before) if before.is_free() && block.is_free() => {
                before.size += block.size + 1;
                before.last = block.last;
                before.write(mem);
                Some(before)
            }
            _ => Some(block),
        };
    }
    Ok(())
}

/// The size of the largest free block, in paragraphs.
pub(super) fn largest_free(mem: &mut Memory) -> Result<u16, DosError> {
    join_free(mem)?;
    Ok(blocks(mem)?
        .iter()
        .filter(|block| block.is_free())
        .map(|block| block.size)
        .max()
        .unwrap_or(0))
}

/// Cuts a block down to `size` paragraphs and makes what is left over
/// a free block after it. A block already that size is left alone.
fn split(mem: &mut Memory, mut block: Block, size: u16) {
    if size < block.size {
        let rest = Block {
            header: block.segment() + size,
            last: block.last,
            owner: FREE,
            size: block.size - size - 1,
        };
        for offset in 0..16 {
            mem.write_u8(physical_address(rest.header, offset), 0);
        }
        rest.write(mem);
        block.size = size;
        block.last = false;
    }
    block.write(mem);
}

/// Gives `owner` a block of `paragraphs` paragraphs and returns the
/// segment of its memory.
pub(super) fn allocate(mem: &mut Memory, paragraphs: u16, owner: u16) -> Result<u16, Shortage> {
    join_free(mem)?;
    let free: Vec<Block> = blocks(mem)?.into_iter().filter(Block::is_free).collect();
    let Some(mut block) = free.iter().find(|block| block.size >= paragraphs).copied() else {
        return Err(Shortage {
            error: DosError::InsufficientMemory,
            largest: free.iter().map(|block| block.size).max().unwrap_or(0),
        });
    };
    block.owner = owner;
    split(mem, block, paragraphs);
    Ok(block.segment())
}

/// The block whose memory starts at a segment.
///
/// Fails with [`DosError::InvalidBlock`] if no block does.
fn find(mem: &Memory, segment: u16) -> Result<Block, DosError> {
    blocks(mem)?
        .into_iter()
        .find(|block| block.segment() == segment)
        .ok_or(DosError::InvalidBlock)
}

/// Frees the block whose memory starts at a segment.
pub(super) fn free(mem: &mut Memory, segment: u16) -> Result<(), DosError> {
    let mut block = find(mem, segment)?;
    block.owner = FREE;
    block.write(mem);
    Ok(())
}

/// Frees every block that belongs to an owner.
pub(super) fn free_all(mem: &mut Memory, owner: u16) -> Result<(), DosError> {
    for mut block in blocks(mem)? {
        if block.owner == owner {
            block.owner = FREE;
            block.write(mem);
        }
    }
    Ok(())
}

/// Makes the block whose memory starts at a segment `paragraphs`
/// paragraphs long.
///
/// A block can grow only into free memory right after it. When there
/// is not enough, the block is still made as large as it can be, which
/// is what DOS does, and the shortage says how large that is.
pub(super) fn resize(mem: &mut Memory, segment: u16, paragraphs: u16) -> Result<(), Shortage> {
    join_free(mem)?;
    let mut block = find(mem, segment)?;

    // Take in the free block that follows, if there is one, and then
    // cut back to what was asked.
    if !block.last
        && let Some(next) = block.next_header().and_then(|header| read(mem, header))
        && next.is_free()
    {
        block.size += next.size + 1;
        block.last = next.last;
    }
    if paragraphs > block.size {
        block.write(mem);
        return Err(Shortage {
            error: DosError::InsufficientMemory,
            largest: block.size,
        });
    }
    split(mem, block, paragraphs);
    Ok(())
}

/// Hands the block whose memory starts at a segment to a new owner.
pub(super) fn set_owner(mem: &mut Memory, segment: u16, owner: u16) -> Result<(), DosError> {
    let mut block = find(mem, segment)?;
    block.owner = owner;
    block.write(mem);
    Ok(())
}

/// Writes a program's name into the header of its block, filled out
/// with zeros.
pub(super) fn set_name(mem: &mut Memory, segment: u16, name: &str) {
    let header = segment.wrapping_sub(1);
    let bytes = name.bytes().chain(std::iter::repeat(0));
    for (offset, byte) in (NAME..NAME + 8).zip(bytes) {
        mem.write_u8(physical_address(header, offset), byte);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: u16 = 0x1234;

    fn arena() -> Memory {
        let mut mem = Memory::new();
        init(&mut mem);
        mem
    }

    /// The chain as (segment, owner, size) for each block.
    fn chain(mem: &Memory) -> Vec<(u16, u16, u16)> {
        blocks(mem)
            .unwrap()
            .iter()
            .map(|block| (block.segment(), block.owner, block.size))
            .collect()
    }

    #[test]
    fn a_new_arena_is_one_free_block_up_to_640_kb() {
        let mut mem = arena();
        assert_eq!(chain(&mem), [(0x1001, 0, 0x8FFF)]);
        assert_eq!(largest_free(&mut mem), Ok(0x8FFF));
        // The header itself, as a program would read it.
        assert_eq!(mem.read_u8(0x10000), b'Z');
        assert_eq!(mem.read_u16(0x01001), 0);
        assert_eq!(mem.read_u16(0x10003), 0x8FFF);
        // The block ends where conventional memory does.
        assert_eq!(0x1001 + 0x8FFF, 0xA000);
    }

    #[test]
    fn an_allocation_takes_the_front_of_the_free_block() {
        let mut mem = arena();
        assert_eq!(allocate(&mut mem, 0x10, PROGRAM), Ok(0x1001));
        assert_eq!(chain(&mem), [(0x1001, PROGRAM, 0x10), (0x1012, 0, 0x8FEE)]);
        assert_eq!(mem.read_u8(0x10000), b'M');
        assert_eq!(mem.read_u8(0x10110), b'Z');
    }

    #[test]
    fn allocations_follow_one_another() {
        let mut mem = arena();
        assert_eq!(allocate(&mut mem, 0x10, PROGRAM), Ok(0x1001));
        assert_eq!(allocate(&mut mem, 0x20, PROGRAM), Ok(0x1012));
        assert_eq!(allocate(&mut mem, 0x00, PROGRAM), Ok(0x1033));
        assert_eq!(
            chain(&mem),
            [
                (0x1001, PROGRAM, 0x10),
                (0x1012, PROGRAM, 0x20),
                (0x1033, PROGRAM, 0x00),
                (0x1034, 0, 0x8FCC),
            ]
        );
    }

    #[test]
    fn an_allocation_can_take_a_whole_block() {
        let mut mem = arena();
        assert_eq!(allocate(&mut mem, 0x8FFF, PROGRAM), Ok(0x1001));
        assert_eq!(chain(&mem), [(0x1001, PROGRAM, 0x8FFF)]);
        assert_eq!(largest_free(&mut mem), Ok(0));
    }

    #[test]
    fn an_allocation_one_short_of_a_block_leaves_an_empty_block_behind() {
        let mut mem = arena();
        assert_eq!(allocate(&mut mem, 0x8FFE, PROGRAM), Ok(0x1001));
        assert_eq!(chain(&mem), [(0x1001, PROGRAM, 0x8FFE), (0xA000, 0, 0)]);
    }

    #[test]
    fn an_allocation_too_big_says_how_much_there_is() {
        let mut mem = arena();
        allocate(&mut mem, 0x10, PROGRAM).unwrap();
        assert_eq!(
            allocate(&mut mem, 0xA000, PROGRAM),
            Err(Shortage {
                error: DosError::InsufficientMemory,
                largest: 0x8FEE,
            })
        );
        assert_eq!(chain(&mem).len(), 2);
    }

    #[test]
    fn a_freed_block_can_be_given_out_again() {
        let mut mem = arena();
        let first = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        let second = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        assert_eq!(free(&mut mem, first), Ok(()));
        assert_eq!(chain(&mem)[0], (0x1001, 0, 0x10));
        // First fit: the hole at the front is big enough, so it is
        // used, and it is cut to size.
        assert_eq!(allocate(&mut mem, 0x08, PROGRAM), Ok(first));
        assert_eq!(
            chain(&mem),
            [
                (0x1001, PROGRAM, 0x08),
                (0x100A, 0, 0x07),
                (second, PROGRAM, 0x10),
                (0x1023, 0, 0x8FDD),
            ]
        );
    }

    #[test]
    fn a_request_too_big_for_a_hole_goes_past_it() {
        let mut mem = arena();
        let first = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        allocate(&mut mem, 0x10, PROGRAM).unwrap();
        free(&mut mem, first).unwrap();
        assert_eq!(allocate(&mut mem, 0x11, PROGRAM), Ok(0x1023));
    }

    #[test]
    fn free_blocks_side_by_side_are_joined() {
        let mut mem = arena();
        let first = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        let second = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        let third = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        free(&mut mem, first).unwrap();
        free(&mut mem, second).unwrap();
        // Two holes of 10h and the header between them.
        assert_eq!(allocate(&mut mem, 0x21, PROGRAM), Ok(first));
        free(&mut mem, first).unwrap();
        free(&mut mem, third).unwrap();
        assert_eq!(largest_free(&mut mem), Ok(0x8FFF));
        assert_eq!(chain(&mem), [(0x1001, 0, 0x8FFF)]);
    }

    #[test]
    fn only_the_start_of_a_block_can_be_freed() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        assert_eq!(free(&mut mem, block + 1), Err(DosError::InvalidBlock));
        assert_eq!(free(&mut mem, 0x5000), Err(DosError::InvalidBlock));
        assert_eq!(free(&mut mem, 0x0000), Err(DosError::InvalidBlock));
        assert_eq!(chain(&mem)[0], (block, PROGRAM, 0x10));
    }

    #[test]
    fn everything_an_owner_has_can_be_freed_at_once() {
        let mut mem = arena();
        allocate(&mut mem, 0x10, PROGRAM).unwrap();
        let other = allocate(&mut mem, 0x10, 0x5678).unwrap();
        allocate(&mut mem, 0x10, PROGRAM).unwrap();
        assert_eq!(free_all(&mut mem, PROGRAM), Ok(()));
        let owners: Vec<u16> = chain(&mem).iter().map(|block| block.1).collect();
        assert_eq!(owners, [0, 0x5678, 0, 0]);
        assert_eq!(chain(&mem)[1].0, other);
    }

    #[test]
    fn a_block_can_shrink() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x100, PROGRAM).unwrap();
        let after = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        assert_eq!(resize(&mut mem, block, 0x40), Ok(()));
        assert_eq!(
            chain(&mem)[..3],
            [
                (block, PROGRAM, 0x40),
                (block + 0x41, 0, 0xBF),
                (after, PROGRAM, 0x10),
            ]
        );
    }

    #[test]
    fn a_block_can_grow_into_free_memory_after_it() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        assert_eq!(resize(&mut mem, block, 0x1000), Ok(()));
        assert_eq!(
            chain(&mem),
            [(block, PROGRAM, 0x1000), (block + 0x1001, 0, 0x7FFE)]
        );
        // All the way to the end, too.
        assert_eq!(resize(&mut mem, block, 0x8FFF), Ok(()));
        assert_eq!(chain(&mem), [(block, PROGRAM, 0x8FFF)]);
    }

    #[test]
    fn a_block_resized_to_its_own_size_is_left_alone() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        let before = chain(&mem);
        assert_eq!(resize(&mut mem, block, 0x10), Ok(()));
        assert_eq!(chain(&mem), before);
    }

    #[test]
    fn a_block_that_cannot_grow_enough_grows_as_far_as_it_can() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        let hole = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        let wall = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        free(&mut mem, hole).unwrap();
        assert_eq!(
            resize(&mut mem, block, 0x100),
            Err(Shortage {
                error: DosError::InsufficientMemory,
                largest: 0x21,
            })
        );
        assert_eq!(
            chain(&mem)[..2],
            [(block, PROGRAM, 0x21), (wall, PROGRAM, 0x10)]
        );
    }

    #[test]
    fn a_block_with_another_right_after_it_cannot_grow_at_all() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        allocate(&mut mem, 0x10, PROGRAM).unwrap();
        assert_eq!(
            resize(&mut mem, block, 0x11),
            Err(Shortage {
                error: DosError::InsufficientMemory,
                largest: 0x10,
            })
        );
    }

    #[test]
    fn only_a_block_can_be_resized() {
        let mut mem = arena();
        assert_eq!(
            resize(&mut mem, 0x5000, 0x10),
            Err(DosError::InvalidBlock.into())
        );
    }

    #[test]
    fn a_block_can_change_owner_and_carry_a_name() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x10, DOS).unwrap();
        assert_eq!(set_owner(&mut mem, block, PROGRAM), Ok(()));
        assert_eq!(chain(&mem)[0], (block, PROGRAM, 0x10));
        assert_eq!(
            set_owner(&mut mem, block + 1, PROGRAM),
            Err(DosError::InvalidBlock)
        );

        set_name(&mut mem, block, "ROGUE");
        let name: Vec<u8> = (8..16)
            .map(|offset| mem.read_u8(0x10000 + offset))
            .collect();
        assert_eq!(name, b"ROGUE\0\0\0");
    }

    #[test]
    fn a_damaged_chain_is_noticed() {
        let mut mem = arena();
        let block = allocate(&mut mem, 0x10, PROGRAM).unwrap();
        // A program writes one byte past the end of its block.
        mem.write_u8(physical_address(block + 0x10, 0), 0x00);

        assert_eq!(blocks(&mem), Err(DosError::ArenaTrashed));
        assert_eq!(largest_free(&mut mem), Err(DosError::ArenaTrashed));
        assert_eq!(
            allocate(&mut mem, 1, PROGRAM),
            Err(DosError::ArenaTrashed.into())
        );
        assert_eq!(free(&mut mem, block), Err(DosError::ArenaTrashed));
        assert_eq!(
            resize(&mut mem, block, 1),
            Err(DosError::ArenaTrashed.into())
        );
        assert_eq!(free_all(&mut mem, PROGRAM), Err(DosError::ArenaTrashed));
    }

    #[test]
    fn a_chain_that_runs_off_the_end_of_memory_is_noticed() {
        let mut mem = arena();
        // A header that claims its block reaches past segment FFFFh.
        mem.write_u8(0x10000, b'M');
        mem.write_u16(0x10003, 0xFFFF);
        assert_eq!(blocks(&mem), Err(DosError::ArenaTrashed));
    }

    #[test]
    fn setting_the_arena_up_again_forgets_everything() {
        let mut mem = arena();
        allocate(&mut mem, 0x10, PROGRAM).unwrap();
        mem.write_u8(0x10000, 0x00);
        init(&mut mem);
        assert_eq!(chain(&mem), [(0x1001, 0, 0x8FFF)]);
    }
}
