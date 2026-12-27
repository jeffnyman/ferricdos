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
//! There is one video mode, 80 columns by 25 rows of color text, which
//! is mode 3. Mode 2 is the same mode by another number. It holds
//! eight pages of text, each a screenful, and a program can write to
//! any of them while showing another.
//!
//! What each function takes and returns, and the video fields of the
//! BIOS data area, follow the interrupt 10h entries and the memory map
//! in Ralf Brown's Interrupt List. How the adapter's registers are
//! programmed follows the FreeVGA Project's pages on the VGA.

use super::data_area;
use crate::cpu::{Cpu, Reg8, Reg16};
use crate::io::{IoBus, Ports};
use crate::memory::Memory;

/// The one video mode there is, and the bit a program adds to the mode
/// number to keep what is on the screen.
const TEXT_MODE: u8 = 0x03;
const KEEP_SCREEN: u8 = 0x80;

/// The shape of the screen, and of the pages of text behind it.
const COLUMNS: u8 = 80;
const ROWS: u8 = 25;
const PAGES: u8 = 8;

/// How many bytes of video memory a page takes. A screenful needs
/// 4,000, and each page gets a round 4,096.
const PAGE_BYTES: u16 = 0x1000;

/// Where the text modes' video memory starts, and how much of it there
/// is, as a mask.
const VIDEO_MEMORY: u32 = 0xB8000;
const VIDEO_MEMORY_MASK: u32 = 0x7FFF;

/// What an empty place on the screen holds: a space, in gray on black.
const BLANK: u8 = b' ';
const GRAY_ON_BLACK: u8 = 0x07;

/// The cursor a mode starts with, as programs name it: lines 6 and 7,
/// the bottom two of the eight a character had on IBM's first color
/// adapter.
const DEFAULT_CURSOR: u16 = 0x0607;

/// The bit of a cursor's starting line that hides it.
const CURSOR_HIDDEN: u8 = 0x20;

/// How many lines a character has here.
const CHARACTER_HEIGHT: u16 = 16;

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

/// What the adapter's registers hold in mode 3.
///
/// These are the standard values for 80 by 25 text at 720 by 400. The
/// adapter here only acts on a few of them, but programs read them
/// back, so they are all set.
const MISC_OUTPUT: u8 = 0x67;
const SEQUENCER: [u8; 5] = [0x03, 0x00, 0x03, 0x00, 0x02];
const CRTC: [u8; 25] = [
    0x5F, 0x4F, 0x50, 0x82, 0x55, 0x81, 0xBF, 0x1F, 0x00, 0x4F, 0x0D, 0x0E, 0x00, 0x00, 0x00, 0x00,
    0x9C, 0x8E, 0x8F, 0x28, 0x1F, 0x96, 0xB9, 0xA3, 0xFF,
];
const GRAPHICS: [u8; 9] = [0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x0E, 0x00, 0xFF];

/// The attribute controller's registers in mode 3. The first sixteen
/// are the palette: where in the color table each of the sixteen text
/// colors is found. The odd one out is color 6, which goes to entry
/// 14h to come out brown and not dark yellow.
const ATTRIBUTE: [u8; 21] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x14, 0x07, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F,
    0x0C, 0x00, 0x0F, 0x08, 0x00,
];

/// Written to the attribute controller's port after its registers are
/// set, to put the palette back in use.
const ATTRIBUTE_PALETTE_IN_USE: u8 = 0x20;

/// How many entries of the color table a text mode fills in.
const TEXT_COLORS: u8 = 64;

/// What the two older adapters' mode and color registers would hold in
/// this mode. The BIOS keeps a copy of each in the data area, and some
/// programs look there.
const MODE_REGISTER_COPY: u8 = 0x29;
const COLOR_REGISTER_COPY: u8 = 0x30;

/// What the data area says about the adapter: one with 256 KB of
/// memory, which is in use.
const ADAPTER_INFO: u8 = 0x60;

/// The answer to "what display is there": a VGA with a color monitor.
const DISPLAY_VGA_COLOR: u8 = 0x08;

