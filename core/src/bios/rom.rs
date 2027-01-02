//! The BIOS ROM image.
//!
//! The services are Rust code, but a PC program expects the BIOS to be
//! somewhere. Interrupt vectors have to point at real addresses, since
//! programs save them, replace them, and call through the saved copy.
//! A reset has to find an instruction at `FFFF:0000`. And programs look
//! at particular bytes near the top of memory to learn what machine
//! they are on.
//!
//! So there is a ROM, in segment `F000h`, and it holds a little real
//! 8088 code: an entry point for each service, followed by whatever
//! has to happen in real instructions afterward. For most services
//! that is one `IRET`.
//!
//! Where things sit in the ROM is not free either. IBM never promised
//! the addresses of its BIOS routines, but enough software jumped
//! straight to them that every later BIOS kept them, and IBM's own
//! technical references came to list them as fixed entry points. This
//! image uses those addresses, as the fixed BIOS entry point table in
//! IBM's SurePOS 500 Technical Reference gives them.

use crate::memory::{Memory, physical_address};
use crate::vga::font;

/// The segment the BIOS ROM is addressed through.
pub(crate) const SEGMENT: u16 = 0xF000;

/// The physical address where ROM begins. Everything from here to the
/// top of memory is read-only.
const ROM_START: u32 = 0xF0000;

/// A loop that waits for interrupts, for when the BIOS has nothing
/// else to do. This one is not a fixed entry point. It sits in space
/// the entry points leave free.
const IDLE: u16 = 0xE000;

/// The fonts the BIOS draws text with in the graphics modes, and that
/// programs may read for themselves: every character sixteen lines
/// tall, then fourteen, then eight. Real machines keep these in the
/// video adapter's own ROM. They are not fixed entry points, and a
/// program finds them by asking (function 1130h of interrupt 10h).
pub(super) const LARGE_FONT: u16 = 0x8000;
pub(super) const MEDIUM_FONT: u16 = 0x9000;
pub(super) const SMALL_FONT: u16 = 0x9E00;

/// The second half of the eight-line font, characters 80h to FFh,
/// which the graphics modes of the first color adapter find on their
/// own.
pub(super) const SMALL_FONT_HIGH: u16 = SMALL_FONT + 128 * 8;

/// A table with nothing in it. The VGA has two lists of characters
/// that are drawn differently when a character is nine dots wide, and
/// a program can ask where they are. These fonts have no such
/// characters, so both lists are this one: its end marker alone.
pub(super) const NO_ALTERNATES: u16 = 0xA600;

/// The table of what this BIOS's video functions can do, which
/// function 1Bh of interrupt 10h points a program at.
pub(super) const FUNCTIONALITY: u16 = 0xA610;

/// The routine for a request on the second interrupt controller that
/// nothing else handles. Not a fixed entry point.
const SECOND_CONTROLLER_DUMMY: u16 = 0xE010;

/// The routine for interrupt 71h, request line 9. Not a fixed entry
/// point.
const LINE_9: u16 = 0xE020;

/// Where setting the machine up begins.
pub(super) const POWER_ON: u16 = 0xE05B;

/// The routine for the non-maskable interrupt.
const NON_MASKABLE: u16 = 0xE2C3;

/// The routine for interrupt 19h, which starts an operating system.
/// It begins with an entry point, where an operating system that is
/// built into the emulator takes over.
pub(super) const BOOTSTRAP: u16 = 0xE6F2;

/// The routine for interrupt 16h, which gives programs the keys that
/// were typed. It begins by enabling interrupts.
const KEYBOARD: u16 = 0xE82E;

/// The entry point of the keyboard service, after that.
pub(super) const KEYBOARD_SERVICE: u16 = KEYBOARD + 1;

/// Where the keyboard service sends the processor to wait for a key:
/// a halt, and then a jump back to the entry point to look again.
pub(super) const KEYBOARD_WAIT: u16 = KEYBOARD + 3;

/// The routine for interrupt 9, a byte arriving from the keyboard.
pub(super) const KEY_PRESSED: u16 = 0xE987;

/// The routine for interrupt 10h, which puts text on the screen and
/// sets the video adapter up.
pub(super) const VIDEO: u16 = 0xF065;

