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
use crate::cpu::{Cpu, Reg8, Reg16, SegReg};
use crate::io::{IoBus, Ports};
use crate::memory::{Memory, physical_address};

/// The one video mode there is, and the bit a program adds to the mode
/// number to keep what is on the screen.
const TEXT_MODE: u8 = 0x03;
const KEEP_SCREEN: u8 = 0x80;

/// The shape of the screen, and of the pages of text behind it.
pub(super) const COLUMNS: u8 = 80;
pub(super) const ROWS: u8 = 25;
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
            let place = cell(bh.min(PAGES - 1), row, column);
            cpu.regs.set16(Reg16::AX, mem.read_u16(place));
        }
        0x09 => write_character(mem, bh, al, Some(bl), cx),
        0x0A => write_character(mem, bh, al, None, cx),
        0x0E => teletype(mem, ports, active_page(mem), al, None),
        0x0F => {
            let mode = mem.read_u8(data_area::address(data_area::VIDEO_MODE));
            let kept = mem.read_u8(data_area::address(data_area::ADAPTER_INFO)) & KEEP_SCREEN;
            cpu.regs.set8(Reg8::AL, mode | kept);
            cpu.regs.set8(Reg8::AH, COLUMNS);
            cpu.regs.set8(Reg8::BH, active_page(mem));
        }
        0x13 => {
            let string = (cpu.regs.seg(SegReg::ES), cpu.regs.get16(Reg16::BP));
            write_string(mem, ports, al, bh, bl, cx, (dh, dl), string);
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

/// Puts a character and its attribute on the page being shown.
pub(super) fn put_on_screen(mem: &mut Memory, row: u8, column: u8, character: u8, attribute: u8) {
    let page = active_page(mem);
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
    scroll(mem, page, false, lines, attribute, top_left, bottom_right);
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
fn cell(page: u8, row: u8, column: u8) -> u32 {
    let place = u32::from(row) * u32::from(COLUMNS) + u32::from(column);
    let offset = u32::from(page) * u32::from(PAGE_BYTES) + place * 2;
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
    let bottom = bottom.min(ROWS - 1);
    let right = right.min(COLUMNS - 1);
    if top > bottom || left > right {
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
                Some(from) => mem.read_u16(cell(page, from, column)),
                None => u16::from_le_bytes([BLANK, attribute]),
            };
            mem.write_u16(cell(page, row, column), moved);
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
    let first = u32::from(row) * u32::from(COLUMNS) + u32::from(column);
    let end = u32::from(ROWS) * u32::from(COLUMNS);

    for place in (first..end).take(usize::from(count)) {
        let row = (place / u32::from(COLUMNS)) as u8;
        let column = (place % u32::from(COLUMNS)) as u8;
        put(mem, page, row, column, character, attribute);
    }
}

/// Puts one character at a row and column of a page, with an attribute
/// if one is given.
fn put(mem: &mut Memory, page: u8, row: u8, column: u8, character: u8, attribute: Option<u8>) {
    let place = cell(page, row, column);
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
    let mut column = column.min(COLUMNS - 1);
    let mut row = row.min(ROWS - 1);

    match character {
        BELL => return,
        BACKSPACE => column = column.saturating_sub(1),
        LINE_FEED => row += 1,
        CARRIAGE_RETURN => column = 0,
        _ => {
            put(mem, page, row, column, character, attribute);
            column += 1;
            if column == COLUMNS {
                column = 0;
                row += 1;
            }
        }
    }

    if row == ROWS {
        row = ROWS - 1;
        // The new row at the bottom takes the attribute of what the
        // cursor was over before the scroll.
        let fill = mem.read_u8(cell(page, row, column) + 1);
        scroll(mem, page, false, 1, fill, (0, 0), (ROWS - 1, COLUMNS - 1));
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
}