/// Interrupt 10h: the video services.
///
/// A function this does not have returns with nothing changed.
pub(super) fn video_service(cpu: &mut Cpu, mem: &mut Memory, ports: &mut Ports) {
    let al = cpu.regs.get8(Reg8::AL);
    let bh = cpu.regs.get8(Reg8::BH);
    let dh = cpu.regs.get8(Reg8::DH);
    let dl = cpu.regs.get8(Reg8::DL);

    match cpu.regs.get8(Reg8::AH) {
        0x00 => set_mode(mem, ports, al),
        0x01 => set_cursor_shape(mem, ports, cpu.regs.get16(Reg16::CX)),
        0x02 => set_cursor_position(mem, ports, bh, dh, dl),
        0x03 => {
            // The shape comes back as it was asked for, and the place
            // is the page's own.
            let shape = mem.read_u16(data_area::address(data_area::CURSOR_SHAPE));
            cpu.regs.set16(Reg16::CX, shape);
            cpu.regs.set16(Reg16::DX, cursor_word(mem, bh));
        }
        0x05 => select_page(mem, ports, al),
        0x0F => {
            let mode = mem.read_u8(data_area::address(data_area::VIDEO_MODE));
            let kept = mem.read_u8(data_area::address(data_area::ADAPTER_INFO)) & KEEP_SCREEN;
            cpu.regs.set8(Reg8::AL, mode | kept);
            cpu.regs.set8(Reg8::AH, COLUMNS);
            cpu.regs.set8(Reg8::BH, active_page(mem));
        }
        // Function 1Ah with AL zero asks what display there is. AL
        // comes back as 1Ah to say the function exists, which is how a
        // program knows it has a VGA at all.
        0x1A if al == 0x00 => {
            cpu.regs.set8(Reg8::AL, 0x1A);
            cpu.regs.set8(Reg8::BL, DISPLAY_VGA_COLOR);
            cpu.regs.set8(Reg8::BH, 0x00);
        }
        _ => {}
    }
}

/// Sets the video mode: programs the adapter, fills in the data area,
/// and clears the screen unless asked not to.
///
/// Anything but the text mode is ignored, and the screen stays as it
/// was.
pub(super) fn set_mode(mem: &mut Memory, ports: &mut Ports, mode: u8) {
    let keep_screen = mode & KEEP_SCREEN != 0;
    // Mode 2 is mode 3 for a monitor without color, and on a VGA they
    // are the same.
    if !matches!(mode & !KEEP_SCREEN, 0x02 | TEXT_MODE) {
        return;
    }

    program_adapter(ports);

    let mut set8 = |offset, value| mem.write_u8(data_area::address(offset), value);
    set8(data_area::VIDEO_MODE, TEXT_MODE);
    set8(data_area::ACTIVE_PAGE, 0);
    set8(data_area::MODE_REGISTER_COPY, MODE_REGISTER_COPY);
    set8(data_area::COLOR_REGISTER_COPY, COLOR_REGISTER_COPY);
    set8(data_area::LAST_ROW, ROWS - 1);
    let kept = if keep_screen { KEEP_SCREEN } else { 0 };
    set8(data_area::ADAPTER_INFO, ADAPTER_INFO | kept);

    let mut set16 = |offset, value| mem.write_u16(data_area::address(offset), value);
    set16(data_area::VIDEO_COLUMNS, u16::from(COLUMNS));
    set16(data_area::VIDEO_PAGE_SIZE, PAGE_BYTES);
    set16(data_area::VIDEO_PAGE_START, 0);
    set16(data_area::CURSOR_SHAPE, DEFAULT_CURSOR);
    set16(data_area::CRTC_PORT, CRTC_PORT);
    set16(data_area::CHARACTER_HEIGHT, CHARACTER_HEIGHT);
    for page in 0..PAGES {
        set16(data_area::CURSOR_POSITIONS + u16::from(page) * 2, 0);
    }

    if !keep_screen {
        for place in 0..=VIDEO_MEMORY_MASK / 2 {
            mem.write_u8(VIDEO_MEMORY + place * 2, BLANK);
            mem.write_u8(VIDEO_MEMORY + place * 2 + 1, GRAY_ON_BLACK);
        }
    }
}