/// The routine for interrupt 12h, which reports how much memory the
/// machine has.
pub(super) const MEMORY_SIZE: u16 = 0xF841;

/// The routine for interrupt 11h, which reports what equipment the
/// machine has.
pub(super) const EQUIPMENT: u16 = 0xF84D;

/// The routine for interrupt 15h, which on later machines is a
/// collection of system services.
pub(super) const SYSTEM_SERVICES: u16 = 0xF859;

/// A second copy of the first half of the eight-line font, characters
/// 00h to 7Fh, at a fixed address. The first PC's BIOS had it here
/// for its graphics modes, programs took to reading it in place, and
/// Ralf Brown's Interrupt List notes the address as one a compatible
/// BIOS keeps. It ends exactly where the next routine begins, which
/// is why there is only half of it.
const SMALL_FONT_FIXED: u16 = 0xFA6E;

/// The routine for interrupt 1Ah, which reads and sets the time of
/// day.
pub(super) const TIME_OF_DAY: u16 = 0xFE6E;

/// The routine for interrupt 8, the timer's tick.
pub(super) const TIMER_TICK: u16 = 0xFEA5;

/// A routine that returns at once, for interrupts nothing handles.
const DUMMY: u16 = 0xFF53;

/// The routine for interrupt 5, which prints the screen.
const PRINT_SCREEN: u16 = 0xFF54;

/// Where the processor starts after a reset: `FFFF:0000`, seen from
/// this segment.
const RESET: u16 = 0xFFF0;

/// The date the BIOS was released, as eight characters.
const DATE: u16 = 0xFFF5;

/// A byte that tells programs which model of machine this is.
const MODEL: u16 = 0xFFFE;

/// The model byte of a PC XT.
const MODEL_XT: u8 = 0xFE;

const NOP: u8 = 0x90;
const IRET: u8 = 0xCF;
const STI: u8 = 0xFB;
const HLT: u8 = 0xF4;
const INT: u8 = 0xCD;
const PUSH_AX: u8 = 0x50;
const POP_AX: u8 = 0x58;
const MOV_AL: u8 = 0xB0;
const OUT_AL: u8 = 0xE6;

/// The command port of the first interrupt controller, the command
/// port of the second, and the command that tells either one the
/// routine for its most urgent request is finished.
const PIC_COMMAND: u8 = 0x20;
const SECOND_PIC_COMMAND: u8 = 0xA0;
const END_OF_INTERRUPT: u8 = 0x20;
const JMP_SHORT: u8 = 0xEB;
const JMP_NEAR: u8 = 0xE9;
const JMP_FAR: u8 = 0xEA;

