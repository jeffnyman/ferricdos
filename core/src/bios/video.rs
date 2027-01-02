//! The video services: interrupt 10h.
//!
//! A program that wants to put text on the screen has two choices. It
//! can write characters straight into video memory, which is fast and
//! is what most full-screen programs do. Or it can ask the BIOS, which
//! knows where the cursor is, moves it along, wraps at the edge, and
//! scrolls when the bottom is reached. Interrupt 10h is the asking,
//! with the function wanted in `AH`.
//!
//! Even programs that write to video memory themselves come here for
//! the rest: to set the video mode, to move or hide the cursor, to
//! find out what kind of display there is.
//!
//! The video modes are the VGA's color ones: text in 40 or 80 columns
//! (modes 0 to 3), the CGA's graphics (4 to 6), the EGA's (0Dh, 0Eh
//! and 10h) and the VGA's own (11h, 12h and 13h). The two modes for a
//! monochrome monitor, 7 and 0Fh, are not here. A text mode holds
//! eight pages of text, each a screenful, and a program can write to
//! any of them while showing another.
//!
//! In the graphics modes the same functions work, and the BIOS draws
//! the characters itself, dot by dot. That and the functions that set
//! and read single dots are in [`graphics`](super::graphics). The
//! functions that change the colors are in
//! [`palette`](super::palette), and the ones that choose a font in
//! [`fonts`](super::fonts).
//!
//! A few functions are not here: the light pen (04h), the fonts of
//! the text modes (most of 11h), the alternate functions (12h), and
//! saving and restoring the adapter's state (1Bh and 1Ch).
//!
//! What each function takes and returns, and the video fields of the
//! BIOS data area, follow the interrupt 10h entries and the memory map
//! in Ralf Brown's Interrupt List. What the adapter's registers mean
//! follows the FreeVGA Project's pages on the VGA.
//!
//! What a mode sets the registers to is in [`MODES`]. IBM's own
//! manuals describe the registers and do not list the values, so
//! these are from the mode tables two makers of compatible adapters
//! printed for the same modes: Appendix A of Video Seven's "V7VGA
//! Technical Reference Manual" (1988) and section 3.2.4 of Tseng
//! Labs' "ET4000 Graphics Controller" data book (1990). The two agree
//! on every value used here but one. For the text modes Tseng prints
//! a Miscellaneous Output value that selects the slower of the two
//! dot clocks, which cannot be right for a picture 720 dots wide, and
//! Video Seven's is used. The columns, rows, character height and
//! page size of each mode are from Video Seven's table alone.

use super::graphics::Screen;
use super::{data_area, fonts, palette, rom, state};
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::io::{IoBus, Ports};
use crate::memory::{Memory, physical_address};

/// The bit a program adds to a mode number to keep what is on the
/// screen.
const KEEP_SCREEN: u8 = 0x80;

/// How many rows of text the screen has in most modes, and how many
/// pages of text there are behind it in a text mode. How many rows
/// and columns there really are depends on the mode, and is kept in
/// the data area.
const ROWS: u8 = 25;
const PAGES: u8 = 8;

/// Where the text modes' video memory starts, and how much of it there
/// is, as a mask.
const VIDEO_MEMORY: u32 = 0xB8000;
const VIDEO_MEMORY_MASK: u32 = 0x7FFF;

/// What an empty place on the screen holds: a space, in gray on black.
const BLANK: u8 = b' ';
const GRAY_ON_BLACK: u8 = 0x07;

/// The characters that do something when written as on a teletype,
/// where everything else is put on the screen.
const BELL: u8 = 0x07;
const BACKSPACE: u8 = 0x08;
const LINE_FEED: u8 = 0x0A;
const CARRIAGE_RETURN: u8 = 0x0D;

/// The bits of the write string function's mode: whether the cursor
/// ends up after the string, and whether the string carries an
/// attribute after each character.
const STRING_MOVES_CURSOR: u8 = 0x01;
const STRING_HAS_ATTRIBUTES: u8 = 0x02;

/// The cursor a mode starts with, as programs name it: lines 6 and 7,
/// the bottom two of the eight a character had on IBM's first color
/// adapter.
const DEFAULT_CURSOR: u16 = 0x0607;

/// The bit of a cursor's starting line that hides it.
const CURSOR_HIDDEN: u8 = 0x20;

/// What the sequencer's first register holds when the adapter is
/// running and not held in reset.
const SEQUENCER_RESET: u8 = 0x03;

/// The CRT controller's ports in a color mode.
const CRTC_PORT: u16 = 0x3D4;

/// The CRT controller's registers the services write.
const CRTC_CURSOR_START: u8 = 0x0A;
const CRTC_CURSOR_END: u8 = 0x0B;
const CRTC_START_ADDRESS_HIGH: u8 = 0x0C;
const CRTC_START_ADDRESS_LOW: u8 = 0x0D;
const CRTC_CURSOR_LOCATION_HIGH: u8 = 0x0E;
const CRTC_CURSOR_LOCATION_LOW: u8 = 0x0F;
const CRTC_VERTICAL_RETRACE_END: u8 = 0x11;

/// Where a mode keeps what it shows, which decides how the screen is
/// cleared and how a page is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Characters and attributes at `B8000h`.
    Text,
    /// Dots at `B8000h`, laid out as on the CGA.
    CgaGraphics,
    /// Dots in the adapter's planes, at `A0000h`.
    PlanarGraphics,
}

/// Which colors a mode loads into the color table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Colors {
    /// The 64 colors of the EGA's better monitor. See [`ega_color`].
    Ega,
    /// The sixteen colors of the CGA's monitor, arranged as the modes
    /// with 200 lines name them. See [`cga_monitor_color`].
    CgaMonitor,
    /// The 256 colors of mode 13h. See [`vga_color`].
    Vga,
}

/// Everything that setting a mode needs to know about it.
pub(super) struct Mode {
    pub(super) kind: Kind,
    pub(super) columns: u8,
    /// The number of the last row of text.
    pub(super) last_row: u8,
    /// How many lines tall a character is.
    pub(super) character_height: u8,
    /// How many bytes of video memory a page takes.
    pub(super) page_bytes: u16,
    pub(super) pages: u8,
    pub(super) colors: Colors,
    /// What the CGA's mode and color registers would hold, for the
    /// modes that adapter had.
    cga_registers: Option<(u8, u8)>,
    misc_output: u8,
    /// The sequencer's registers from 01h. Register 00h is always 03h.
    sequencer: [u8; 4],
    crtc: [u8; 25],
    graphics: [u8; 9],
    /// The attribute controller's registers from 00h to 13h: the
    /// sixteen of the palette, then four more. Register 14h is always
    /// zero.
    attribute: [u8; 20],
}

/// The palette most modes use: where in the color table each of the
/// sixteen colors is found, among the EGA's 64. The odd one out is
/// color 6, which goes to entry 14h to come out brown and not dark
/// yellow.
pub(super) const EGA_PALETTE: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x14, 0x07, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F,
];

/// The palette of the sixteen-color modes with 200 lines, which were
/// made for the CGA's monitor: the bright colors are sixteen entries
/// up from the plain ones.
pub(super) const CGA_MONITOR_PALETTE: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17,
];

/// Puts a palette and the four registers after it together.
const fn attribute(palette: [u8; 16], rest: [u8; 4]) -> [u8; 20] {
    let mut registers = [0; 20];
    let mut number = 0;
    while number < 16 {
        registers[number] = palette[number];
        number += 1;
    }
    while number < 20 {
        registers[number] = rest[number - 16];
        number += 1;
    }
    registers
}

/// The modes, by number. See the module's notes for where the values
/// are from.
const MODES: [(u8, Mode); 13] = [
    (0x00, text_40(0x2C)),
    (0x01, text_40(0x28)),
    (0x02, text_80(0x2D)),
    (0x03, text_80(0x29)),
    (0x04, cga_320(0x2A)),
    (0x05, cga_320(0x2E)),
    // 640 by 200 in two colors.
    (
        0x06,
        Mode {
            kind: Kind::CgaGraphics,
            columns: 80,
            last_row: 24,
            character_height: 8,
            page_bytes: 0x4000,
            pages: 1,
            colors: Colors::CgaMonitor,
            cga_registers: Some((0x1E, 0x3F)),
            misc_output: 0x63,
            sequencer: [0x01, 0x01, 0x00, 0x06],
            crtc: [
                0x5F, 0x4F, 0x50, 0x82, 0x54, 0x80, 0xBF, 0x1F, 0x00, 0xC1, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x9C, 0x8E, 0x8F, 0x28, 0x00, 0x96, 0xB9, 0xC2, 0xFF,
            ],
            graphics: [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0D, 0x00, 0xFF],
            attribute: attribute(
                [
                    0x00, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17,
                    0x17, 0x17, 0x17,
                ],
                [0x01, 0x00, 0x01, 0x00],
            ),
        },
    ),
    // 320 by 200 in sixteen colors.
    (
        0x0D,
        Mode {
            kind: Kind::PlanarGraphics,
            columns: 40,
            last_row: 24,
            character_height: 8,
            page_bytes: 0x2000,
            pages: 8,
            colors: Colors::CgaMonitor,
            cga_registers: None,
            misc_output: 0x63,
            sequencer: [0x09, 0x0F, 0x00, 0x06],
            crtc: [
                0x2D, 0x27, 0x28, 0x90, 0x2B, 0x80, 0xBF, 0x1F, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x9C, 0x8E, 0x8F, 0x14, 0x00, 0x96, 0xB9, 0xE3, 0xFF,
            ],
            graphics: PLANAR_GRAPHICS,
            attribute: attribute(CGA_MONITOR_PALETTE, [0x01, 0x00, 0x0F, 0x00]),
        },
    ),
    // 640 by 200 in sixteen colors.
    (
        0x0E,
        Mode {
            kind: Kind::PlanarGraphics,
            columns: 80,
            last_row: 24,
            character_height: 8,
            page_bytes: 0x4000,
            pages: 4,
            colors: Colors::CgaMonitor,
            cga_registers: None,
            misc_output: 0x63,
            sequencer: [0x01, 0x0F, 0x00, 0x06],
            crtc: [
                0x5F, 0x4F, 0x50, 0x82, 0x54, 0x80, 0xBF, 0x1F, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x9C, 0x8E, 0x8F, 0x28, 0x00, 0x96, 0xB9, 0xE3, 0xFF,
            ],
            graphics: PLANAR_GRAPHICS,
            attribute: attribute(CGA_MONITOR_PALETTE, [0x01, 0x00, 0x0F, 0x00]),
        },
    ),
    // 640 by 350 in sixteen colors. The two tables differ on register
    // 14h here, which only matters to text; this is Tseng's value.
    (
        0x10,
        Mode {
            kind: Kind::PlanarGraphics,
            columns: 80,
            last_row: 24,
            character_height: 14,
            page_bytes: 0x8000,
            pages: 2,
            colors: Colors::Ega,
            cga_registers: None,
            misc_output: 0xA3,
            sequencer: [0x01, 0x0F, 0x00, 0x06],
            crtc: [
                0x5F, 0x4F, 0x50, 0x82, 0x54, 0x80, 0xBF, 0x1F, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x83, 0x85, 0x5D, 0x28, 0x0F, 0x63, 0xBA, 0xE3, 0xFF,
            ],
            graphics: PLANAR_GRAPHICS,
            attribute: attribute(EGA_PALETTE, [0x01, 0x00, 0x0F, 0x00]),
        },
    ),
    // 640 by 480 in two colors.
    (
        0x11,
        Mode {
            kind: Kind::PlanarGraphics,
            columns: 80,
            last_row: 29,
            character_height: 16,
            page_bytes: 0x9600,
            pages: 1,
            colors: Colors::Ega,
            cga_registers: None,
            misc_output: 0xE3,
            sequencer: [0x01, 0x0F, 0x00, 0x06],
            crtc: [
                0x5F, 0x4F, 0x50, 0x82, 0x54, 0x80, 0x0B, 0x3E, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0xEA, 0x8C, 0xDF, 0x28, 0x00, 0xE7, 0x04, 0xC3, 0xFF,
            ],
            graphics: [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x01, 0xFF],
            attribute: attribute(
                [
                    0x00, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F,
                    0x3F, 0x3F, 0x3F,
                ],
                [0x01, 0x00, 0x0F, 0x00],
            ),
        },
    ),
    // 640 by 480 in sixteen colors.
    (
        0x12,
        Mode {
            kind: Kind::PlanarGraphics,
            columns: 80,
            last_row: 29,
            character_height: 16,
            page_bytes: 0x9600,
            pages: 1,
            colors: Colors::Ega,
            cga_registers: None,
            misc_output: 0xE3,
            sequencer: [0x01, 0x0F, 0x00, 0x06],
            crtc: [
                0x5F, 0x4F, 0x50, 0x82, 0x54, 0x80, 0x0B, 0x3E, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0xEA, 0x8C, 0xDF, 0x28, 0x00, 0xE7, 0x04, 0xE3, 0xFF,
            ],
            graphics: PLANAR_GRAPHICS,
            attribute: attribute(EGA_PALETTE, [0x01, 0x00, 0x0F, 0x00]),
        },
    ),
    // 320 by 200 in 256 colors.
    (
        0x13,
        Mode {
            kind: Kind::PlanarGraphics,
            columns: 40,
            last_row: 24,
            character_height: 8,
            page_bytes: 0xFA00,
            pages: 1,
            colors: Colors::Vga,
            cga_registers: None,
            misc_output: 0x63,
            sequencer: [0x01, 0x0F, 0x00, 0x0E],
            crtc: [
                0x5F, 0x4F, 0x50, 0x82, 0x54, 0x80, 0xBF, 0x1F, 0x00, 0x41, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x9C, 0x8E, 0x8F, 0x28, 0x40, 0x96, 0xB9, 0xA3, 0xFF,
            ],
            graphics: [0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x05, 0x0F, 0xFF],
            attribute: attribute(
                [
                    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
                    0x0D, 0x0E, 0x0F,
                ],
                [0x41, 0x00, 0x0F, 0x00],
            ),
        },
    ),
];