/// Gives every register of the adapter its value for mode 3, and fills
/// in the colors.
fn program_adapter(ports: &mut Ports) {
    ports.write_u8(0x3C2, MISC_OUTPUT);

    for (number, &value) in SEQUENCER.iter().enumerate() {
        ports.write_u8(0x3C4, number as u8);
        ports.write_u8(0x3C5, value);
    }

    // The CRT controller's timing registers may be locked from the
    // last time a mode was set. The lock is a bit of one of its own
    // registers, so that one is cleared first.
    write_crtc(ports, CRTC_VERTICAL_RETRACE_END, 0x00);
    for (number, &value) in CRTC.iter().enumerate() {
        write_crtc(ports, number as u8, value);
    }

    for (number, &value) in GRAPHICS.iter().enumerate() {
        ports.write_u8(0x3CE, number as u8);
        ports.write_u8(0x3CF, value);
    }

    // Reading the status register makes sure the attribute controller
    // takes the next byte as a register number.
    ports.read_u8(0x3DA);
    for (number, &value) in ATTRIBUTE.iter().enumerate() {
        ports.write_u8(0x3C0, number as u8);
        ports.write_u8(0x3C0, value);
    }
    ports.write_u8(0x3C0, ATTRIBUTE_PALETTE_IN_USE);

    // The color table: let every color number through, then fill in
    // the first 64 entries, three bytes each.
    ports.write_u8(0x3C6, 0xFF);
    ports.write_u8(0x3C8, 0x00);
    for entry in 0..TEXT_COLORS {
        for amount in text_color(entry) {
            ports.write_u8(0x3C9, amount);
        }
    }
}

/// The red, green and blue of one of the first 64 entries of the color
/// table.
///
/// These 64 are the colors of IBM's earlier adapter, the EGA, whose
/// monitor took six wires: two each for red, green and blue, one worth
/// two thirds of full strength and one worth a third. The entry's
/// number is those six wires, as bits. From the bottom: blue, green
/// and red at two thirds, then blue, green and red at one third.
fn text_color(entry: u8) -> [u8; 3] {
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

/// Makes a page the one on the screen.
fn select_page(mem: &mut Memory, ports: &mut Ports, page: u8) {
    if page >= PAGES {
        return;
    }
    let start = u16::from(page) * PAGE_BYTES;
    mem.write_u8(data_area::address(data_area::ACTIVE_PAGE), page);
    mem.write_u16(data_area::address(data_area::VIDEO_PAGE_START), start);

    // The adapter counts in characters, which are two bytes each.
    let [low, high] = (start / 2).to_le_bytes();
    write_crtc(ports, CRTC_START_ADDRESS_HIGH, high);
    write_crtc(ports, CRTC_START_ADDRESS_LOW, low);
    show_cursor(mem, ports);
}

/// Moves the cursor on the screen to where the page being shown has
/// its cursor.
fn show_cursor(mem: &Memory, ports: &mut Ports) {
    let page = active_page(mem);
    let [column, row] = cursor_word(mem, page).to_le_bytes();
    let place = (u16::from(page) * PAGE_BYTES / 2)
        .wrapping_add(u16::from(row) * u16::from(COLUMNS))
        .wrapping_add(u16::from(column));

    let [low, high] = place.to_le_bytes();
    write_crtc(ports, CRTC_CURSOR_LOCATION_HIGH, high);
    write_crtc(ports, CRTC_CURSOR_LOCATION_LOW, low);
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
    fn mode_2_is_mode_3() {
        let mut machine = set_up();
        machine.1.write_u16(0xB8000, 0x1F41);

        call(&mut machine, 0x0002, 0, 0, 0);

        assert_eq!(machine.1.read_u16(0xB8000), 0x0720);
        assert_eq!(machine.1.read_u8(0x00449), 0x03);
    }

    #[test]
    fn a_mode_that_does_not_exist_changes_nothing() {
        let mut machine = set_up();
        machine.1.write_u16(0xB8000, 0x1F41);
        let before = machine.clone();

        for mode in [0x00, 0x01, 0x04, 0x07, 0x0D, 0x12, 0x13, 0x7F] {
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

        for ax in [0x0400, 0x0B00, 0x1003, 0x1130, 0x1A01, 0x4F00, 0xFF00] {
            let registers = call(&mut machine, ax, 0x1111, 0x2222, 0x3333);
            assert_eq!(registers, [ax, 0x1111, 0x2222, 0x3333], "{ax:04X}");
        }

        assert_eq!(machine.1, before.1);
        assert_eq!(machine.2, before.2);
    }
}