/// Writes the ROM image into memory and makes it read-only.
pub(crate) fn install(mem: &mut Memory) {
    // Enable interrupts, halt until one arrives, and do it again.
    put(mem, IDLE, &[STI, HLT, JMP_SHORT, 0xFC]);

    // The entry point where the Rust setup runs, then interrupt 19h to
    // start an operating system. If that ever returns, wait.
    put(mem, POWER_ON, &[NOP, INT, 0x19]);
    put(mem, POWER_ON + 3, &jump_near(POWER_ON + 3, IDLE));

    put(mem, NON_MASKABLE, &[IRET]);

    // A request that came through the second interrupt controller is
    // in service on both, and both have to be told it is over. The
    // routine for one that nothing handles does only that.
    put(
        mem,
        SECOND_CONTROLLER_DUMMY,
        &[
            PUSH_AX,
            MOV_AL,
            END_OF_INTERRUPT,
            OUT_AL,
            SECOND_PIC_COMMAND,
            OUT_AL,
            PIC_COMMAND,
            POP_AX,
            IRET,
        ],
    );

    // Request line 9 is where the PC AT put the pin of the expansion
    // slot that used to be line 2, since line 2 itself went to the
    // second controller. A card that used line 2 on a PC comes in
    // here, so this ends the interrupt on the second controller and
    // hands over to interrupt 0Ah, where that card's routine is and
    // where it will end the interrupt on the first.
    put(
        mem,
        LINE_9,
        &[
            PUSH_AX,
            MOV_AL,
            END_OF_INTERRUPT,
            OUT_AL,
            SECOND_PIC_COMMAND,
            POP_AX,
            INT,
            0x0A,
            IRET,
        ],
    );

    // The entry point, where DOS takes over if the machine has it. If
    // it does not, there is nothing to start, and starting an
    // operating system means waiting.
    put(mem, BOOTSTRAP, &[NOP]);
    put(mem, BOOTSTRAP + 1, &jump_near(BOOTSTRAP + 1, IDLE));

    // Services that are done when the Rust code is: the entry point,
    // then a return.
    for service in [VIDEO, MEMORY_SIZE, EQUIPMENT, SYSTEM_SERVICES, TIME_OF_DAY] {
        put(mem, service, &[NOP, IRET]);
    }

    // The tick is counted in Rust at the entry point. The rest has to
    // be real code: interrupt 1Ch, so that a program's own routine for
    // it runs, and then the end-of-interrupt command to the interrupt
    // controller, with AX saved around it.
    put(
        mem,
        TIMER_TICK,
        &[
            NOP, INT, 0x1C, PUSH_AX, MOV_AL, 0x20, OUT_AL, 0x20, POP_AX, IRET,
        ],
    );

    // The keyboard routine is the same shape: the key is dealt with in
    // Rust, and the end-of-interrupt command is real code.
    put(
        mem,
        KEY_PRESSED,
        &[NOP, PUSH_AX, MOV_AL, 0x20, OUT_AL, 0x20, POP_AX, IRET],
    );

    // The keyboard service can be asked to wait for a key, and a key
    // can only arrive through an interrupt. So interrupts are enabled
    // first, and past the return there is a place to wait: halt until
    // some interrupt has come and gone, then go back to the entry
    // point, where the Rust code looks for a key again.
    put(mem, KEYBOARD, &[STI, NOP, IRET, HLT, JMP_SHORT, 0xFB]);

    put(mem, DUMMY, &[IRET]);
    put(mem, PRINT_SCREEN, &[IRET]);

    put(mem, LARGE_FONT, font::GLYPHS.as_flattened());
    let medium: Vec<u8> = font::GLYPHS.iter().flat_map(font::squeezed).collect();
    put(mem, MEDIUM_FONT, &medium);
    put(mem, SMALL_FONT, font::SMALL_GLYPHS.as_flattened());
    put(
        mem,
        SMALL_FONT_FIXED,
        font::SMALL_GLYPHS[..128].as_flattened(),
    );
    put(mem, NO_ALTERNATES, &[0x00]);
    put(mem, FUNCTIONALITY, &super::state::FUNCTIONALITY);

    let [low, high] = POWER_ON.to_le_bytes();
    let [segment_low, segment_high] = SEGMENT.to_le_bytes();
    put(mem, RESET, &[JMP_FAR, low, high, segment_low, segment_high]);
    put(mem, DATE, b"12/26/26");
    put(mem, MODEL, &[MODEL_XT]);

    mem.set_rom_start(ROM_START);
}

/// Where in the ROM the routine for an interrupt is, for the
/// interrupts the BIOS sets a vector for.
///
/// Interrupts 1Dh to 1Fh are not routines. Their vectors point at
/// tables. The one at 1Fh is the second half of the eight-line font,
/// which the graphics modes of the first color adapter look there
/// for. The other two tables do not exist, so those vectors are left
/// alone along with everything from 20h up, which belongs to the
/// operating system.
pub(super) fn routine(interrupt: u8) -> Option<u16> {
    match interrupt {
        0x02 => Some(NON_MASKABLE),
        0x05 => Some(PRINT_SCREEN),
        0x08 => Some(TIMER_TICK),
        0x09 => Some(KEY_PRESSED),
        0x10 => Some(VIDEO),
        0x11 => Some(EQUIPMENT),
        0x12 => Some(MEMORY_SIZE),
        0x15 => Some(SYSTEM_SERVICES),
        0x16 => Some(KEYBOARD),
        0x19 => Some(BOOTSTRAP),
        0x1A => Some(TIME_OF_DAY),
        0x1F => Some(SMALL_FONT_HIGH),
        0x00..=0x1C => Some(DUMMY),
        _ => None,
    }
}