/// The graphics controller's registers in the sixteen-color modes.
const PLANAR_GRAPHICS: [u8; 9] = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x0F, 0xFF];

/// The graphics controller's registers in the text modes.
const TEXT_GRAPHICS: [u8; 9] = [0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x0E, 0x00, 0xFF];

/// Text in 40 columns: modes 0 and 1, which differ only in what the
/// CGA's mode register would have held.
const fn text_40(cga_mode_register: u8) -> Mode {
    Mode {
        kind: Kind::Text,
        columns: 40,
        last_row: 24,
        character_height: 16,
        page_bytes: 0x0800,
        pages: 8,
        colors: Colors::Ega,
        cga_registers: Some((cga_mode_register, 0x30)),
        misc_output: 0x67,
        sequencer: [0x08, 0x03, 0x00, 0x02],
        crtc: [
            0x2D, 0x27, 0x28, 0x90, 0x2B, 0xA0, 0xBF, 0x1F, 0x00, 0x4F, 0x0D, 0x0E, 0x00, 0x00,
            0x00, 0x00, 0x9C, 0x8E, 0x8F, 0x14, 0x1F, 0x96, 0xB9, 0xA3, 0xFF,
        ],
        graphics: TEXT_GRAPHICS,
        attribute: attribute(EGA_PALETTE, [0x0C, 0x00, 0x0F, 0x08]),
    }
}

/// Text in 80 columns: modes 2 and 3, likewise.
const fn text_80(cga_mode_register: u8) -> Mode {
    Mode {
        kind: Kind::Text,
        columns: 80,
        last_row: 24,
        character_height: 16,
        page_bytes: 0x1000,
        pages: 8,
        colors: Colors::Ega,
        cga_registers: Some((cga_mode_register, 0x30)),
        misc_output: 0x67,
        sequencer: [0x00, 0x03, 0x00, 0x02],
        crtc: [
            0x5F, 0x4F, 0x50, 0x82, 0x55, 0x81, 0xBF, 0x1F, 0x00, 0x4F, 0x0D, 0x0E, 0x00, 0x00,
            0x00, 0x00, 0x9C, 0x8E, 0x8F, 0x28, 0x1F, 0x96, 0xB9, 0xA3, 0xFF,
        ],
        graphics: TEXT_GRAPHICS,
        attribute: attribute(EGA_PALETTE, [0x0C, 0x00, 0x0F, 0x08]),
    }
}

/// 320 by 200 in four colors: modes 4 and 5, likewise. The four are
/// black, bright cyan, bright magenta and bright white.
const fn cga_320(cga_mode_register: u8) -> Mode {
    Mode {
        kind: Kind::CgaGraphics,
        columns: 40,
        last_row: 24,
        character_height: 8,
        page_bytes: 0x4000,
        pages: 1,
        colors: Colors::CgaMonitor,
        cga_registers: Some((cga_mode_register, 0x30)),
        misc_output: 0x63,
        sequencer: [0x09, 0x03, 0x00, 0x02],
        crtc: [
            0x2D, 0x27, 0x28, 0x90, 0x2B, 0x80, 0xBF, 0x1F, 0x00, 0xC1, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x9C, 0x8E, 0x8F, 0x14, 0x00, 0x96, 0xB9, 0xA2, 0xFF,
        ],
        graphics: [0x00, 0x00, 0x00, 0x00, 0x00, 0x30, 0x0F, 0x00, 0xFF],
        attribute: attribute(
            [
                0x00, 0x13, 0x15, 0x17, 0x02, 0x04, 0x06, 0x07, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15,
                0x16, 0x17,
            ],
            [0x01, 0x00, 0x03, 0x00],
        ),
    }
}

/// What the BIOS knows about a mode, if it is one of its modes.
fn mode_named(number: u8) -> Option<&'static Mode> {
    MODES
        .iter()
        .find(|(named, _)| *named == number)
        .map(|(_, mode)| mode)
}

/// What the BIOS knows about the mode the screen is in. A program can
/// write anything to the data area, so a mode number that is not one
/// is taken as 80 columns of text.
pub(super) fn current_mode(mem: &Memory) -> &'static Mode {
    const FALLBACK: Mode = text_80(0x29);
    mode_named(mem.read_u8(data_area::address(data_area::VIDEO_MODE))).unwrap_or(&FALLBACK)
}

/// Written to the attribute controller's port after its registers are
/// set, to put the palette back in use.
const ATTRIBUTE_PALETTE_IN_USE: u8 = 0x20;

/// What the data area says about the adapter: one with 256 KB of
/// memory, which is in use.
const ADAPTER_INFO: u8 = 0x60;

/// Interrupt 10h: the video services.
///
/// A function this does not have returns with nothing changed.
pub(super) fn video_service(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let al = cpu.regs.get8(Reg8::AL);
    let bh = cpu.regs.get8(Reg8::BH);
    let bl = cpu.regs.get8(Reg8::BL);
    let cx = cpu.regs.get16(Reg16::CX);
    let dh = cpu.regs.get8(Reg8::DH);
    let dl = cpu.regs.get8(Reg8::DL);

    match cpu.regs.get8(Reg8::AH) {
        0x00 => set_mode(mem, ports, al),
        0x01 => set_cursor_shape(mem, ports, cx),
        0x02 => set_cursor_position(mem, ports, bh, dh, dl),
        0x03 => {
            // The shape comes back as it was asked for, and the place
            // is the page's own.
            let shape = mem.read_u16(data_area::address(data_area::CURSOR_SHAPE));
            cpu.regs.set16(Reg16::CX, shape);
            cpu.regs.set16(Reg16::DX, cursor_word(mem, bh));
        }
        0x05 => select_page(mem, ports, al),
        0x06 | 0x07 => {
            let down = cpu.regs.get8(Reg8::AH) == 0x07;
            let top_left = (cpu.regs.get8(Reg8::CH), cpu.regs.get8(Reg8::CL));
            scroll(mem, active_page(mem), down, al, bh, top_left, (dh, dl));
        }
        0x08 => {
            let [column, row] = cursor_word(mem, bh).to_le_bytes();
            let found = match Screen::of(mem, bh) {
                // In graphics there is no attribute to give back.
                Some(screen) => u16::from(screen.read(mem, row, column)),
                None => mem.read_u16(cell(mem, bh.min(PAGES - 1), row, column)),
            };
            cpu.regs.set16(Reg16::AX, found);
        }
        0x09 => write_character(mem, bh, al, Some(bl), cx),
        // In graphics every character is drawn in some color, so the
        // two functions that leave the colors alone in text take one
        // there, in BL.
        0x0A => write_character(mem, bh, al, in_graphics(mem).then_some(bl), cx),
        0x0B => palette::set_cga_colors(mem, ports, bh, bl),
        0x0C => {
            if let Some(screen) = Screen::of(mem, bh) {
                screen.write_dot(mem, cx, cpu.regs.get16(Reg16::DX), al);
            }
        }
        0x0D => {
            if let Some(screen) = Screen::of(mem, bh) {
                let color = screen.read_dot(mem, cx, cpu.regs.get16(Reg16::DX));
                cpu.regs.set8(Reg8::AL, color);
            }
        }
        0x0E => {
            let color = in_graphics(mem).then_some(bl);
            teletype(mem, ports, active_page(mem), al, color);
        }
        0x0F => {
            let mode = mem.read_u8(data_area::address(data_area::VIDEO_MODE));
            let kept = mem.read_u8(data_area::address(data_area::ADAPTER_INFO)) & KEEP_SCREEN;
            cpu.regs.set8(Reg8::AL, mode | kept);
            cpu.regs.set8(Reg8::AH, columns(mem));
            cpu.regs.set8(Reg8::BH, active_page(mem));
        }
        0x10 => palette::palette_service(cpu, mem, ports),
        0x11 => fonts::font_service(cpu, mem),
        0x12 if bl == 0x10 => state::report_memory(cpu),
        0x13 => {
            let string = (cpu.regs.seg(SegReg::ES), cpu.regs.get16(Reg16::BP));
            write_string(mem, ports, al, bh, bl, cx, (dh, dl), string);
        }
        // Function 1Ah with AL zero asks what display there is. AL
        // comes back as 1Ah to say the function exists, which is how a
        // program knows it has a VGA at all.
        0x1A if al == 0x00 => {
            cpu.regs.set8(Reg8::AL, 0x1A);
            cpu.regs.set8(Reg8::BL, state::VGA_WITH_COLOR_DISPLAY);
            cpu.regs.set8(Reg8::BH, 0x00);
        }
        0x1B => state::report_state(cpu, mem),
        _ => {}
    }
}

/// Sets the video mode: programs the adapter, fills in the data area,
/// and clears the screen unless asked not to.
///
/// A mode the BIOS does not have is ignored, and the screen stays as
/// it was.
pub(super) fn set_mode(mem: &mut Memory, ports: &mut Ports, number: u8) {
    let keep_screen = number & KEEP_SCREEN != 0;
    let number = number & !KEEP_SCREEN;
    let Some(mode) = mode_named(number) else {
        return;
    };

    program_adapter(ports, mode);
    // Memory has to hear how the adapter is set now before anything
    // is written to the screen. The machine passes that on after
    // each instruction, and this is still the middle of one.
    if let Some(access) = ports.take_video_access() {
        mem.set_video_access(access);
    }

    let mut set8 = |offset, value| mem.write_u8(data_area::address(offset), value);
    set8(data_area::VIDEO_MODE, number);
    set8(data_area::ACTIVE_PAGE, 0);
    if let Some((mode_register, color_register)) = mode.cga_registers {
        set8(data_area::MODE_REGISTER_COPY, mode_register);
        set8(data_area::COLOR_REGISTER_COPY, color_register);
    }
    set8(data_area::LAST_ROW, mode.last_row);
    let kept = if keep_screen { KEEP_SCREEN } else { 0 };
    set8(data_area::ADAPTER_INFO, ADAPTER_INFO | kept);

    let mut set16 = |offset, value| mem.write_u16(data_area::address(offset), value);
    set16(data_area::VIDEO_COLUMNS, u16::from(mode.columns));
    set16(data_area::VIDEO_PAGE_SIZE, mode.page_bytes);
    set16(data_area::VIDEO_PAGE_START, 0);
    set16(data_area::CURSOR_SHAPE, DEFAULT_CURSOR);
    set16(data_area::CRTC_PORT, CRTC_PORT);
    set16(
        data_area::CHARACTER_HEIGHT,
        u16::from(mode.character_height),
    );
    for page in 0..PAGES {
        set16(data_area::CURSOR_POSITIONS + u16::from(page) * 2, 0);
    }

    // The font for drawing text in graphics, at the height the mode's
    // characters have. Vector 43h is set in the text modes as well,
    // where nothing draws from it.
    let font = match mode.character_height {
        8 => rom::SMALL_FONT,
        14 => rom::MEDIUM_FONT,
        _ => rom::LARGE_FONT,
    };
    fonts::set_vector(mem, fonts::FONT_VECTOR, rom::SEGMENT, font);

    if !keep_screen {
        match mode.kind {
            Kind::Text => {
                for place in 0..=VIDEO_MEMORY_MASK / 2 {
                    mem.write_u8(VIDEO_MEMORY + place * 2, BLANK);
                    mem.write_u8(VIDEO_MEMORY + place * 2 + 1, GRAY_ON_BLACK);
                }
            }
            Kind::CgaGraphics => {
                for place in 0..=VIDEO_MEMORY_MASK {
                    mem.write_u8(VIDEO_MEMORY + place, 0);
                }
            }
            Kind::PlanarGraphics => mem.clear_video(),
        }
    }
}

/// Gives every register of the adapter its value for a mode, and
/// fills in the colors.
fn program_adapter(ports: &mut Ports, mode: &Mode) {
    ports.write_u8(0x3C2, mode.misc_output);

    ports.write_u8(0x3C4, 0x00);
    ports.write_u8(0x3C5, SEQUENCER_RESET);
    for (number, &value) in mode.sequencer.iter().enumerate() {
        ports.write_u8(0x3C4, number as u8 + 1);
        ports.write_u8(0x3C5, value);
    }

    // The CRT controller's timing registers may be locked from the
    // last time a mode was set. The lock is a bit of one of its own
    // registers, so that one is cleared first.
    write_crtc(ports, CRTC_VERTICAL_RETRACE_END, 0x00);
    for (number, &value) in mode.crtc.iter().enumerate() {
        write_crtc(ports, number as u8, value);
    }

    for (number, &value) in mode.graphics.iter().enumerate() {
        ports.write_u8(0x3CE, number as u8);
        ports.write_u8(0x3CF, value);
    }

    // Reading the status register makes sure the attribute controller
    // takes the next byte as a register number.
    ports.read_u8(0x3DA);
    let color_select = [0x00];
    for (number, &value) in mode.attribute.iter().chain(&color_select).enumerate() {
        ports.write_u8(0x3C0, number as u8);
        ports.write_u8(0x3C0, value);
    }
    ports.write_u8(0x3C0, ATTRIBUTE_PALETTE_IN_USE);

    // The color table: let every color number through, then fill in
    // as many entries as the mode has colors for, three bytes each.
    ports.write_u8(0x3C6, 0xFF);
    ports.write_u8(0x3C8, 0x00);
    let (entries, color): (u16, fn(u8) -> [u8; 3]) = match mode.colors {
        Colors::Ega => (64, ega_color),
        Colors::CgaMonitor => (64, cga_monitor_color),
        Colors::Vga => (256, vga_color),
    };
    for entry in 0..entries {
        for amount in color(entry as u8) {
            ports.write_u8(0x3C9, amount);
        }
    }
}

/// The red, green and blue of one of the first 64 entries of the color
/// table, in the text modes and the graphics modes with 350 lines or
/// more.
///
/// These 64 are the colors of IBM's earlier adapter, the EGA, whose
/// monitor took six wires: two each for red, green and blue, one worth
/// two thirds of full strength and one worth a third. The entry's
/// number is those six wires, as bits. From the bottom: blue, green
/// and red at two thirds, then blue, green and red at one third.
fn ega_color(entry: u8) -> [u8; 3] {
    let amount = |two_thirds: u8, one_third: u8| {
        let mut amount = 0;
        if entry & two_thirds != 0 {
            amount += 0x2A;
        }
        if entry & one_third != 0 {
            amount += 0x15;
        }
        amount
    };
    [amount(0x04, 0x20), amount(0x02, 0x10), amount(0x01, 0x08)]
}

/// One of the sixteen colors of the CGA and its monitor: a bit each
/// for blue, green and red, and a fourth that brightens all three.
/// Color 6 would be a dark yellow, and the monitor made it brown by
/// halving its green.
fn cga_color(number: u8) -> [u8; 3] {
    if number & 0x0F == 6 {
        return [0x2A, 0x15, 0x00];
    }
    let bright = if number & 0x08 != 0 { 0x15 } else { 0x00 };
    let amount = |bit: u8| bright + if number & bit != 0 { 0x2A } else { 0x00 };
    [amount(0x04), amount(0x02), amount(0x01)]
}

/// The red, green and blue of one of the first 64 entries of the
/// color table in the graphics modes with 200 lines.
///
/// Those modes were made for the CGA's monitor, which took four
/// wires: red, green and blue, and one for brightness. On the EGA's
/// connector the brightness wire was the one a better monitor used
/// for a third of green, the bit worth 10h. So here the low three
/// bits of an entry's number and that bit choose one of the CGA's
/// sixteen colors, and the other two bits change nothing. That is
/// what makes the palettes of these modes, which name their bright
/// colors as 10h to 17h, come out as IBM's manual says they do.
///
/// The manual gives the colors and not the table. The table is
/// worked out from them.
fn cga_monitor_color(entry: u8) -> [u8; 3] {
    cga_color(entry & 0x07 | (entry & 0x10) >> 1)
}

/// The sixteen grays of mode 13h, darkest first.
const GRAYS: [u8; 16] = [
    0x00, 0x05, 0x08, 0x0B, 0x0E, 0x11, 0x14, 0x18, 0x1C, 0x20, 0x24, 0x28, 0x2D, 0x32, 0x38, 0x3F,
];

/// The nine sets of 24 colors in mode 13h: the most there is of red,
/// green or blue in a set, the least, and the three steps between.
/// Three sets are at full brightness, three are darker and three
/// darker still, and within each three the colors get paler.
const SHADES: [(u8, u8, [u8; 3]); 9] = [
    (0x3F, 0x00, [0x10, 0x1F, 0x2F]),
    (0x3F, 0x1F, [0x27, 0x2F, 0x37]),
    (0x3F, 0x2D, [0x31, 0x36, 0x3A]),
    (0x1C, 0x00, [0x07, 0x0E, 0x15]),
    (0x1C, 0x0E, [0x11, 0x15, 0x18]),
    (0x1C, 0x14, [0x16, 0x18, 0x1A]),
    (0x10, 0x00, [0x04, 0x08, 0x0C]),
    (0x10, 0x08, [0x0A, 0x0C, 0x0E]),
    (0x10, 0x0B, [0x0C, 0x0D, 0x0F]),
];

/// The red, green and blue of an entry of the color table in mode
/// 13h.
///
/// IBM's manual says how the 256 are arranged: the sixteen colors of
/// the older adapters, then sixteen evenly spaced grays, then 216
/// colors made by going around the color wheel at three levels of
/// brightness and three of paleness. The last eight are black. Each
/// trip around the wheel is 24 colors: from blue through magenta,
/// red, yellow, green and cyan and back toward blue, one of the three
/// amounts moving a step at a time.
///
/// The manual does not print the numbers. The ones here are the
/// values the table is generally given as, and have not been checked
/// against a real adapter. Function 1017h of interrupt 10h on a real
/// VGA would settle them.
fn vga_color(entry: u8) -> [u8; 3] {
    match entry {
        0..16 => cga_color(entry),
        16..32 => [GRAYS[usize::from(entry - 16)]; 3],
        32..248 => {
            let (most, least, steps) = SHADES[usize::from(entry - 32) / 24];
            // The five amounts a color can have, from least to most.
            let level = |step: u8| match step {
                0 => least,
                4 => most,
                step => steps[usize::from(step - 1)],
            };
            // Around the wheel in six parts of four colors. In each
            // part one amount climbs or falls while one stays at the
            // most and one at the least.
            let place = (entry - 32) % 24;
            let (part, step) = (place / 4, place % 4);
            let (rising, falling) = (level(step), level(4 - step));
            match part {
                0 => [rising, least, most],
                1 => [most, least, falling],
                2 => [most, rising, least],
                3 => [falling, most, least],
                4 => [least, most, rising],
                _ => [least, falling, most],
            }
        }
        _ => [0x00; 3],
    }
}

/// Sets the shape of the cursor: the line of the character cell it
/// starts on in the high byte, and the line it ends on in the low.
///
/// Programs name those lines as they were on IBM's first color
/// adapter, where a character was eight lines tall. Here it is sixteen,
/// so the lines are moved: a cursor on lines 6 and 7 of eight belongs
/// on lines 13 and 14 of sixteen. The shape is remembered as it was
/// asked for, and that is what a program gets back if it asks.
fn set_cursor_shape(mem: &mut Memory, ports: &mut Ports, shape: u16) {
    mem.write_u16(data_area::address(data_area::CURSOR_SHAPE), shape);

    let [end, start] = shape.to_le_bytes();
    if start & CURSOR_HIDDEN != 0 {
        write_crtc(ports, CRTC_CURSOR_START, CURSOR_HIDDEN);
        return;
    }
    write_crtc(ports, CRTC_CURSOR_START, cursor_line(start & 0x1F));
    write_crtc(ports, CRTC_CURSOR_END, cursor_line(end & 0x1F));
}

/// Where a cursor line named for an eight-line character goes in a
/// sixteen-line one.
///
/// The top half stays at the top and the bottom half moves down by
/// seven, which leaves the last line of the cell clear below an
/// underline cursor. A line past the eighth is taken as already meant
/// for this cell.
fn cursor_line(line: u8) -> u8 {
    match line {
        0..=3 => line,
        4..=7 => line + 7,
        _ => line,
    }
}

/// Puts a page's cursor at a row and column. If it is the page being
/// shown, the cursor on the screen moves.
fn set_cursor_position(mem: &mut Memory, ports: &mut Ports, page: u8, row: u8, column: u8) {
    if page >= PAGES {
        return;
    }
    mem.write_u16(
        data_area::address(data_area::CURSOR_POSITIONS + u16::from(page) * 2),
        u16::from_le_bytes([column, row]),
    );
    if page == active_page(mem) {
        show_cursor(mem, ports);
    }
}

/// Makes a page the one on the screen. A page the mode does not have
/// is ignored.
fn select_page(mem: &mut Memory, ports: &mut Ports, page: u8) {
    let mode = current_mode(mem);
    if page >= mode.pages {
        return;
    }
    let start = u16::from(page) * page_bytes(mem);
    mem.write_u8(data_area::address(data_area::ACTIVE_PAGE), page);
    mem.write_u16(data_area::address(data_area::VIDEO_PAGE_START), start);

    // In text the adapter counts in characters, which are two bytes
    // each. In graphics it counts in bytes of a plane.
    let count = match mode.kind {
        Kind::Text => start / 2,
        Kind::CgaGraphics | Kind::PlanarGraphics => start,
    };
    let [low, high] = count.to_le_bytes();
    write_crtc(ports, CRTC_START_ADDRESS_HIGH, high);
    write_crtc(ports, CRTC_START_ADDRESS_LOW, low);
    show_cursor(mem, ports);
}