/// Where in the ROM the routine for an interrupt of the second
/// interrupt controller is. Its eight request lines, 8 to 15, lead
/// to interrupts 70h to 77h.
///
/// These are apart from [`routine`] because a machine with one
/// controller has nothing on these interrupts, and leaves their
/// vectors alone.
pub(super) fn second_controller_routine(interrupt: u8) -> Option<u16> {
    match interrupt {
        0x71 => Some(LINE_9),
        0x70..=0x77 => Some(SECOND_CONTROLLER_DUMMY),
        _ => None,
    }
}

/// Copies bytes into the ROM at an offset into its segment.
fn put(mem: &mut Memory, offset: u16, bytes: &[u8]) {
    mem.load(physical_address(SEGMENT, offset), bytes);
}

/// The three bytes of a near jump placed at `from` that lands on `to`.
///
/// The distance is counted from the end of the jump.
fn jump_near(from: u16, to: u16) -> [u8; 3] {
    let [low, high] = to.wrapping_sub(from.wrapping_add(3)).to_le_bytes();
    [JMP_NEAR, low, high]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rom() -> Memory {
        let mut mem = Memory::new();
        install(&mut mem);
        mem
    }

    fn byte(mem: &Memory, offset: u16) -> u8 {
        mem.read_u8(physical_address(SEGMENT, offset))
    }

    #[test]
    fn the_reset_address_jumps_to_the_power_on_entry() {
        let mem = rom();

        // JMP F000:E05B, where FFFF:0000 and F000:FFF0 are one address.
        let bytes: Vec<u8> = (0..5).map(|i| mem.read_u8(0xFFFF0 + i)).collect();
        assert_eq!(bytes, [0xEA, 0x5B, 0xE0, 0x00, 0xF0]);
    }

    #[test]
    fn the_model_byte_says_pc_xt() {
        assert_eq!(byte(&rom(), 0xFFFE), 0xFE);
    }

    #[test]
    fn the_release_date_is_eight_characters_at_fff5() {
        let mem = rom();

        let date: Vec<u8> = (0..8).map(|i| byte(&mem, 0xFFF5 + i)).collect();
        assert_eq!(date, b"12/26/26");
    }

    #[test]
    fn the_rom_is_read_only_once_installed() {
        let mut mem = rom();

        mem.write_u8(0xFFFFE, 0x00);
        mem.write_u8(0xF0000, 0x55);

        assert_eq!(mem.read_u8(0xFFFFE), 0xFE);
        assert_eq!(mem.read_u8(0xF0000), 0x00);
        // Memory just below it is not part of the ROM.
        mem.write_u8(0xEFFFF, 0x55);
        assert_eq!(mem.read_u8(0xEFFFF), 0x55);
    }

    #[test]
    fn a_near_jump_counts_from_its_own_end() {
        // Forward by one byte past the jump, and backward onto itself.
        assert_eq!(jump_near(0x1000, 0x1004), [0xE9, 0x01, 0x00]);
        assert_eq!(jump_near(0x1000, 0x1000), [0xE9, 0xFD, 0xFF]);
    }

    #[test]
    fn the_bootstrap_routine_is_an_entry_point_and_a_jump_to_the_idle_loop() {
        let mem = rom();

        // The entry point, then a jump. From E6F3 the jump ends at
        // E6F6, and E000 is 06F6h below that.
        assert_eq!(byte(&mem, 0xE6F2), 0x90);
        assert_eq!(byte(&mem, 0xE6F3), 0xE9);
        assert_eq!(byte(&mem, 0xE6F4), 0x0A);
        assert_eq!(byte(&mem, 0xE6F5), 0xF9);
        // The idle loop: STI / HLT / JMP back to the STI.
        let idle: Vec<u8> = (0..4).map(|i| byte(&mem, 0xE000 + i)).collect();
        assert_eq!(idle, [0xFB, 0xF4, 0xEB, 0xFC]);
    }

    #[test]
    fn unhandled_interrupts_get_the_dummy_routine() {
        assert_eq!(routine(0x00), Some(0xFF53));
        assert_eq!(routine(0x0A), Some(0xFF53));
        assert_eq!(routine(0x1C), Some(0xFF53));
        assert_eq!(byte(&rom(), 0xFF53), 0xCF);
    }

    #[test]
    fn a_service_is_an_entry_point_followed_by_a_return() {
        let mem = rom();

        for offset in [0xF841, 0xF84D, 0xF859, 0xFE6E] {
            assert_eq!(byte(&mem, offset), 0x90);
            assert_eq!(byte(&mem, offset + 1), 0xCF);
        }
        assert_eq!(routine(0x11), Some(0xF84D));
        assert_eq!(routine(0x12), Some(0xF841));
        assert_eq!(routine(0x15), Some(0xF859));
        assert_eq!(routine(0x1A), Some(0xFE6E));
    }

    #[test]
    fn the_timer_routine_calls_interrupt_1c_and_then_ends_the_interrupt() {
        let mem = rom();

        // The entry point, then:
        //   INT 1Ch
        //   PUSH AX / MOV AL, 20h / OUT 20h, AL / POP AX
        //   IRET
        let code: Vec<u8> = (0..10).map(|i| byte(&mem, 0xFEA5 + i)).collect();
        assert_eq!(
            code,
            [0x90, 0xCD, 0x1C, 0x50, 0xB0, 0x20, 0xE6, 0x20, 0x58, 0xCF]
        );
        assert_eq!(routine(0x08), Some(0xFEA5));
    }

    #[test]
    fn the_keyboard_routine_ends_the_interrupt_after_its_entry_point() {
        let mem = rom();

        // The entry point, then:
        //   PUSH AX / MOV AL, 20h / OUT 20h, AL / POP AX
        //   IRET
        let code: Vec<u8> = (0..8).map(|i| byte(&mem, 0xE987 + i)).collect();
        assert_eq!(code, [0x90, 0x50, 0xB0, 0x20, 0xE6, 0x20, 0x58, 0xCF]);
        assert_eq!(routine(0x09), Some(0xE987));
    }

    #[test]
    fn the_keyboard_service_has_a_place_to_wait_for_a_key() {
        let mem = rom();

        //   E82E: STI
        //   E82F: the entry point
        //   E830: IRET
        //   E831: HLT
        //   E832: JMP E82F
        let code: Vec<u8> = (0..6).map(|i| byte(&mem, 0xE82E + i)).collect();
        assert_eq!(code, [0xFB, 0x90, 0xCF, 0xF4, 0xEB, 0xFB]);
        assert_eq!(routine(0x16), Some(0xE82E));
        assert_eq!(KEYBOARD_SERVICE, 0xE82F);
        assert_eq!(KEYBOARD_WAIT, 0xE831);
    }

    #[test]
    fn the_fonts_are_in_the_rom() {
        let mem = rom();
        let bytes = |offset: u16, count: u16| -> Vec<u8> {
            (0..count).map(|i| byte(&mem, offset + i)).collect()
        };

        // An 'A' at each height, and the block at DBh from the second
        // half of the eight-line font.
        let a = usize::from(b'A');
        assert_eq!(bytes(LARGE_FONT + 0x41 * 16, 16), font::GLYPHS[a]);
        assert_eq!(
            bytes(MEDIUM_FONT + 0x41 * 14, 14),
            font::squeezed(&font::GLYPHS[a])
        );
        assert_eq!(bytes(SMALL_FONT + 0x41 * 8, 8), font::SMALL_GLYPHS[a]);
        assert_eq!(bytes(SMALL_FONT + 0xDB * 8, 8), [0xFF; 8]);
        assert_eq!(bytes(SMALL_FONT_HIGH + 0x5B * 8, 8), [0xFF; 8]);
        assert_eq!(bytes(SMALL_FONT_FIXED + 0x41 * 8, 8), font::SMALL_GLYPHS[a]);
        assert_eq!(byte(&mem, NO_ALTERNATES), 0x00);
    }

    #[test]
    fn the_fixed_half_of_the_small_font_ends_where_the_next_routine_begins() {
        let mem = rom();

        assert_eq!(SMALL_FONT_FIXED + 128 * 8, TIME_OF_DAY);
        assert_eq!(byte(&mem, TIME_OF_DAY), NOP);
        // The vector for the second half points at it.
        assert_eq!(routine(0x1F), Some(SMALL_FONT_HIGH));
    }

    #[test]
    fn table_pointers_and_the_operating_systems_interrupts_get_no_routine() {
        assert_eq!(routine(0x1D), None);
        assert_eq!(routine(0x1E), None);
        assert_eq!(routine(0x20), None);
        assert_eq!(routine(0xFF), None);
    }
}