/// Moves the cursor on the screen to where the page being shown has
/// its cursor.
fn show_cursor(mem: &Memory, ports: &mut Ports) {
    let page = active_page(mem);
    let [column, row] = cursor_word(mem, page).to_le_bytes();
    let place = (u16::from(page) * page_bytes(mem) / 2)
        .wrapping_add(u16::from(row) * u16::from(columns(mem)))
        .wrapping_add(u16::from(column));

    let [low, high] = place.to_le_bytes();
    write_crtc(ports, CRTC_CURSOR_LOCATION_HIGH, high);
    write_crtc(ports, CRTC_CURSOR_LOCATION_LOW, low);
}

/// Prints a character on the page being shown, as function 0Eh does,
/// leaving the colors on the screen as they are.
pub(super) fn print(mem: &mut Memory, ports: &mut Ports, character: u8) {
    let page = active_page(mem);
    teletype(mem, ports, page, character, None);
}

/// The column the cursor is in on the page being shown.
pub(super) fn cursor_column(mem: &Memory) -> u8 {
    cursor_word(mem, active_page(mem)).to_le_bytes()[0]
}

/// Where the cursor is on the page being shown: its row and column.
pub(super) fn cursor(mem: &Memory) -> (u8, u8) {
    let [column, row] = cursor_word(mem, active_page(mem)).to_le_bytes();
    (row, column)
}

/// Moves the cursor of the page being shown.
pub(super) fn move_cursor(mem: &mut Memory, ports: &mut Ports, row: u8, column: u8) {
    let page = active_page(mem);
    set_cursor_position(mem, ports, page, row, column);
}

/// Puts a character and its attribute on the page being shown. In
/// graphics the attribute's foreground is the color it is drawn in.
pub(super) fn put_on_screen(mem: &mut Memory, row: u8, column: u8, character: u8, attribute: u8) {
    let page = active_page(mem);
    let attribute = if in_graphics(mem) {
        attribute & 0x0F
    } else {
        attribute
    };
    put(mem, page, row, column, character, Some(attribute));
}

/// Scrolls a window of the page being shown up by some lines, as
/// [`scroll`] does. No lines at all clears the window.
pub(super) fn scroll_screen(
    mem: &mut Memory,
    lines: u8,
    attribute: u8,
    top_left: (u8, u8),
    bottom_right: (u8, u8),
) {
    let page = active_page(mem);
    // The attribute is one for text. In graphics the lines left empty
    // are black.
    let attribute = if in_graphics(mem) { 0 } else { attribute };
    scroll(mem, page, false, lines, attribute, top_left, bottom_right);
}

/// Whether the screen is in a graphics mode.
fn in_graphics(mem: &Memory) -> bool {
    current_mode(mem).kind != Kind::Text
}

/// How many rows of text the screen has in the mode it is in.
///
/// A program can write anything to the data area, so a count that
/// could not be one is taken as 25.
pub(super) fn rows(mem: &Memory) -> u8 {
    match mem.read_u8(data_area::address(data_area::LAST_ROW)) {
        last @ 1..=98 => last + 1,
        _ => ROWS,
    }
}

/// How many columns of text the screen has in the mode it is in.
///
/// A program can write anything to the data area, so a count that
/// could not be one is taken as 80.
pub(super) fn columns(mem: &Memory) -> u8 {
    match mem.read_u16(data_area::address(data_area::VIDEO_COLUMNS)) {
        columns @ 1..=255 => columns as u8,
        _ => 80,
    }
}

/// How many bytes of video memory a page of text takes in the mode
/// the screen is in.
fn page_bytes(mem: &Memory) -> u16 {
    mem.read_u16(data_area::address(data_area::VIDEO_PAGE_SIZE))
}

/// The page being shown.
fn active_page(mem: &Memory) -> u8 {
    mem.read_u8(data_area::address(data_area::ACTIVE_PAGE))
}

/// Where a page's cursor is: the row in the high byte and the column
/// in the low. A page that does not exist has its cursor at the top
/// left.
fn cursor_word(mem: &Memory, page: u8) -> u16 {
    if page >= PAGES {
        return 0;
    }
    mem.read_u16(data_area::address(
        data_area::CURSOR_POSITIONS + u16::from(page) * 2,
    ))
}

/// The address in video memory of a row and column of a page. The
/// character is there and its attribute is in the byte after.
///
/// A cursor can be set to a row or column that is off the screen, so
/// the address is kept inside video memory whatever it is given.
fn cell(mem: &Memory, page: u8, row: u8, column: u8) -> u32 {
    let place = u32::from(row) * u32::from(columns(mem)) + u32::from(column);
    let offset = u32::from(page) * u32::from(page_bytes(mem)) + place * 2;
    VIDEO_MEMORY + (offset & VIDEO_MEMORY_MASK)
}

/// Scrolls a window of a page up or down by some lines, and fills the
/// lines left empty with spaces in the attribute given.
///
/// The window is named by its top left and bottom right corners, each
/// a row and a column. No lines at all, or as many as the window is
/// tall, means clear the whole window.
fn scroll(
    mem: &mut Memory,
    page: u8,
    down: bool,
    lines: u8,
    attribute: u8,
    (top, left): (u8, u8),
    (bottom, right): (u8, u8),
) {
    let bottom = bottom.min(rows(mem) - 1);
    let right = right.min(columns(mem) - 1);
    if top > bottom || left > right {
        return;
    }
    if let Some(screen) = Screen::of(mem, page) {
        screen.scroll(mem, down, lines, attribute, (top, left), (bottom, right));
        return;
    }
    let height = bottom - top + 1;
    let lines = if lines == 0 || lines > height {
        height
    } else {
        lines
    };

    // Going up, rows are filled from the top of the window, each from
    // the row some lines below it. Going down, it is the other way
    // around. Either way a row is read before anything writes to it.
    for step in 0..height {
        let (row, from) = if down {
            (bottom - step, (bottom - step).checked_sub(lines))
        } else {
            (top + step, Some(top + step + lines))
        };
        let from = from.filter(|from| (top..=bottom).contains(from));

        for column in left..=right {
            let moved = match from {
                Some(from) => mem.read_u16(cell(mem, page, from, column)),
                None => u16::from_le_bytes([BLANK, attribute]),
            };
            let place = cell(mem, page, row, column);
            mem.write_u16(place, moved);
        }
    }
}

/// Writes a character at a page's cursor, some number of times over,
/// without moving the cursor. With an attribute, each place gets it.
/// Without, each place keeps the attribute it had.
///
/// The copies run on from the cursor across the row and onto the rows
/// below, and stop at the end of the page.
fn write_character(mem: &mut Memory, page: u8, character: u8, attribute: Option<u8>, count: u16) {
    if page >= PAGES {
        return;
    }
    let [column, row] = cursor_word(mem, page).to_le_bytes();
    let columns = u32::from(columns(mem));
    let first = u32::from(row) * columns + u32::from(column);
    let end = u32::from(rows(mem)) * columns;

    for place in (first..end).take(usize::from(count)) {
        let row = (place / columns) as u8;
        let column = (place % columns) as u8;
        put(mem, page, row, column, character, attribute);
    }
}

/// Puts one character at a row and column of a page, with an attribute
/// if one is given. In graphics the attribute is the color to draw
/// in, and without one the character is drawn in gray.
fn put(mem: &mut Memory, page: u8, row: u8, column: u8, character: u8, attribute: Option<u8>) {
    if let Some(screen) = Screen::of(mem, page) {
        let color = attribute.unwrap_or(GRAY_ON_BLACK);
        screen.draw(mem, row, column, character, color);
        return;
    }
    let place = cell(mem, page, row, column);
    mem.write_u8(place, character);
    if let Some(attribute) = attribute {
        mem.write_u8(place + 1, attribute);
    }
}

/// Writes a character the way a teletype prints one: at the cursor,
/// which then moves along. At the end of a row the cursor goes to the
/// start of the next, and from the last row the page scrolls up to
/// make room.
///
/// Four characters are not printed but obeyed: a carriage return goes
/// to the start of the row, a line feed goes down a row, a backspace
/// goes back a column, and a bell would sound the speaker if there
/// were one.
fn teletype(mem: &mut Memory, ports: &mut Ports, page: u8, character: u8, attribute: Option<u8>) {
    let [column, row] = cursor_word(mem, page).to_le_bytes();
    let columns = columns(mem);
    let rows = rows(mem);
    let mut column = column.min(columns - 1);
    let mut row = row.min(rows - 1);

    match character {
        BELL => return,
        BACKSPACE => column = column.saturating_sub(1),
        LINE_FEED => row += 1,
        CARRIAGE_RETURN => column = 0,
        _ => {
            put(mem, page, row, column, character, attribute);
            column += 1;
            if column == columns {
                column = 0;
                row += 1;
            }
        }
    }

    if row == rows {
        row = rows - 1;
        // The new row at the bottom takes the attribute of what the
        // cursor was over before the scroll. In graphics it is black.
        let fill = if in_graphics(mem) {
            0
        } else {
            mem.read_u8(cell(mem, page, row, column) + 1)
        };
        scroll(mem, page, false, 1, fill, (0, 0), (rows - 1, columns - 1));
    }
    set_cursor_position(mem, ports, page, row, column);
}

/// Writes a string at a row and column of a page, a character at a
/// time as a teletype would.
///
/// The string is either characters alone, all written in one
/// attribute, or characters each followed by an attribute of its own.
/// Afterward the cursor is either left after the string or put back
/// where it was before.
#[allow(clippy::too_many_arguments)]
fn write_string(
    mem: &mut Memory,
    ports: &mut Ports,
    mode: u8,
    page: u8,
    attribute: u8,
    length: u16,
    (row, column): (u8, u8),
    (segment, offset): (u16, u16),
) {
    if page >= PAGES {
        return;
    }
    let cursor_before = cursor_word(mem, page).to_le_bytes();
    set_cursor_position(mem, ports, page, row, column);

    let mut offset = offset;
    let mut next = |mem: &Memory| {
        let byte = mem.read_u8(physical_address(segment, offset));
        offset = offset.wrapping_add(1);
        byte
    };
    for _ in 0..length {
        let character = next(mem);
        let attribute = if mode & STRING_HAS_ATTRIBUTES != 0 {
            next(mem)
        } else {
            attribute
        };
        teletype(mem, ports, page, character, Some(attribute));
    }

    if mode & STRING_MOVES_CURSOR == 0 {
        let [column, row] = cursor_before;
        set_cursor_position(mem, ports, page, row, column);
    }
}

/// Writes one of the CRT controller's registers.
fn write_crtc(ports: &mut Ports, number: u8, value: u8) {
    ports.write_u8(CRTC_PORT, number);
    ports.write_u8(CRTC_PORT + 1, value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bios::{self, post};
    use crate::cpu::CpuModel;

    /// The address of a row and column of a page of 80-column text,
    /// which is what nearly all of these tests are in.
    fn cell(page: u8, row: u8, column: u8) -> u32 {
        let place = u32::from(row) * 80 + u32::from(column);
        0xB8000 + u32::from(page) * 0x1000 + place * 2
    }

    /// A machine's parts just after the BIOS has set them up.
    fn set_up() -> (Cpu, Memory, Ports) {
        let mut cpu = Cpu::new(CpuModel::Intel8088);
        let mut mem = Memory::new();
        let mut ports = Ports::new();
        bios::install(&mut mem);
        post::power_on(&mut cpu, &mut mem, &mut ports);
        (cpu, mem, ports)
    }

    /// Calls a video function with the registers given and returns
    /// what `AX`, `BX`, `CX` and `DX` hold afterward.
    fn call(machine: &mut (Cpu, Memory, Ports), ax: u16, bx: u16, cx: u16, dx: u16) -> [u16; 4] {
        let (cpu, mem, ports) = machine;
        cpu.regs.set16(Reg16::AX, ax);
        cpu.regs.set16(Reg16::BX, bx);
        cpu.regs.set16(Reg16::CX, cx);
        cpu.regs.set16(Reg16::DX, dx);
        video_service(cpu, mem, ports);
        [Reg16::AX, Reg16::BX, Reg16::CX, Reg16::DX].map(|reg| cpu.regs.get16(reg))
    }

    /// Reads one of the CRT controller's registers.
    fn crtc(ports: &mut Ports, number: u8) -> u8 {
        ports.write_u8(0x3D4, number);
        ports.read_u8(0x3D5)
    }

    /// Where the cursor on the screen is, in characters from the start
    /// of video memory.
    fn cursor_on_screen(ports: &mut Ports) -> u16 {
        u16::from_be_bytes([crtc(ports, 0x0E), crtc(ports, 0x0F)])
    }

    #[test]
    fn setup_leaves_the_machine_in_mode_3() {
        let (_, mem, _) = set_up();

        assert_eq!(mem.read_u8(0x00449), 0x03);
        assert_eq!(mem.read_u16(0x0044A), 80);
        assert_eq!(mem.read_u16(0x0044C), 0x1000);
        assert_eq!(mem.read_u16(0x0044E), 0x0000);
        assert_eq!(mem.read_u16(0x00460), 0x0607);
        assert_eq!(mem.read_u8(0x00462), 0x00);
        assert_eq!(mem.read_u16(0x00463), 0x03D4);
        assert_eq!(mem.read_u8(0x00465), 0x29);
        assert_eq!(mem.read_u8(0x00466), 0x30);
        assert_eq!(mem.read_u8(0x00484), 24);
        assert_eq!(mem.read_u16(0x00485), 16);
        assert_eq!(mem.read_u8(0x00487), 0x60);
    }

    #[test]
    fn setup_clears_the_screen_to_gray_on_black_spaces() {
        let (_, mem, _) = set_up();

        for address in [0xB8000, 0xB8F9E, 0xBFFFE] {
            assert_eq!(mem.read_u8(address), b' ', "{address:05X}");
            assert_eq!(mem.read_u8(address + 1), 0x07, "{address:05X}");
        }
        // The memory on either side is not the screen's.
        assert_eq!(mem.read_u8(0xB7FFF), 0x00);
        assert_eq!(mem.read_u8(0xC0000), 0x00);
    }

    #[test]
    fn setting_the_mode_programs_the_adapter() {
        let (_, _, mut ports) = set_up();

        assert_eq!(ports.read_u8(0x3CC), 0x67);
        assert_eq!(crtc(&mut ports, 0x00), 0x5F);
        assert_eq!(crtc(&mut ports, 0x07), 0x1F);
        assert_eq!(crtc(&mut ports, 0x0A), 0x0D);
        assert_eq!(crtc(&mut ports, 0x0B), 0x0E);
        assert_eq!(crtc(&mut ports, 0x11), 0x8E);
        assert_eq!(crtc(&mut ports, 0x18), 0xFF);

        ports.write_u8(0x3C4, 0x04);
        assert_eq!(ports.read_u8(0x3C5), 0x02);
        ports.write_u8(0x3CE, 0x06);
        assert_eq!(ports.read_u8(0x3CF), 0x0E);

        // The attribute controller is left expecting a register
        // number, with its palette in use.
        assert_eq!(ports.read_u8(0x3C0), 0x20);
        ports.read_u8(0x3DA);
        ports.write_u8(0x3C0, 0x26);
        assert_eq!(ports.read_u8(0x3C1), 0x14);
        ports.write_u8(0x3C0, 0x06);
        ports.write_u8(0x3C0, 0x30);
        assert_eq!(ports.read_u8(0x3C1), 0x0C);
    }

    #[test]
    fn setting_the_mode_again_gets_past_the_locked_timing_registers() {
        let mut machine = set_up();
        // Unlock, spoil a timing register, and lock again.
        machine.2.write_u16(0x3D4, 0x0011);
        machine.2.write_u16(0x3D4, 0xAA00);
        machine.2.write_u16(0x3D4, 0x8E11);

        call(&mut machine, 0x0003, 0, 0, 0);

        assert_eq!(crtc(&mut machine.2, 0x00), 0x5F);
        assert_eq!(crtc(&mut machine.2, 0x11), 0x8E);
    }

    /// Reads a run of colors from the color table.
    fn colors(ports: &mut Ports, first: u8, count: usize) -> Vec<[u8; 3]> {
        ports.write_u8(0x3C7, first);
        (0..count)
            .map(|_| [0; 3].map(|_| ports.read_u8(0x3C9)))
            .collect()
    }

    #[test]
    fn the_color_table_holds_the_sixteen_text_colors_where_the_palette_looks() {
        let (_, _, mut ports) = set_up();

        assert_eq!(ports.read_u8(0x3C6), 0xFF);
        // Black, blue, green, cyan, red, magenta, then gray at 7.
        assert_eq!(
            colors(&mut ports, 0x00, 6),
            [
                [0x00, 0x00, 0x00],
                [0x00, 0x00, 0x2A],
                [0x00, 0x2A, 0x00],
                [0x00, 0x2A, 0x2A],
                [0x2A, 0x00, 0x00],
                [0x2A, 0x00, 0x2A],
            ]
        );
        assert_eq!(colors(&mut ports, 0x07, 1), [[0x2A, 0x2A, 0x2A]]);
        // Brown is at 14h: red at two thirds and green at one third.
        assert_eq!(colors(&mut ports, 0x14, 1), [[0x2A, 0x15, 0x00]]);
        // The bright colors are at 38h to 3Fh, from dark gray to
        // white.
        assert_eq!(colors(&mut ports, 0x38, 1), [[0x15, 0x15, 0x15]]);
        assert_eq!(colors(&mut ports, 0x3C, 1), [[0x3F, 0x15, 0x15]]);
        assert_eq!(colors(&mut ports, 0x3F, 1), [[0x3F, 0x3F, 0x3F]]);
        // Past the 64th entry nothing is filled in.
        assert_eq!(colors(&mut ports, 0x40, 1), [[0x00, 0x00, 0x00]]);
    }

    #[test]
    fn setting_the_mode_clears_the_screen_and_homes_every_cursor() {
        let mut machine = set_up();
        machine.1.write_u16(0xB8000, 0x1F41);
        call(&mut machine, 0x0200, 0x0000, 0, 0x0A14);
        call(&mut machine, 0x0200, 0x0300, 0, 0x0505);
        call(&mut machine, 0x0503, 0, 0, 0);

        call(&mut machine, 0x0003, 0, 0, 0);

        assert_eq!(machine.1.read_u16(0xB8000), 0x0720);
        assert_eq!(machine.1.read_u16(0x00450), 0x0000);
        assert_eq!(machine.1.read_u16(0x00456), 0x0000);
        assert_eq!(machine.1.read_u8(0x00462), 0x00);
        assert_eq!(cursor_on_screen(&mut machine.2), 0);
        assert_eq!(crtc(&mut machine.2, 0x0C), 0x00);
    }

    #[test]
    fn the_top_bit_of_the_mode_keeps_what_is_on_the_screen() {
        let mut machine = set_up();
        machine.1.write_u16(0xB8000, 0x1F41);

        call(&mut machine, 0x0083, 0, 0, 0);

        assert_eq!(machine.1.read_u16(0xB8000), 0x1F41);
        // The data area notes it, and the mode number is still 3.
        assert_eq!(machine.1.read_u8(0x00449), 0x03);
        assert_eq!(machine.1.read_u8(0x00487), 0xE0);
        // Asking for the mode gives the bit back.
        let [ax, ..] = call(&mut machine, 0x0F00, 0, 0, 0);
        assert_eq!(ax, 0x5083);
    }

    #[test]
    fn mode_2_is_mode_3_by_another_number() {
        let mut machine = set_up();
        let mode_3 = machine.2.clone();
        machine.1.write_u16(0xB8000, 0x1F41);

        call(&mut machine, 0x0002, 0, 0, 0);

        assert_eq!(machine.1.read_u16(0xB8000), 0x0720);
        assert_eq!(machine.1.read_u8(0x00449), 0x02);
        assert_eq!(machine.1.read_u8(0x00465), 0x2D);
        // The adapter cannot tell the two apart.
        assert_eq!(machine.2, mode_3);
    }

    #[test]
    fn a_mode_that_does_not_exist_changes_nothing() {
        let mut machine = set_up();
        machine.1.write_u16(0xB8000, 0x1F41);
        let before = machine.clone();

        // The two modes for a monochrome monitor, the numbers IBM
        // never used, and numbers past the last mode.
        for mode in [0x07, 0x08, 0x0C, 0x0F, 0x14, 0x7F, 0x87] {
            call(&mut machine, mode, 0, 0, 0);
        }

        assert_eq!(machine.1, before.1);
        assert_eq!(machine.2, before.2);
    }

    #[test]
    fn function_0f_gives_the_mode_the_width_and_the_page() {
        let mut machine = set_up();
        call(&mut machine, 0x0502, 0, 0, 0);

        let [ax, bx, ..] = call(&mut machine, 0x0F00, 0x1234, 0, 0);

        assert_eq!(ax, 0x5003);
        assert_eq!(bx, 0x0234);
    }

    #[test]
    fn function_2_moves_the_cursor_on_the_screen() {
        let mut machine = set_up();

        call(&mut machine, 0x0200, 0x0000, 0, 0x0A14);

        assert_eq!(machine.1.read_u16(0x00450), 0x0A14);
        assert_eq!(cursor_on_screen(&mut machine.2), 10 * 80 + 20);
    }

    #[test]
    fn function_3_gives_back_the_cursors_place_and_shape() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0000, 0, 0x1804);

        let [_, _, cx, dx] = call(&mut machine, 0x0300, 0x0000, 0, 0);

        assert_eq!(cx, 0x0607);
        assert_eq!(dx, 0x1804);
    }

    #[test]
    fn each_page_has_a_cursor_of_its_own() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0000, 0, 0x0101);

        // Moving another page's cursor does not move the one showing.
        call(&mut machine, 0x0200, 0x0200, 0, 0x0C28);

        assert_eq!(machine.1.read_u16(0x00454), 0x0C28);
        assert_eq!(cursor_on_screen(&mut machine.2), 81);
        let [_, _, _, dx] = call(&mut machine, 0x0300, 0x0200, 0, 0);
        assert_eq!(dx, 0x0C28);
        let [_, _, _, dx] = call(&mut machine, 0x0300, 0x0000, 0, 0);
        assert_eq!(dx, 0x0101);
    }

    #[test]
    fn a_page_that_does_not_exist_has_no_cursor_to_move() {
        let mut machine = set_up();
        let before = machine.clone();

        call(&mut machine, 0x0200, 0x0800, 0, 0x0C28);
        call(&mut machine, 0x0508, 0, 0, 0);

        assert_eq!(machine.1, before.1);
        assert_eq!(machine.2, before.2);
        let [_, _, _, dx] = call(&mut machine, 0x0300, 0x0800, 0, 0xFFFF);
        assert_eq!(dx, 0x0000);
    }

    #[test]
    fn function_5_shows_another_page_and_its_cursor() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0200, 0, 0x0102);

        call(&mut machine, 0x0502, 0, 0, 0);

        assert_eq!(machine.1.read_u8(0x00462), 0x02);
        assert_eq!(machine.1.read_u16(0x0044E), 0x2000);
        // The third page starts 4,096 characters into video memory.
        let start = u16::from_be_bytes([crtc(&mut machine.2, 0x0C), crtc(&mut machine.2, 0x0D)]);
        assert_eq!(start, 0x1000);
        assert_eq!(cursor_on_screen(&mut machine.2), 0x1000 + 82);
    }

    #[test]
    fn function_1_sets_the_cursors_shape() {
        let mut machine = set_up();

        // The whole of an eight-line character.
        call(&mut machine, 0x0100, 0, 0x0007, 0);

        assert_eq!(machine.1.read_u16(0x00460), 0x0007);
        assert_eq!(crtc(&mut machine.2, 0x0A), 0);
        assert_eq!(crtc(&mut machine.2, 0x0B), 14);
    }

    #[test]
    fn a_cursor_named_for_eight_lines_is_moved_to_fit_sixteen() {
        assert_eq!(cursor_line(0), 0);
        assert_eq!(cursor_line(3), 3);
        assert_eq!(cursor_line(4), 11);
        assert_eq!(cursor_line(6), 13);
        assert_eq!(cursor_line(7), 14);
        // Already a line of a sixteen-line character.
        assert_eq!(cursor_line(13), 13);
        assert_eq!(cursor_line(15), 15);
    }

    #[test]
    fn function_1_can_hide_the_cursor() {
        let mut machine = set_up();

        call(&mut machine, 0x0100, 0, 0x2000, 0);

        assert_eq!(machine.1.read_u16(0x00460), 0x2000);
        assert_eq!(crtc(&mut machine.2, 0x0A), 0x20);

        // And bring it back.
        call(&mut machine, 0x0100, 0, 0x0607, 0);
        assert_eq!(crtc(&mut machine.2, 0x0A), 13);
        assert_eq!(crtc(&mut machine.2, 0x0B), 14);
    }

    #[test]
    fn function_1a_says_there_is_a_vga_with_a_color_monitor() {
        let mut machine = set_up();

        let [ax, bx, ..] = call(&mut machine, 0x1A00, 0xFFFF, 0, 0);

        assert_eq!(ax, 0x1A1A);
        assert_eq!(bx, 0x0008);
    }

    #[test]
    fn a_function_that_does_not_exist_changes_nothing() {
        let mut machine = set_up();
        let before = machine.clone();

        for ax in [
            0x0400, 0x0B02, 0x1004, 0x1100, 0x1131, 0x1200, 0x1A01, 0x4F00, 0xFF00,
        ] {
            let registers = call(&mut machine, ax, 0x1111, 0x2222, 0x3333);
            assert_eq!(registers, [ax, 0x1111, 0x2222, 0x3333], "{ax:04X}");
        }

        assert_eq!(machine.1, before.1);
        assert_eq!(machine.2, before.2);
    }

    /// Fills the screen so that every place holds its row number as
    /// the character and its column number as the attribute.
    fn fill_with_coordinates(mem: &mut Memory) {
        for row in 0..25u8 {
            for column in 0..80u8 {
                mem.write_u16(cell(0, row, column), u16::from_le_bytes([row, column]));
            }
        }
    }

    /// The character at a row and column of the first page.
    fn character(mem: &Memory, row: u8, column: u8) -> u8 {
        mem.read_u8(cell(0, row, column))
    }

    /// The attribute at a row and column of the first page.
    fn attribute(mem: &Memory, row: u8, column: u8) -> u8 {
        mem.read_u8(cell(0, row, column) + 1)
    }

    /// The text on a row of the first page, without the spaces after
    /// it.
    fn text(mem: &Memory, row: u8) -> String {
        let line: String = (0..80)
            .map(|column| character(mem, row, column) as char)
            .collect();
        line.trim_end().to_string()
    }

    /// Writes each byte of a string as a teletype would.
    fn type_out(machine: &mut (Cpu, Memory, Ports), string: &str) {
        for byte in string.bytes() {
            call(machine, 0x0E00 | u16::from(byte), 0, 0, 0);
        }
    }

    #[test]
    fn function_6_scrolls_a_window_up() {
        let mut machine = set_up();
        fill_with_coordinates(&mut machine.1);

        // Two lines, in the window from row 5, column 10 to row 9,
        // column 19, filling with attribute 1Fh.
        call(&mut machine, 0x0602, 0x1F00, 0x050A, 0x0913);

        let mem = &machine.1;
        // Rows 7 to 9 moved up to 5 to 7.
        assert_eq!(character(mem, 5, 10), 7);
        assert_eq!(character(mem, 7, 19), 9);
        assert_eq!(attribute(mem, 7, 19), 19);
        // The two rows left at the bottom are blank.
        assert_eq!(mem.read_u16(cell(0, 8, 10)), 0x1F20);
        assert_eq!(mem.read_u16(cell(0, 9, 19)), 0x1F20);
        // Nothing outside the window moved.
        assert_eq!(character(mem, 4, 10), 4);
        assert_eq!(character(mem, 10, 10), 10);
        assert_eq!(character(mem, 5, 9), 5);
        assert_eq!(character(mem, 5, 20), 5);
    }

    #[test]
    fn function_7_scrolls_a_window_down() {
        let mut machine = set_up();
        fill_with_coordinates(&mut machine.1);

        call(&mut machine, 0x0702, 0x1F00, 0x050A, 0x0913);

        let mem = &machine.1;
        // Rows 5 to 7 moved down to 7 to 9.
        assert_eq!(character(mem, 7, 10), 5);
        assert_eq!(character(mem, 9, 19), 7);
        // The two rows left at the top are blank.
        assert_eq!(mem.read_u16(cell(0, 5, 10)), 0x1F20);
        assert_eq!(mem.read_u16(cell(0, 6, 19)), 0x1F20);
        assert_eq!(character(mem, 4, 10), 4);
        assert_eq!(character(mem, 10, 10), 10);
    }

    #[test]
    fn scrolling_by_no_lines_clears_the_window() {
        let mut machine = set_up();
        fill_with_coordinates(&mut machine.1);

        // The whole screen, which is how programs clear it.
        call(&mut machine, 0x0600, 0x1700, 0x0000, 0x184F);

        let mem = &machine.1;
        assert_eq!(mem.read_u16(cell(0, 0, 0)), 0x1720);
        assert_eq!(mem.read_u16(cell(0, 12, 40)), 0x1720);
        assert_eq!(mem.read_u16(cell(0, 24, 79)), 0x1720);
        // The next page is untouched.
        assert_eq!(mem.read_u16(cell(1, 0, 0)), 0x0720);
    }

    #[test]
    fn scrolling_by_more_lines_than_the_window_has_clears_it() {
        let mut machine = set_up();
        fill_with_coordinates(&mut machine.1);

        call(&mut machine, 0x0609, 0x0700, 0x0500, 0x094F);

        assert_eq!(text(&machine.1, 5), "");
        assert_eq!(text(&machine.1, 9), "");
        assert_eq!(character(&machine.1, 4, 0), 4);
        assert_eq!(character(&machine.1, 10, 0), 10);
    }

    #[test]
    fn a_window_that_runs_off_the_screen_stops_at_the_edge() {
        let mut machine = set_up();
        fill_with_coordinates(&mut machine.1);

        call(&mut machine, 0x0601, 0x0700, 0x1700, 0xFFFF);

        let mem = &machine.1;
        assert_eq!(character(mem, 23, 0), 24);
        assert_eq!(character(mem, 23, 79), 24);
        assert_eq!(text(mem, 24), "");
        // The page after is not scrolled into.
        assert_eq!(mem.read_u16(cell(1, 0, 0)), 0x0720);
    }

    #[test]
    fn a_window_with_its_corners_the_wrong_way_around_is_left_alone() {
        let mut machine = set_up();
        fill_with_coordinates(&mut machine.1);
        let before = machine.1.clone();

        call(&mut machine, 0x0601, 0x0700, 0x0A0A, 0x0505);

        assert_eq!(machine.1, before);
    }

    #[test]
    fn scrolling_works_on_the_page_being_shown() {
        let mut machine = set_up();
        machine.1.write_u16(cell(2, 1, 0), 0x0741);
        call(&mut machine, 0x0502, 0, 0, 0);

        call(&mut machine, 0x0601, 0x0700, 0x0000, 0x184F);

        assert_eq!(machine.1.read_u16(cell(2, 0, 0)), 0x0741);
    }

    #[test]
    fn function_8_reads_the_character_and_attribute_at_the_cursor() {
        let mut machine = set_up();
        machine.1.write_u16(cell(0, 3, 4), 0x1E41);
        machine.1.write_u16(cell(1, 0, 0), 0x2F42);
        call(&mut machine, 0x0200, 0x0000, 0, 0x0304);

        let [ax, ..] = call(&mut machine, 0x0800, 0x0000, 0, 0);
        assert_eq!(ax, 0x1E41);

        // Another page, at its own cursor.
        let [ax, ..] = call(&mut machine, 0x0800, 0x0100, 0, 0);
        assert_eq!(ax, 0x2F42);
    }

    #[test]
    fn function_9_writes_a_character_and_attribute_without_moving_the_cursor() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0000, 0, 0x0204);

        call(&mut machine, 0x0941, 0x001E, 3, 0);

        let mem = &machine.1;
        assert_eq!(mem.read_u16(cell(0, 2, 4)), 0x1E41);
        assert_eq!(mem.read_u16(cell(0, 2, 6)), 0x1E41);
        assert_eq!(mem.read_u16(cell(0, 2, 7)), 0x0720);
        assert_eq!(mem.read_u16(0x00450), 0x0204);
    }

    #[test]
    fn function_0a_writes_a_character_and_keeps_the_attribute_there() {
        let mut machine = set_up();
        machine.1.write_u16(cell(0, 0, 0), 0x4E20);

        call(&mut machine, 0x0A41, 0x00FF, 2, 0);

        assert_eq!(machine.1.read_u16(cell(0, 0, 0)), 0x4E41);
        assert_eq!(machine.1.read_u16(cell(0, 0, 1)), 0x0741);
    }

    #[test]
    fn copies_of_a_character_run_on_to_the_next_row_and_stop_at_the_end_of_the_page() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0000, 0, 0x184E);

        call(&mut machine, 0x0941, 0x001E, 0xFFFF, 0);

        let mem = &machine.1;
        assert_eq!(mem.read_u16(cell(0, 24, 78)), 0x1E41);
        assert_eq!(mem.read_u16(cell(0, 24, 79)), 0x1E41);
        assert_eq!(mem.read_u16(cell(0, 24, 77)), 0x0720);
        // Not into the 96 bytes between pages, or the page after.
        assert_eq!(mem.read_u16(0xB8FA0), 0x0720);
        assert_eq!(mem.read_u16(cell(1, 0, 0)), 0x0720);

        call(&mut machine, 0x0200, 0x0000, 0, 0x004F);
        call(&mut machine, 0x0942, 0x001E, 2, 0);
        assert_eq!(machine.1.read_u16(cell(0, 0, 79)), 0x1E42);
        assert_eq!(machine.1.read_u16(cell(0, 1, 0)), 0x1E42);
    }

    #[test]
    fn a_character_can_be_written_to_a_page_that_is_not_showing() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0300, 0, 0x0102);

        call(&mut machine, 0x0941, 0x031E, 1, 0);

        assert_eq!(machine.1.read_u16(cell(3, 1, 2)), 0x1E41);
        assert_eq!(machine.1.read_u16(0xBB000 + 82 * 2), 0x1E41);
    }

    #[test]
    fn function_0e_writes_a_character_and_moves_the_cursor_along() {
        let mut machine = set_up();

        type_out(&mut machine, "Hello");

        assert_eq!(text(&machine.1, 0), "Hello");
        assert_eq!(machine.1.read_u16(0x00450), 0x0005);
        assert_eq!(cursor_on_screen(&mut machine.2), 5);
        // The attribute that was there stays.
        assert_eq!(attribute(&machine.1, 0, 0), 0x07);
    }

    #[test]
    fn a_carriage_return_and_a_line_feed_start_a_new_line() {
        let mut machine = set_up();

        type_out(&mut machine, "one\r\ntwo");

        assert_eq!(text(&machine.1, 0), "one");
        assert_eq!(text(&machine.1, 1), "two");
        assert_eq!(machine.1.read_u16(0x00450), 0x0103);
    }

    #[test]
    fn a_line_feed_alone_goes_straight_down() {
        let mut machine = set_up();

        type_out(&mut machine, "ab\ncd");

        assert_eq!(text(&machine.1, 0), "ab");
        assert_eq!(text(&machine.1, 1), "  cd");
    }

    #[test]
    fn a_backspace_moves_back_without_erasing_and_stops_at_the_left_edge() {
        let mut machine = set_up();

        type_out(&mut machine, "ab\x08");
        assert_eq!(text(&machine.1, 0), "ab");
        assert_eq!(machine.1.read_u16(0x00450), 0x0001);

        type_out(&mut machine, "\x08\x08\x08");
        assert_eq!(machine.1.read_u16(0x00450), 0x0000);
    }

    #[test]
    fn a_bell_prints_nothing_and_moves_nothing() {
        let mut machine = set_up();
        type_out(&mut machine, "a");
        let before = machine.clone();

        type_out(&mut machine, "\x07");

        assert_eq!(machine.1, before.1);
        assert_eq!(machine.2, before.2);
    }

    #[test]
    fn typing_past_the_right_edge_wraps_to_the_next_row() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0000, 0, 0x034E);

        type_out(&mut machine, "abc");

        assert_eq!(character(&machine.1, 3, 78), b'a');
        assert_eq!(character(&machine.1, 3, 79), b'b');
        assert_eq!(character(&machine.1, 4, 0), b'c');
        assert_eq!(machine.1.read_u16(0x00450), 0x0401);
    }

    #[test]
    fn a_line_feed_on_the_last_row_scrolls_the_screen() {
        let mut machine = set_up();
        type_out(&mut machine, "top");
        call(&mut machine, 0x0200, 0x0000, 0, 0x0100);
        type_out(&mut machine, "second");
        call(&mut machine, 0x0200, 0x0000, 0, 0x1800);
        type_out(&mut machine, "last");

        type_out(&mut machine, "\r\n");

        assert_eq!(text(&machine.1, 0), "second");
        assert_eq!(text(&machine.1, 23), "last");
        assert_eq!(text(&machine.1, 24), "");
        assert_eq!(machine.1.read_u16(0x00450), 0x1800);
    }

    #[test]
    fn typing_into_the_last_place_on_the_screen_scrolls_it() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0000, 0, 0x184F);

        type_out(&mut machine, "x");

        assert_eq!(character(&machine.1, 23, 79), b'x');
        assert_eq!(text(&machine.1, 24), "");
        assert_eq!(machine.1.read_u16(0x00450), 0x1800);
    }

    #[test]
    fn the_row_a_scroll_brings_in_takes_the_attribute_under_the_cursor() {
        let mut machine = set_up();
        // A blue bottom row, as a program with a colored screen has.
        call(&mut machine, 0x0600, 0x1F00, 0x1800, 0x184F);
        call(&mut machine, 0x0200, 0x0000, 0, 0x1800);

        type_out(&mut machine, "\n");

        assert_eq!(attribute(&machine.1, 23, 0), 0x1F);
        assert_eq!(machine.1.read_u16(cell(0, 24, 0)), 0x1F20);
        assert_eq!(machine.1.read_u16(cell(0, 24, 79)), 0x1F20);
    }

    #[test]
    fn typing_goes_to_the_page_being_shown() {
        let mut machine = set_up();
        call(&mut machine, 0x0501, 0, 0, 0);

        // Whatever BH says.
        call(&mut machine, 0x0E41, 0x0500, 0, 0);

        assert_eq!(machine.1.read_u8(cell(1, 0, 0)), b'A');
        assert_eq!(machine.1.read_u16(0x00452), 0x0001);
        assert_eq!(machine.1.read_u8(cell(5, 0, 0)), b' ');
    }

    /// Calls the write string function on a string placed in memory at
    /// 2000:0010.
    fn write(machine: &mut (Cpu, Memory, Ports), mode: u8, bx: u16, at: u16, string: &[u8]) {
        machine.1.load(0x20010, string);
        machine.0.regs.set_seg(SegReg::ES, 0x2000);
        machine.0.regs.set16(Reg16::BP, 0x0010);
        let length = if mode & 0x02 != 0 {
            string.len() / 2
        } else {
            string.len()
        };
        call(machine, 0x1300 | u16::from(mode), bx, length as u16, at);
    }

    #[test]
    fn function_13_writes_a_string_in_one_attribute() {
        let mut machine = set_up();
        call(&mut machine, 0x0200, 0x0000, 0, 0x0A0A);

        write(&mut machine, 0x00, 0x001E, 0x0205, b"Hello");

        assert_eq!(text(&machine.1, 2), "     Hello");
        assert_eq!(attribute(&machine.1, 2, 5), 0x1E);
        assert_eq!(attribute(&machine.1, 2, 9), 0x1E);
        assert_eq!(attribute(&machine.1, 2, 10), 0x07);
        // The cursor is back where it was.
        assert_eq!(machine.1.read_u16(0x00450), 0x0A0A);
        assert_eq!(cursor_on_screen(&mut machine.2), 10 * 80 + 10);
    }

    #[test]
    fn function_13_can_leave_the_cursor_after_the_string() {
        let mut machine = set_up();

        write(&mut machine, 0x01, 0x001E, 0x0205, b"Hello");

        assert_eq!(machine.1.read_u16(0x00450), 0x020A);
    }

    #[test]
    fn function_13_can_take_an_attribute_with_each_character() {
        let mut machine = set_up();

        write(&mut machine, 0x03, 0x00FF, 0x0000, b"H\x1Ei\x2F");

        assert_eq!(machine.1.read_u16(cell(0, 0, 0)), 0x1E48);
        assert_eq!(machine.1.read_u16(cell(0, 0, 1)), 0x2F69);
        assert_eq!(machine.1.read_u16(0x00450), 0x0002);
    }

    #[test]
    fn a_string_obeys_carriage_returns_and_line_feeds() {
        let mut machine = set_up();

        write(&mut machine, 0x01, 0x0007, 0x0000, b"one\r\ntwo");

        assert_eq!(text(&machine.1, 0), "one");
        assert_eq!(text(&machine.1, 1), "two");
    }

    #[test]
    fn a_string_can_go_to_a_page_that_is_not_showing() {
        let mut machine = set_up();

        write(&mut machine, 0x01, 0x021E, 0x0100, b"Hi");

        assert_eq!(machine.1.read_u16(cell(2, 1, 0)), 0x1E48);
        assert_eq!(machine.1.read_u16(0x00454), 0x0102);
        // The cursor on the screen belongs to the first page still.
        assert_eq!(cursor_on_screen(&mut machine.2), 0);
    }

    // --- The other modes ---------------------------------------------------

    /// The size of the picture the adapter draws as it is set now.
    fn picture_size(machine: &mut (Cpu, Memory, Ports)) -> (usize, usize) {
        machine.2.draw_frame(&machine.1);
        machine.2.frame_size()
    }

    /// The dot of the picture at a place, drawn afresh.
    fn dot_at(machine: &mut (Cpu, Memory, Ports), x: usize, y: usize) -> u32 {
        let (width, _) = picture_size(machine);
        machine.2.framebuffer()[y * width + x]
    }

    #[test]
    fn every_mode_fills_in_the_data_area_and_gives_a_picture_of_its_size() {
        // (mode, columns, last row, character height, page size,
        //  picture)
        let modes = [
            (0x00, 40, 24, 16, 0x0800, (720, 400)),
            (0x01, 40, 24, 16, 0x0800, (720, 400)),
            (0x02, 80, 24, 16, 0x1000, (720, 400)),
            (0x03, 80, 24, 16, 0x1000, (720, 400)),
            (0x04, 40, 24, 8, 0x4000, (640, 400)),
            (0x05, 40, 24, 8, 0x4000, (640, 400)),
            (0x06, 80, 24, 8, 0x4000, (640, 400)),
            (0x0D, 40, 24, 8, 0x2000, (640, 400)),
            (0x0E, 80, 24, 8, 0x4000, (640, 400)),
            (0x10, 80, 24, 14, 0x8000, (640, 350)),
            (0x11, 80, 29, 16, 0x9600, (640, 480)),
            (0x12, 80, 29, 16, 0x9600, (640, 480)),
            (0x13, 40, 24, 8, 0xFA00, (640, 400)),
        ];
        for (mode, columns, last_row, height, page, picture) in modes {
            let mut machine = set_up();
            // Leave something behind for the mode to clear away.
            call(&mut machine, 0x0200, 0x0000, 0, 0x0505);

            call(&mut machine, mode, 0, 0, 0);

            let mem = &machine.1;
            assert_eq!(mem.read_u8(0x00449), mode as u8, "mode {mode:02X}");
            assert_eq!(mem.read_u16(0x0044A), columns, "mode {mode:02X}");
            assert_eq!(mem.read_u8(0x00484), last_row, "mode {mode:02X}");
            assert_eq!(mem.read_u16(0x00485), height, "mode {mode:02X}");
            assert_eq!(mem.read_u16(0x0044C), page, "mode {mode:02X}");
            assert_eq!(mem.read_u16(0x00450), 0x0000, "mode {mode:02X}");
            assert_eq!(mem.read_u16(0x00463), 0x03D4, "mode {mode:02X}");
            assert_eq!(picture_size(&mut machine), picture, "mode {mode:02X}");

            let [ax, ..] = call(&mut machine, 0x0F00, 0, 0, 0);
            assert_eq!(ax, columns << 8 | mode, "mode {mode:02X}");
        }
    }

    #[test]
    fn the_copies_of_the_cgas_registers_follow_its_modes() {
        let copies = [
            (0x00, 0x2C, 0x30),
            (0x01, 0x28, 0x30),
            (0x02, 0x2D, 0x30),
            (0x03, 0x29, 0x30),
            (0x04, 0x2A, 0x30),
            (0x05, 0x2E, 0x30),
            (0x06, 0x1E, 0x3F),
        ];
        let mut machine = set_up();
        for (mode, mode_register, color_register) in copies {
            call(&mut machine, mode, 0, 0, 0);
            assert_eq!(machine.1.read_u8(0x00465), mode_register);
            assert_eq!(machine.1.read_u8(0x00466), color_register);
        }
        // The CGA had no mode 13h, and the copies stay as they were.
        call(&mut machine, 0x0013, 0, 0, 0);
        assert_eq!(machine.1.read_u8(0x00465), 0x1E);
        assert_eq!(machine.1.read_u8(0x00466), 0x3F);
    }

    #[test]
    fn text_in_40_columns_wraps_at_the_fortieth() {
        let mut machine = set_up();
        call(&mut machine, 0x0001, 0, 0, 0);

        for character in "0123456789".repeat(4).bytes().chain(*b"ab") {
            call(&mut machine, 0x0E00 | u16::from(character), 0, 0, 0);
        }

        // A row is 40 characters, 80 bytes.
        assert_eq!(machine.1.read_u8(0xB8000 + 39 * 2), b'9');
        assert_eq!(machine.1.read_u8(0xB8000 + 40 * 2), b'a');
        assert_eq!(machine.1.read_u8(0xB8000 + 41 * 2), b'b');
        let [.., dx] = call(&mut machine, 0x0300, 0, 0, 0);
        assert_eq!(dx, 0x0102);
        assert_eq!(cursor_on_screen(&mut machine.2), 42);
    }

    #[test]
    fn text_in_40_columns_scrolls_by_rows_of_forty() {
        let mut machine = set_up();
        call(&mut machine, 0x0001, 0, 0, 0);
        machine.1.write_u8(0xB8000 + 40 * 2, b'x');
        // The last place of the last row.
        machine.1.write_u8(0xB8000 + (24 * 40 + 39) * 2, b'y');

        // Scroll the whole screen up a row, however wide it is said
        // to be.
        call(&mut machine, 0x0601, 0x0700, 0x0000, 0x184F);

        assert_eq!(machine.1.read_u8(0xB8000), b'x');
        assert_eq!(machine.1.read_u8(0xB8000 + (23 * 40 + 39) * 2), b'y');
        assert_eq!(machine.1.read_u8(0xB8000 + (24 * 40 + 39) * 2), b' ');
        // Nothing past the end of the page was touched.
        assert_eq!(machine.1.read_u16(0xB8000 + 25 * 40 * 2), 0x0720);
    }

    #[test]
    fn pages_of_40_column_text_are_half_as_far_apart() {
        let mut machine = set_up();
        call(&mut machine, 0x0001, 0, 0, 0);

        call(&mut machine, 0x0501, 0, 0, 0);
        call(&mut machine, 0x0E00 | u16::from(b'p'), 0, 0, 0);

        assert_eq!(machine.1.read_u8(0xB8800), b'p');
        assert_eq!(machine.1.read_u16(0x0044E), 0x0800);
        // The adapter counts in characters.
        assert_eq!(crtc(&mut machine.2, 0x0C), 0x04);
        assert_eq!(cursor_on_screen(&mut machine.2), 0x0401);
    }

    #[test]
    fn a_character_of_40_column_text_is_drawn_twice_as_wide() {
        let mut machine = set_up();
        call(&mut machine, 0x0001, 0, 0, 0);
        // A solid block in white, in the second column.
        machine.1.write_u16(0xB8002, 0x0FDB);
        // Hide the cursor.
        call(&mut machine, 0x0100, 0, 0x2000, 0);

        assert_eq!(dot_at(&mut machine, 17, 0), 0xFF00_0000);
        assert_eq!(dot_at(&mut machine, 18, 0), 0xFFFF_FFFF);
        assert_eq!(dot_at(&mut machine, 35, 0), 0xFFFF_FFFF);
        assert_eq!(dot_at(&mut machine, 36, 0), 0xFF00_0000);
    }

    #[test]
    fn a_graphics_mode_clears_its_own_memory() {
        let mut machine = set_up();
        call(&mut machine, 0x0013, 0, 0, 0);
        machine.1.write_u8(0xA0000, 0x55);
        machine.1.write_u8(0xAF9FF, 0x66);

        call(&mut machine, 0x0013, 0, 0, 0);
        assert_eq!(machine.1.read_u8(0xA0000), 0x00);
        assert_eq!(machine.1.read_u8(0xAF9FF), 0x00);

        // The CGA's modes keep theirs where text is.
        call(&mut machine, 0x0003, 0, 0, 0);
        call(&mut machine, 0x0004, 0, 0, 0);
        assert_eq!(machine.1.read_u16(0xB8000), 0x0000);
        assert_eq!(machine.1.read_u16(0xBBFFE), 0x0000);
    }

    #[test]
    fn the_top_bit_keeps_what_is_in_a_graphics_mode_too() {
        let mut machine = set_up();
        call(&mut machine, 0x0013, 0, 0, 0);
        machine.1.write_u8(0xA0000, 0x55);

        call(&mut machine, 0x0093, 0, 0, 0);

        assert_eq!(machine.1.read_u8(0xA0000), 0x55);
        assert_eq!(machine.1.read_u8(0x00449), 0x13);
    }

    #[test]
    fn a_planar_mode_puts_video_memory_in_the_planes_at_once() {
        let mut machine = set_up();

        call(&mut machine, 0x0013, 0, 0, 0);
        // No instruction has run since, and memory already knows.
        machine.1.write_u8(0xA0005, 0x77);

        assert_eq!(machine.1.video().plane(1)[4], 0x77);
    }

    #[test]
    fn going_back_to_text_gives_the_window_back_to_ordinary_memory() {
        let mut machine = set_up();
        call(&mut machine, 0x0012, 0, 0, 0);

        call(&mut machine, 0x0003, 0, 0, 0);
        machine.1.write_u8(0xA0000, 0x42);

        assert_eq!(machine.1.read_u8(0xA0000), 0x42);
        // Nothing went to the planes, which no program has used.
        assert!(machine.1.video().plane(0).is_empty());
        assert_eq!(machine.1.read_u16(0xB8000), 0x0720);
        assert_eq!(picture_size(&mut machine), (720, 400));
    }

    #[test]
    fn mode_13h_loads_all_256_colors() {
        let mut machine = set_up();
        call(&mut machine, 0x0013, 0, 0, 0);
        let ports = &mut machine.2;

        // The sixteen colors of the older adapters.
        assert_eq!(colors(ports, 0x01, 1), [[0x00, 0x00, 0x2A]]);
        assert_eq!(colors(ports, 0x06, 1), [[0x2A, 0x15, 0x00]]);
        assert_eq!(colors(ports, 0x07, 1), [[0x2A, 0x2A, 0x2A]]);
        assert_eq!(colors(ports, 0x08, 1), [[0x15, 0x15, 0x15]]);
        assert_eq!(colors(ports, 0x0C, 1), [[0x3F, 0x15, 0x15]]);
        assert_eq!(colors(ports, 0x0F, 1), [[0x3F, 0x3F, 0x3F]]);
        // Sixteen grays.
        assert_eq!(colors(ports, 0x10, 1), [[0x00, 0x00, 0x00]]);
        assert_eq!(colors(ports, 0x17, 1), [[0x18, 0x18, 0x18]]);
        assert_eq!(colors(ports, 0x1F, 1), [[0x3F, 0x3F, 0x3F]]);
        // Once around the color wheel at full strength: blue, toward
        // magenta, magenta, red, yellow, green, cyan, toward blue.
        assert_eq!(
            colors(ports, 0x20, 5),
            [
                [0x00, 0x00, 0x3F],
                [0x10, 0x00, 0x3F],
                [0x1F, 0x00, 0x3F],
                [0x2F, 0x00, 0x3F],
                [0x3F, 0x00, 0x3F],
            ]
        );
        assert_eq!(colors(ports, 0x25, 1), [[0x3F, 0x00, 0x2F]]);
        assert_eq!(colors(ports, 0x28, 1), [[0x3F, 0x00, 0x00]]);
        assert_eq!(colors(ports, 0x2C, 1), [[0x3F, 0x3F, 0x00]]);
        assert_eq!(colors(ports, 0x30, 1), [[0x00, 0x3F, 0x00]]);
        assert_eq!(colors(ports, 0x34, 1), [[0x00, 0x3F, 0x3F]]);
        assert_eq!(colors(ports, 0x37, 1), [[0x00, 0x10, 0x3F]]);
        // The same again, paler, and then paler still.
        assert_eq!(colors(ports, 0x38, 1), [[0x1F, 0x1F, 0x3F]]);
        assert_eq!(colors(ports, 0x50, 1), [[0x2D, 0x2D, 0x3F]]);
        // Darker, and darker again.
        assert_eq!(colors(ports, 0x68, 1), [[0x00, 0x00, 0x1C]]);
        assert_eq!(colors(ports, 0xB0, 1), [[0x00, 0x00, 0x10]]);
        // The last of the 216, and the eight left over.
        assert_eq!(colors(ports, 0xF7, 1), [[0x0B, 0x0C, 0x10]]);
        assert_eq!(colors(ports, 0xF8, 1), [[0x00, 0x00, 0x00]]);
        assert_eq!(colors(ports, 0xFF, 1), [[0x00, 0x00, 0x00]]);
    }

    #[test]
    fn the_200_line_modes_have_the_cgas_colors_where_their_palettes_look() {
        let mut machine = set_up();
        call(&mut machine, 0x000D, 0, 0, 0);
        let ports = &mut machine.2;

        // The plain colors are at 0 to 7 and the bright ones at 10h
        // to 17h.
        assert_eq!(colors(ports, 0x04, 1), [[0x2A, 0x00, 0x00]]);
        assert_eq!(colors(ports, 0x06, 1), [[0x2A, 0x15, 0x00]]);
        assert_eq!(colors(ports, 0x10, 1), [[0x15, 0x15, 0x15]]);
        assert_eq!(colors(ports, 0x14, 1), [[0x3F, 0x15, 0x15]]);
        assert_eq!(colors(ports, 0x16, 1), [[0x3F, 0x3F, 0x15]]);
        assert_eq!(colors(ports, 0x17, 1), [[0x3F, 0x3F, 0x3F]]);
    }

    #[test]
    fn four_color_graphics_start_with_cyan_magenta_and_white() {
        let mut machine = set_up();
        call(&mut machine, 0x0004, 0, 0, 0);
        // Four dots: colors 1, 2, 3 and 0.
        machine.1.write_u8(0xB8000, 0b01_10_11_00);

        assert_eq!(dot_at(&mut machine, 0, 0), 0xFF55_FFFF);
        assert_eq!(dot_at(&mut machine, 2, 0), 0xFFFF_55FF);
        assert_eq!(dot_at(&mut machine, 4, 0), 0xFFFF_FFFF);
        assert_eq!(dot_at(&mut machine, 6, 0), 0xFF00_0000);
    }

    #[test]
    fn two_color_graphics_are_white_on_black() {
        let mut machine = set_up();
        call(&mut machine, 0x0006, 0, 0, 0);
        machine.1.write_u8(0xB8000, 0x80);

        assert_eq!(dot_at(&mut machine, 0, 0), 0xFFFF_FFFF);
        assert_eq!(dot_at(&mut machine, 1, 0), 0xFF00_0000);
    }

    #[test]
    fn sixteen_color_graphics_show_the_sixteen_colors() {
        // The 200-line modes and the others get there by different
        // palettes and different color tables.
        for mode in [0x000D, 0x000E, 0x0010, 0x0012] {
            let mut machine = set_up();
            call(&mut machine, mode, 0, 0, 0);
            // Eight dots in a row: colors 6, 12 and 15, then black.
            let planes = [0b0010_0000, 0b1010_0000, 0b1110_0000, 0b0110_0000];
            for (plane, byte) in planes.into_iter().enumerate() {
                machine.2.write_u16(0x3C4, 0x0002 | 0x0100 << plane);
                if let Some(access) = machine.2.take_video_access() {
                    machine.1.set_video_access(access);
                }
                machine.1.write_u8(0xA0000, byte);
            }

            let wide = if mode == 0x000D { 2 } else { 1 };
            assert_eq!(dot_at(&mut machine, 0, 0), 0xFFAA_5500, "{mode:02X}");
            assert_eq!(dot_at(&mut machine, wide, 0), 0xFFFF_5555, "{mode:02X}");
            assert_eq!(dot_at(&mut machine, 2 * wide, 0), 0xFFFF_FFFF, "{mode:02X}");
            assert_eq!(dot_at(&mut machine, 3 * wide, 0), 0xFF00_0000, "{mode:02X}");
        }
    }

    #[test]
    fn mode_11h_is_white_on_black() {
        let mut machine = set_up();
        call(&mut machine, 0x0011, 0, 0, 0);
        machine.1.write_u8(0xA0000, 0x40);

        assert_eq!(dot_at(&mut machine, 0, 0), 0xFF00_0000);
        assert_eq!(dot_at(&mut machine, 1, 0), 0xFFFF_FFFF);
    }

    #[test]
    fn a_page_of_graphics_is_chosen_by_where_the_adapter_starts() {
        let mut machine = set_up();
        call(&mut machine, 0x000D, 0, 0, 0);

        call(&mut machine, 0x0503, 0, 0, 0);

        assert_eq!(machine.1.read_u8(0x00462), 3);
        assert_eq!(machine.1.read_u16(0x0044E), 0x6000);
        // In graphics the adapter counts in bytes.
        assert_eq!(crtc(&mut machine.2, 0x0C), 0x60);
        assert_eq!(crtc(&mut machine.2, 0x0D), 0x00);
    }

    #[test]
    fn a_mode_has_only_so_many_pages() {
        // (mode, pages)
        for (mode, pages) in [
            (0x0D, 8),
            (0x0E, 4),
            (0x10, 2),
            (0x12, 1),
            (0x13, 1),
            (0x04, 1),
        ] {
            let mut machine = set_up();
            call(&mut machine, mode, 0, 0, 0);

            call(&mut machine, 0x0500 | (pages - 1), 0, 0, 0);
            assert_eq!(machine.1.read_u8(0x00462), (pages - 1) as u8, "{mode:02X}");
            call(&mut machine, 0x0500 | pages, 0, 0, 0);
            assert_eq!(machine.1.read_u8(0x00462), (pages - 1) as u8, "{mode:02X}");
        }
    }
}
